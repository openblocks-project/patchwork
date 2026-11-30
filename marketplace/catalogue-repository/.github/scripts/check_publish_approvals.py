"""Publish gate: nothing reaches the catalogue without an independent review.

Run by the Publish workflow before anything is generated, with a read-only
token. For the push being published (EVENT_BEFORE..EVENT_AFTER on BRANCH):

- a forced push is refused;
- a newly created branch must start empty (no publishers or packages);
- every commit is checked with GitHub's API. Commits that change only
  generated files (artifacts/, index.json; Publish's own commits) are
  regenerated and re-validated by Publish, so they need no review. Every
  other commit must belong to a pull request MERGED into BRANCH that a
  maintainer approved:
    * the approval is the reviewer's latest review and is APPROVED;
    * it was given on the pull request's final head commit (changes pushed
      after the approval are not approved);
    * the reviewer's numeric account id is in MAINTAINER_IDS;
    * the reviewer is not the pull request's author (no self-approval;
      the author's identity alone never establishes approval).

Anything unexpected (an API error, a truncated list, a malformed
MAINTAINER_IDS) fails closed. Exit status: 0 approved, 1 refused.

Environment: GITHUB_REPOSITORY, GH_TOKEN, EVENT_BEFORE, EVENT_AFTER,
EVENT_FORCED, MAINTAINER_IDS, BRANCH, GITHUB_API_URL (optional).
"""

import json
import os
import re
import sys
import urllib.error
import urllib.request

ZERO = "0" * 40
GENERATED_PREFIXES = ("artifacts/",)
GENERATED_FILES = ("index.json",)
MAX_COMPARE_COMMITS = 250
COMMIT_FILES_PAGE = 300


class Refused(Exception):
    pass


class GitHub:
    """Minimal read-only GitHub REST client (every error fails closed)."""

    def __init__(self, api_url, token):
        self.api_url = api_url.rstrip("/")
        self.token = token

    def get(self, path):
        request = urllib.request.Request(
            f"{self.api_url}/{path}",
            headers={
                "Accept": "application/vnd.github+json",
                "Authorization": f"Bearer {self.token}",
                "X-GitHub-Api-Version": "2022-11-28",
                "User-Agent": "patchwork-catalogue-publish",
            },
        )
        try:
            with urllib.request.urlopen(request, timeout=60) as response:
                return json.load(response)
        except (urllib.error.URLError, ValueError, OSError) as error:
            raise Refused(f"GitHub API request failed ({path}): {error}") from error

    def get_all(self, path):
        """Every page of a list endpoint (per_page=100)."""
        items, page = [], 1
        separator = "&" if "?" in path else "?"
        while True:
            batch = self.get(f"{path}{separator}per_page=100&page={page}")
            if not isinstance(batch, list):
                raise Refused(f"unexpected answer for {path}")
            items.extend(batch)
            if len(batch) < 100:
                return items
            page += 1
            if page > 50:
                raise Refused(f"too many pages for {path}")


def parse_maintainers(text):
    text = (text or "").strip()
    if not text:
        return set()
    ids = set()
    for entry in text.split(","):
        entry = entry.strip()
        if not re.fullmatch(r"[1-9][0-9]*", entry):
            raise Refused(f"MAINTAINER_IDS has a malformed entry: {entry!r}")
        ids.add(int(entry))
    return ids


def is_generated(path):
    return path in GENERATED_FILES or path.startswith(GENERATED_PREFIXES)


def pull_request_approved(api, repo, number, maintainers):
    """Why the merged pull request `number` is not approved, or None."""
    pr = api.get(f"repos/{repo}/pulls/{number}")
    author = pr["user"]["id"]
    head = pr["head"]["sha"]
    latest = {}
    for review in api.get_all(f"repos/{repo}/pulls/{number}/reviews"):
        user = review.get("user") or {}
        if "id" not in user:
            continue
        # Comments do not replace an approval or a change request.
        if review.get("state") in ("APPROVED", "CHANGES_REQUESTED", "DISMISSED"):
            latest[user["id"]] = review
    approvals = [
        reviewer
        for reviewer, review in latest.items()
        if review.get("state") == "APPROVED"
        and review.get("commit_id") == head
        and reviewer in maintainers
        and reviewer != author
    ]
    if approvals:
        return None
    stale = [
        r for r, review in latest.items()
        if review.get("state") == "APPROVED" and review.get("commit_id") != head
    ]
    if stale:
        return f"pull request #{number}: changed after its approval (head {head[:7]} was not approved)"
    return f"pull request #{number}: no approval by a maintainer other than its author on its final commit"


def check(api, repo, before, after, forced, maintainers, branch):
    """Problems that refuse the publication (empty: approved)."""
    if forced:
        return [f"a forced push to {branch} is never published"]
    if not re.fullmatch(r"[0-9a-f]{40}", after or ""):
        return ["the pushed commit is unknown"]
    if before == ZERO or not before:
        tree = api.get(f"repos/{repo}/git/trees/{after}?recursive=1")
        if tree.get("truncated"):
            return ["the new branch's file list is truncated"]
        content = [
            entry["path"]
            for entry in tree.get("tree", [])
            if entry.get("type") == "blob"
            and entry["path"].startswith(("publishers/", "packages/"))
            and not entry["path"].endswith(".gitkeep")
        ]
        if content:
            return [f"a new {branch} branch must start empty; it holds {content[0]}"]
        return []

    compare = api.get(f"repos/{repo}/compare/{before}...{after}")
    if compare.get("status") not in ("ahead", "identical"):
        return [f"the push is not a fast-forward ({compare.get('status')})"]
    commits = compare.get("commits", [])
    if compare.get("total_commits") != len(commits) or len(commits) >= MAX_COMPARE_COMMITS:
        return ["too many commits in one push to check; push fewer"]

    problems, verdicts = [], {}
    for entry in commits:
        sha = entry["sha"]
        detail = api.get(f"repos/{repo}/commits/{sha}")
        files = [f["filename"] for f in detail.get("files", [])]
        if files and len(files) < COMMIT_FILES_PAGE and all(is_generated(f) for f in files):
            continue  # Publish's own output: regenerated and re-validated
        pulls = [
            pr for pr in api.get(f"repos/{repo}/commits/{sha}/pulls")
            if pr.get("base", {}).get("ref") == branch and pr.get("merged_at")
        ]
        if not pulls:
            problems.append(f"{sha[:7]} reached {branch} without a merged pull request")
            continue
        reasons = []
        for pr in pulls:
            number = pr["number"]
            if number not in verdicts:
                verdicts[number] = pull_request_approved(api, repo, number, maintainers)
            reasons.append(verdicts[number])
        if all(reasons):
            problems.extend(f"{sha[:7]}: {reason}" for reason in reasons)
    return problems


def main():
    env = os.environ
    try:
        maintainers = parse_maintainers(env.get("MAINTAINER_IDS"))
        api = GitHub(env.get("GITHUB_API_URL", "https://api.github.com"), env["GH_TOKEN"])
        problems = check(
            api,
            env["GITHUB_REPOSITORY"],
            env.get("EVENT_BEFORE", ""),
            env.get("EVENT_AFTER", ""),
            env.get("EVENT_FORCED", "false") == "true",
            maintainers,
            env.get("BRANCH", "catalogue"),
        )
    except (Refused, KeyError) as error:
        problems = [f"approval check failed: {error}"]
    for problem in problems:
        print(f"::error::{problem}")
    if problems:
        print("Publication refused: nothing was generated or pushed.")
        return 1
    print("Every change being published was approved by a maintainer on its final commit.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
