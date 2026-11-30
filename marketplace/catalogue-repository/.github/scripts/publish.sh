#!/usr/bin/env bash
# Publish step 1: validate the catalogue and generate what Publish commits.
# Runs in the catalogue checkout, WITHOUT any credentials (the deploy key is
# only given to push.sh). Makes at most two local commits:
#   1. the artifacts of new versions (existing ones must rebuild to exactly
#      their bytes);
#   2. index.json, with every new version pinned to the artifacts commit.
#
# Environment: TOOL (the Patchwork validator), BRANCH, GITHUB_REPOSITORY.
set -euo pipefail
: "${TOOL:?the validator path}" "${BRANCH:?the catalogue branch}" "${GITHUB_REPOSITORY:?owner/repo}"

repo=(--root . --repository "$GITHUB_REPOSITORY" --branch "$BRANCH")
git config user.name "patchwork-catalogue[bot]"
git config user.email "patchwork-catalogue-bot@users.noreply.github.com"

"$TOOL" catalogue validate "${repo[@]}"

# 1. Artifacts of new versions.
"$TOOL" catalogue publish-artifacts "${repo[@]}"
if [[ -n "$(git status --porcelain -- artifacts)" ]]; then
  git add -- artifacts
  git commit -m "Publish artifacts for $(git rev-parse --short HEAD)"
fi

# Every generated artifact must be in that commit (nothing ignored or left
# untracked), or the index would pin a missing file.
if [[ -n "$(git status --porcelain --ignored -- artifacts)" ]]; then
  git status --porcelain --ignored -- artifacts
  echo "::error::artifacts not committed"
  exit 1
fi

# 2. The index, with new versions pinned to the commit that holds their
#    artifacts (published versions keep their pins).
commit="$(git rev-parse HEAD)"
# The time of the last commit that changed catalogue content, never of
# Publish's own commits (generated files only). Otherwise each Publish push
# would start another run that regenerates the index with a newer time and
# pushes again, forever; with this, a run that finds nothing new changes
# nothing.
generated_at="$(git log -1 --format=%ct HEAD -- . ':(exclude)index.json' ':(exclude)artifacts')"
if [[ -z "$generated_at" ]]; then
  generated_at="$(git log -1 --format=%ct HEAD)"
fi
"$TOOL" catalogue publish-index "${repo[@]}" --commit "$commit" --generated-at "$generated_at"
if [[ -n "$(git status --porcelain -- index.json)" ]]; then
  git add -- index.json
  git commit -m "Publish index for ${commit}"
fi

# Only what was generated may have changed, and the result is valid.
if [[ -n "$(git status --porcelain --ignored)" ]]; then
  git status --porcelain --ignored
  echo "::error::unexpected changes"
  exit 1
fi
"$TOOL" catalogue validate "${repo[@]}"
