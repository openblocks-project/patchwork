#!/usr/bin/env bash
# Local simulation of the catalogue's two-job Publish under the planned
# rulesets. Nothing touches GitHub: a bare repository stands in for it, and
# its pre-receive hook enforces the rulesets by pusher identity (PUSHER):
#   - `catalogue`: only fast-forwards; only "deploy-key" (Publish) and
#     "pr-merge" (a reviewed pull request merged by GitHub) may update it;
#     only "admin" may create it (before its ruleset exists);
#   - every other branch and every tag: the deploy key is refused.
# Job "generate" runs the real publish.sh in a FULL clone and writes a
# bundle; job "push" runs the real push.sh in a fresh SHALLOW clone (as
# actions/checkout makes it) and verifies the bundle before pushing.
# (The approval gate has its own tests: test_check_publish_approvals.py.)
#
#   bash marketplace/tests/simulate_publish.sh VALIDATOR SUBMISSION_DIR
set -euo pipefail
TOOL="$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"
SUBMISSION="$(cd "$2" && pwd)"
HERE="$(cd "$(dirname "$0")" && pwd)"
TEMPLATE="$HERE/../catalogue-repository"
export GITHUB_REPOSITORY="owner/patchwork" BRANCH="catalogue" TOOL
pass=0
ok() { echo "PASS: $*"; pass=$((pass + 1)); }
fail() { echo "FAIL: $*"; exit 1; }

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
git init -q --bare "$work/origin.git"
cat > "$work/origin.git/hooks/pre-receive" <<'HOOK'
#!/usr/bin/env bash
zero=0000000000000000000000000000000000000000
while read -r old new ref; do
  if [[ "$new" == "$zero" ]]; then echo "ruleset: deletion of $ref refused"; exit 1; fi
  if [[ "$ref" == refs/heads/catalogue ]]; then
    if [[ "$old" == "$zero" ]]; then
      [[ "$PUSHER" == admin ]] || { echo "ruleset: only an admin creates catalogue"; exit 1; }
      continue
    fi
    git merge-base --is-ancestor "$old" "$new" || { echo "ruleset: force push refused"; exit 1; }
    case "$PUSHER" in
      deploy-key|pr-merge) ;;
      *) echo "ruleset: catalogue changes need a reviewed pull request ($PUSHER refused)"; exit 1 ;;
    esac
  else
    [[ "$PUSHER" != deploy-key ]] || { echo "ruleset: the deploy key may not write $ref"; exit 1; }
  fi
done
HOOK
chmod +x "$work/origin.git/hooks/pre-receive"
origin="file://$work/origin.git"
git_as() { git -c user.name=sim -c user.email=sim@example.invalid -c core.autocrlf=false "$@"; }
tip() { git ls-remote "$origin" refs/heads/catalogue | cut -f1; }

# Job 1 (generate): a full clone at $1; writes $work/bundle-$2 (or none).
generate() {
  local dir="$work/gen-$2"
  git clone -q "$origin" "$dir" 2>/dev/null
  git -C "$dir" checkout -q --detach "$1"
  (cd "$dir" && BUNDLE="$work/bundle-$2" bash .github/scripts/publish.sh >/dev/null)
}
# Job 2 (push): a fresh shallow clone at $1; pushes bundle $2 with key $3.
push_bundle() {
  local dir="$work/push-$RANDOM$RANDOM"
  git init -q "$dir"
  git -C "$dir" fetch -q --depth 1 "$origin" "$1"
  git -C "$dir" checkout -q --detach FETCH_HEAD
  (cd "$dir" && BUNDLE="$2" BASE_SHA="$1" DEPLOY_KEY="$3" PUBLISH_URL="$origin" PUSHER=deploy-key \
    bash .github/scripts/push.sh)
}

# Bootstrap: an admin creates the empty catalogue branch.
git init -q -b catalogue "$work/seed"
cp -r "$TEMPLATE/." "$work/seed/"
git_as -C "$work/seed" add -A && git_as -C "$work/seed" commit -qm "Initialize the catalogue"
PUSHER=admin git -C "$work/seed" push -q "$origin" catalogue
base="$(tip)"
ok "admin created the empty catalogue branch"

# First Publish: the empty index.
generate "$base" first
[[ -f "$work/bundle-first" ]] || fail "no bundle for the first index"
push_bundle "$base" "$work/bundle-first" "simulated-key" >/dev/null
git -C "$work/seed" fetch -q "$origin" catalogue
git -C "$work/seed" show FETCH_HEAD:index.json | grep -q '"kind": "patchwork-catalogue"' \
  && ok "first Publish pushed an empty index.json" || fail "no index after first Publish"

# A submission: refused as a direct push, accepted as a reviewed merge.
git -C "$work/seed" checkout -q FETCH_HEAD
cp -r "$SUBMISSION/publishers" "$SUBMISSION/packages" "$work/seed/"
git_as -C "$work/seed" add -A && git_as -C "$work/seed" commit -qm "Add submission"
if PUSHER=maintainer git -C "$work/seed" push -q "$origin" HEAD:refs/heads/catalogue 2>/dev/null; then
  fail "a direct push reached catalogue"
fi
ok "a direct (unreviewed) push to catalogue is refused"
PUSHER=pr-merge git -C "$work/seed" push -q "$origin" HEAD:refs/heads/catalogue
merged="$(tip)"
ok "a reviewed pull request merge reaches catalogue"

# The generate job refuses a shallow clone (the endless-loop guard).
shallow="$work/gen-shallow"
git init -q "$shallow"
git -C "$shallow" fetch -q --depth 1 "$origin" "$merged"
git -C "$shallow" checkout -q --detach FETCH_HEAD
if (cd "$shallow" && BUNDLE="$work/bundle-shallow" bash .github/scripts/publish.sh >/dev/null 2>&1); then
  fail "publish.sh ran on a shallow clone"
fi
ok "the generate job refuses a shallow clone"

generate "$merged" good
[[ -f "$work/bundle-good" ]] || fail "no bundle for the submission"

# Deployment credentials unavailable: nothing is pushed.
if push_bundle "$merged" "$work/bundle-good" "" >/dev/null 2>&1; then fail "pushed without a key"; fi
[[ "$(tip)" == "$merged" ]] && ok "without the deploy key nothing is pushed" || fail "catalogue moved"

# Forged bundles are refused before the key is used.
forge() { # $1: name; then a command run in a full clone at $merged
  local name="$1" dir="$work/forge-$1"; shift
  git clone -q "$origin" "$dir" 2>/dev/null
  git -C "$dir" checkout -q --detach "$merged"
  (cd "$dir" && "$@")
  git -C "$dir" branch -f publish HEAD
  git -C "$dir" bundle create -q "$work/bundle-$name" refs/heads/publish "^$merged" 2>/dev/null
}
forge readme bash -c 'echo x >> README.md && git -c user.name=a -c user.email=a@b commit -qam readme'
forge three bash -c 'for i in 1 2 3; do echo $i > index.json; git -c user.name=a -c user.email=a@b commit -qam "i$i"; done'
forge delete bash -c 'f=$(git ls-files artifacts | grep -v gitkeep | head -1); [[ -n "$f" ]] || f=artifacts/.gitkeep; git rm -q "$f"; git -c user.name=a -c user.email=a@b commit -qm del'
forge mode bash -c 'mkdir -p artifacts/x && echo "#!/bin/sh" > artifacts/x/run && git add artifacts/x/run && git update-index --chmod=+x artifacts/x/run && git -c user.name=a -c user.email=a@b commit -qm exec'
forge rename bash -c 'mkdir -p artifacts/r && git mv README.md artifacts/r/README.md && git -c user.name=a -c user.email=a@b commit -qm mv'
refused_for() { # $1: bundle name, $2: the reason push.sh must give
  [[ -s "$work/bundle-$1" ]] || fail "forged bundle '$1' was not built"
  local out
  if out="$(push_bundle "$merged" "$work/bundle-$1" "simulated-key" 2>&1)"; then
    fail "forged bundle '$1' was pushed"
  fi
  [[ "$out" == *"$2"* ]] || fail "forged bundle '$1' refused for another reason: $out"
}
refused_for readme "only artifacts/ and index.json are generated"
refused_for three "must hold 1 or 2 commits"
refused_for delete "only regular files are added or updated"
refused_for mode "only regular files are added or updated"
refused_for rename "only artifacts/ and index.json are generated"
# A bundle built on another commit (the bootstrap) is refused too.
refused_for first "not valid for this commit"
[[ "$(tip)" == "$merged" ]] \
  && ok "forged bundles (other files, 3 commits, deletion, executable, rename, wrong base) are refused" \
  || fail "catalogue moved"

# A git hook planted in the push job's checkout never runs.
hookdir="$work/push-hooked"
git init -q "$hookdir"
git -C "$hookdir" fetch -q --depth 1 "$origin" "$merged"
git -C "$hookdir" checkout -q --detach FETCH_HEAD
printf '#!/bin/sh\ntouch "%s/hook-ran"\n' "$work" > "$hookdir/.git/hooks/pre-push"
chmod +x "$hookdir/.git/hooks/pre-push"
# ...and a planted global git configuration (HOME/.gitconfig) that would
# redirect the push to a decoy repository is ignored.
git init -q --bare "$work/decoy.git"
mkdir -p "$work/home"
printf '[url "file://%s/decoy.git"]\n\tinsteadOf = %s\n' "$work" "$origin" > "$work/home/.gitconfig"
HOME="$work/home" git config --global --get "url.file://$work/decoy.git.insteadof" >/dev/null \
  || fail "the planted configuration is not in effect (the check would be vacuous)"
(cd "$hookdir" && HOME="$work/home" BUNDLE="$work/bundle-good" BASE_SHA="$merged" DEPLOY_KEY="simulated-key" \
  PUBLISH_URL="$origin" PUSHER=deploy-key bash .github/scripts/push.sh >/dev/null 2>&1) || true
[[ ! -e "$work/hook-ran" ]] && ok "the push runs with git hooks disabled" || fail "a planted hook ran"
[[ -z "$(git -C "$work/decoy.git" for-each-ref)" && "$(tip)" != "$merged" ]] \
  && ok "a planted global git configuration is ignored (pushed to origin, not the decoy)" \
  || fail "the push followed a planted url.insteadOf"
published="$(tip)"
[[ "$(git -C "$work/seed" rev-list --count "$merged..$published" 2>/dev/null || (git -C "$work/seed" fetch -q "$origin" catalogue && git -C "$work/seed" rev-list --count "$merged..FETCH_HEAD"))" == 2 ]] \
  && ok "Publish pushed exactly its artifacts and index commits" || fail "unexpected publish commits"
check="$work/check"
git clone -q "$origin" "$check" 2>/dev/null
git -C "$check" checkout -q catalogue
"$TOOL" catalogue validate --root "$check" --repository "$GITHUB_REPOSITORY" --branch catalogue >/dev/null \
  && ok "the published catalogue is valid" || fail "published catalogue invalid"

# Publish's own push starts another run whose HEAD is Publish's index
# commit (later than the content): it must find nothing new.
generate "$published" rerun
[[ ! -f "$work/bundle-rerun" ]] && ok "a re-run finds nothing new (no loop, no push job)" \
  || fail "re-run was not idempotent: it generated a bundle"

# Invalid catalogue artifacts: an altered published artifact fails Publish.
altered="$work/gen-altered"
git clone -q "$origin" "$altered" 2>/dev/null
git -C "$altered" checkout -q --detach "$published"
artifact="$(git -C "$altered" ls-files artifacts | grep '\.pwpkg$' | head -1)"
(cd "$altered" && printf 'x' >> "$artifact" && git_as commit -qam "alter a published artifact")
if (cd "$altered" && BUNDLE="$work/bundle-altered" bash .github/scripts/publish.sh >/dev/null 2>&1); then
  fail "an altered artifact was accepted"
fi
ok "an altered published artifact fails Publish (nothing generated or pushed)"

# A failed generate job (validator unavailable) produces nothing to push.
if (cd "$altered" && git checkout -q --detach "$published" && TOOL="$work/missing.exe" \
    BUNDLE="$work/bundle-failed" bash .github/scripts/publish.sh >/dev/null 2>&1); then
  fail "publish ran without a validator"
fi
[[ ! -f "$work/bundle-failed" ]] && ok "a failed generate job hands nothing to the push job" || fail "bundle after failure"

# The deploy key cannot write elsewhere, and history cannot be rewritten.
if PUSHER=deploy-key git -C "$check" push -q "$origin" "$published:refs/heads/main" 2>/dev/null; then
  fail "the deploy key wrote main"
fi
if PUSHER=deploy-key git -C "$check" push -q "$origin" "$published:refs/tags/v9" 2>/dev/null; then
  fail "the deploy key created a tag"
fi
ok "the deploy key cannot write main or tags"
if PUSHER=deploy-key git -C "$check" push -q -f "$origin" "$base:refs/heads/catalogue" 2>/dev/null; then
  fail "catalogue history was rewritten"
fi
ok "catalogue history cannot be rewritten (force push refused)"

echo "All $pass publish simulation checks passed."
