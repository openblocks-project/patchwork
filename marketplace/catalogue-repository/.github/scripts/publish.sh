#!/usr/bin/env bash
# Publish, job 1 ("generate", no secrets): validate the catalogue and
# generate what Publish commits. Runs in a FULL clone of the catalogue at
# the pushed commit, after the approval gate. Makes at most two local
# commits:
#   1. the artifacts of new versions (existing ones must rebuild to exactly
#      their bytes);
#   2. index.json, with every new version pinned to the artifacts commit.
# With BUNDLE set, writes those commits to a git bundle (on branch
# `publish`) for the push job, or no file when there is nothing new.
#
# Environment: TOOL (the Patchwork validator), BRANCH, GITHUB_REPOSITORY,
# optional BUNDLE.
set -euo pipefail
: "${TOOL:?the validator path}" "${BRANCH:?the catalogue branch}" "${GITHUB_REPOSITORY:?owner/repo}"

# generated_at below needs the real history (in a shallow clone the newest
# commit looks like a root that changed everything).
if [[ "$(git rev-parse --is-shallow-repository)" != "false" ]]; then
  echo "::error::the catalogue clone is shallow; check it out with fetch-depth: 0"
  exit 1
fi

base="$(git rev-parse HEAD)"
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
  echo "::error::no catalogue content commit found"
  exit 1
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

if [[ -n "${BUNDLE:-}" ]]; then
  rm -f "$BUNDLE"
  if [[ "$(git rev-parse HEAD)" != "$base" ]]; then
    git branch -f publish HEAD
    git bundle create "$BUNDLE" "refs/heads/publish" "^${base}"
    echo "Bundle written: $(git rev-list --count "${base}..HEAD") commit(s)."
  else
    echo "Nothing new to publish."
  fi
fi
