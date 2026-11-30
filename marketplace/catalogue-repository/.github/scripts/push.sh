#!/usr/bin/env bash
# Publish step 2: push the commits publish.sh made. The ONLY place the
# deploy key exists: it is written to a private temporary file, used for
# this one `git push` and deleted on exit. It is never put in a git config.
#
# Environment: DEPLOY_KEY (secret CATALOGUE_DEPLOY_KEY), BASE_SHA (the
# pushed commit Publish started from), BRANCH, GITHUB_REPOSITORY.
# PUBLISH_URL overrides the destination (local tests only).
set -euo pipefail
: "${BASE_SHA:?the published commit}" "${BRANCH:?the catalogue branch}" "${GITHUB_REPOSITORY:?owner/repo}"

if [[ "$(git rev-parse HEAD)" == "$BASE_SHA" ]]; then
  echo "Nothing new to publish."
  exit 0
fi

# Only generated files may be pushed: index.json and artifacts/.
while IFS= read -r path; do
  [[ -z "$path" || "$path" == "index.json" || "$path" == artifacts/* ]] && continue
  echo "::error::refusing to push a change to ${path}: only artifacts/ and index.json are generated"
  exit 1
done < <(git diff --name-only "$BASE_SHA" HEAD)
# Exactly the commits publish.sh made, on top of the published commit.
if [[ "$(git rev-list --count "$BASE_SHA..HEAD")" -gt 2 ]] || ! git merge-base --is-ancestor "$BASE_SHA" HEAD; then
  echo "::error::unexpected commits to push"
  exit 1
fi

if [[ -z "${DEPLOY_KEY:-}" ]]; then
  echo "::error::the deploy key is not available (secret CATALOGUE_DEPLOY_KEY in the environment 'publish', for the 'catalogue' branch); nothing was pushed"
  exit 1
fi

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
umask 077
printf '%s\n' "$DEPLOY_KEY" > "$work/key"
# GitHub's published SSH host key (https://api.github.com/meta).
printf '%s\n' "github.com ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl" > "$work/known_hosts"

url="${PUBLISH_URL:-git@github.com:${GITHUB_REPOSITORY}.git}"
GIT_SSH_COMMAND="ssh -i \"$work/key\" -o IdentitiesOnly=yes -o UserKnownHostsFile=\"$work/known_hosts\" -o StrictHostKeyChecking=yes" \
  git push "$url" "HEAD:refs/heads/${BRANCH}"
echo "Published $(git rev-parse HEAD) to ${BRANCH}."
