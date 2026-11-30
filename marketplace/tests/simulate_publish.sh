#!/usr/bin/env bash
# Local simulation of the catalogue's Publish under the planned rulesets.
# Nothing touches GitHub: a bare repository stands in for it, and its
# pre-receive hook enforces the rulesets by pusher identity (PUSHER):
#   - `catalogue`: only fast-forwards; only "deploy-key" (Publish) and
#     "pr-merge" (a reviewed pull request merged by GitHub) may update it;
#     only "admin" may create it (before its ruleset exists);
#   - every other branch and every tag: the deploy key is refused (the
#     application, tag and branch-creation rulesets give it no bypass).
# Then it runs the real .github/scripts/publish.sh and push.sh.
#
#   bash marketplace/tests/simulate_publish.sh VALIDATOR SUBMISSION_DIR
#
# VALIDATOR: a built Patchwork binary (the pinned validator).
# SUBMISSION_DIR: a folder holding publishers/ and packages/ of one valid
# submission (as Share to Marketplace writes them).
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

# Bootstrap: an admin creates the empty catalogue branch (deployment step 6).
git init -q -b catalogue "$work/seed"
cp -r "$TEMPLATE/." "$work/seed/"
cd "$work/seed"
git_as add -A && git_as commit -qm "Initialize the catalogue"
PUSHER=admin git push -q "$origin" catalogue
base="$(git rev-parse HEAD)"
ok "admin created the empty catalogue branch"

publish_from() { # $1: commit to publish; prints the work clone path
  local dir="$work/run-$RANDOM$RANDOM"
  git clone -q "$origin" "$dir"
  git -C "$dir" checkout -q --detach "$1"
  echo "$dir"
}

# First Publish run: writes the empty index.
run="$(publish_from "$base")"
(cd "$run" && bash .github/scripts/publish.sh >/dev/null)
(cd "$run" && BASE_SHA="$base" DEPLOY_KEY="simulated-key" PUBLISH_URL="$origin" PUSHER=deploy-key \
  bash .github/scripts/push.sh >/dev/null)
git -C "$work/seed" fetch -q "$origin" catalogue
git -C "$work/seed" show FETCH_HEAD:index.json | grep -q '"kind": "patchwork-catalogue"' \
  && ok "first Publish pushed an empty index.json" || fail "no index after first Publish"

# Unauthorized publishing: a maintainer pushes a submission directly.
git -C "$work/seed" checkout -q FETCH_HEAD
cp -r "$SUBMISSION/publishers" "$SUBMISSION/packages" "$work/seed/"
git_as -C "$work/seed" add -A && git_as -C "$work/seed" commit -qm "Add submission"
if PUSHER=maintainer git -C "$work/seed" push -q "$origin" HEAD:refs/heads/catalogue 2>/dev/null; then
  fail "a direct push reached catalogue"
fi
ok "a direct (unreviewed) push to catalogue is refused"
# The same change merged from a reviewed pull request.
PUSHER=pr-merge git -C "$work/seed" push -q "$origin" HEAD:refs/heads/catalogue
merged="$(git -C "$work/seed" rev-parse HEAD)"
ok "a reviewed pull request merge reaches catalogue"

# Deployment credentials unavailable: nothing is pushed.
run="$(publish_from "$merged")"
(cd "$run" && bash .github/scripts/publish.sh >/dev/null)
if (cd "$run" && BASE_SHA="$merged" DEPLOY_KEY="" PUBLISH_URL="$origin" PUSHER=deploy-key \
    bash .github/scripts/push.sh >/dev/null 2>&1); then
  fail "pushed without a deploy key"
fi
[[ "$(git ls-remote "$origin" refs/heads/catalogue | cut -f1)" == "$merged" ]] \
  && ok "without the deploy key the job fails and nothing is pushed" || fail "catalogue moved"

# Only generated files are ever pushed.
(cd "$run" && echo tampered >> README.md && git_as commit -qam "sneak a change")
if (cd "$run" && BASE_SHA="$merged" DEPLOY_KEY="simulated-key" PUBLISH_URL="$origin" PUSHER=deploy-key \
    bash .github/scripts/push.sh >/dev/null 2>&1); then
  fail "a non-generated change was pushed"
fi
ok "push.sh refuses anything but artifacts/ and index.json"

# Publishing under the rulesets: the deploy key publishes the submission.
run="$(publish_from "$merged")"
(cd "$run" && bash .github/scripts/publish.sh >/dev/null)
(cd "$run" && BASE_SHA="$merged" DEPLOY_KEY="simulated-key" PUBLISH_URL="$origin" PUSHER=deploy-key \
  bash .github/scripts/push.sh >/dev/null)
published="$(git ls-remote "$origin" refs/heads/catalogue | cut -f1)"
[[ "$(git -C "$run" rev-list --count "$merged..$published")" == 2 ]] \
  && ok "Publish pushed exactly its artifacts and index commits" || fail "unexpected publish commits"
"$TOOL" catalogue validate --root "$run" --repository "$GITHUB_REPOSITORY" --branch catalogue >/dev/null \
  && ok "the published catalogue is valid" || fail "published catalogue invalid"

# Idempotent re-run: nothing new, nothing pushed, no key needed. Publish's
# own push starts another run whose HEAD is a later commit that changed no
# catalogue content (here an empty commit, dated well after the index); that
# run must not regenerate the index with a newer time (an endless loop).
later="$(cd "$run" && GIT_COMMITTER_DATE="@$(( $(date +%s) + 3600 )) +0000" \
  git -c user.name=bot -c user.email=bot@example.invalid commit-tree "$published^{tree}" \
  -p "$published" -m "a later commit that changes no content")"
PUSHER=deploy-key git -C "$run" push -q "$origin" "$later:refs/heads/catalogue"
published="$later"
run="$(publish_from "$published")"
(cd "$run" && bash .github/scripts/publish.sh >/dev/null)
out="$(cd "$run" && BASE_SHA="$published" DEPLOY_KEY="" PUBLISH_URL="$origin" bash .github/scripts/push.sh 2>&1)" \
  || fail "re-run was not idempotent: it regenerated something to push ($(git -C "$run" log --oneline -1))"
[[ "$out" == *"Nothing new"* && "$(git -C "$run" rev-parse HEAD)" == "$published" ]] \
  && ok "a re-run publishes nothing and needs no key" || fail "re-run was not idempotent: $out"

# Invalid catalogue artifacts: a merged change that alters a published
# artifact fails Publish before anything is pushed.
run="$(publish_from "$published")"
artifact="$(cd "$run" && git ls-files artifacts | grep '\.pwpkg$' | head -1)"
(cd "$run" && printf 'x' >> "$artifact" && git_as commit -qam "alter a published artifact")
if (cd "$run" && bash .github/scripts/publish.sh >/dev/null 2>&1); then
  fail "an altered artifact was accepted"
fi
ok "an altered published artifact fails Publish (nothing generated or pushed)"

# A failed job (validator unavailable) pushes nothing.
run="$(publish_from "$published")"
if (cd "$run" && TOOL="$work/missing.exe" bash .github/scripts/publish.sh >/dev/null 2>&1); then
  fail "publish ran without a validator"
fi
ok "a failed Publish job stops before pushing"

# The deploy key cannot write elsewhere, and history cannot be rewritten.
if PUSHER=deploy-key git -C "$run" push -q "$origin" "$published:refs/heads/main" 2>/dev/null; then
  fail "the deploy key wrote main"
fi
if PUSHER=deploy-key git -C "$run" push -q "$origin" "$published:refs/tags/v9" 2>/dev/null; then
  fail "the deploy key created a tag"
fi
ok "the deploy key cannot write main or tags"
if PUSHER=deploy-key git -C "$run" push -q -f "$origin" "$base:refs/heads/catalogue" 2>/dev/null; then
  fail "catalogue history was rewritten"
fi
ok "catalogue history cannot be rewritten (force push refused)"

echo "All $pass publish simulation checks passed."
