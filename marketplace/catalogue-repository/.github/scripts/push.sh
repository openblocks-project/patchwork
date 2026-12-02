#!/usr/bin/env bash
# Publish, job 2 ("push", environment `publish`): the ONLY code that sees
# the deploy key. It runs on a fresh runner that built and ran nothing
# else, in a checkout of the pushed commit, and trusts nothing from the
# generate job: it verifies the bundle it received before using the key.
#
# Checks: the bundle holds 1-2 linear commits on top of exactly BASE_SHA,
# that change only index.json and files under artifacts/ (regular files, no
# renames). Then the key is written to a private temporary file, used for
# one `git push` (GitHub's host key pinned, git hooks disabled,
# /usr/bin/ssh) and deleted. It is never put in a git config.
#
# Environment: BUNDLE, DEPLOY_KEY (secret CATALOGUE_DEPLOY_KEY), BASE_SHA,
# BRANCH, GITHUB_REPOSITORY. PUBLISH_URL overrides the destination and
# SSH_BIN the ssh program (local tests only).
set -euo pipefail
: "${BUNDLE:?the bundle}" "${BASE_SHA:?the published commit}" "${BRANCH:?the catalogue branch}" \
  "${GITHUB_REPOSITORY:?owner/repo}"

refuse() { echo "::error::$*; nothing was pushed"; exit 1; }

# Only this checkout's own settings: no global or system git configuration
# (a planted core.fsmonitor, pager, url.insteadOf...) is read, and ssh
# ignores ~/.ssh/config (a planted ProxyCommand would run with the key).
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1
unset GIT_SSH GIT_SSH_COMMAND GIT_ASKPASS SSH_ASKPASS GIT_EXEC_PATH GIT_TEMPLATE_DIR

[[ "$(git rev-parse HEAD)" == "$BASE_SHA" ]] || refuse "the checkout is not the pushed commit"
git bundle verify -q "$BUNDLE" >/dev/null 2>&1 || refuse "the bundle is not valid for this commit"
git fetch -q --no-tags "$BUNDLE" "+refs/heads/publish:refs/publish/tip" || refuse "the bundle has no publish branch"
tip="$(git rev-parse refs/publish/tip)"

git merge-base --is-ancestor "$BASE_SHA" "$tip" || refuse "the bundle does not build on the pushed commit"
count="$(git rev-list --count "${BASE_SHA}..${tip}")"
[[ "$count" -ge 1 && "$count" -le 2 ]] || refuse "the bundle must hold 1 or 2 commits (has $count)"
[[ -z "$(git rev-list --merges "${BASE_SHA}..${tip}")" ]] || refuse "the bundle contains a merge"

# Every change of every commit: only generated paths, only regular files.
for commit in $(git rev-list "${BASE_SHA}..${tip}"); do
  changes="$(git diff-tree --no-renames --no-commit-id -r --raw "$commit")" || refuse "cannot read $commit"
  while IFS= read -r line; do
    [[ -z "$line" ]] && continue
    meta="${line%%$'\t'*}"
    path="${line#*$'\t'}"
    new_mode="$(cut -d' ' -f2 <<< "$meta")"
    if [[ "$path" != "index.json" && "$path" != artifacts/* ]]; then
      refuse "the bundle changes ${path}: only artifacts/ and index.json are generated"
    fi
    # Publish only adds or updates regular files; published artifacts are
    # never deleted.
    if [[ "$new_mode" != "100644" ]]; then
      refuse "the bundle changes ${path} to mode ${new_mode}: only regular files are added or updated"
    fi
  done <<< "$changes"
done

if [[ -z "${DEPLOY_KEY:-}" ]]; then
  refuse "the deploy key is not available (secret CATALOGUE_DEPLOY_KEY in the environment 'publish', for the 'catalogue' branch)"
fi

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
umask 077
printf '%s\n' "$DEPLOY_KEY" | tr -d '\r' > "$work/key"
# GitHub's published SSH host key (https://api.github.com/meta).
printf '%s\n' "github.com ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl" > "$work/known_hosts"

url="${PUBLISH_URL:-git@github.com:${GITHUB_REPOSITORY}.git}"
ssh_bin="${SSH_BIN:-/usr/bin/ssh}"
GIT_SSH_COMMAND="\"$ssh_bin\" -F /dev/null -i \"$work/key\" -o IdentitiesOnly=yes -o UserKnownHostsFile=\"$work/known_hosts\" -o StrictHostKeyChecking=yes" \
  git -c core.hooksPath=/dev/null push "$url" "${tip}:refs/heads/${BRANCH}"
echo "Published ${tip} to ${BRANCH}."
