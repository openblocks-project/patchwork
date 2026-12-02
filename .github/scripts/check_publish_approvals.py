"""Publish gate: nothing reaches the catalogue without an independent review.

Run by the Publish workflow's first job (no secrets, read-only token) on a
FULL clone of the catalogue at the pushed commit, before anything is
generated. It checks the provenance of the whole tree that will be
published, not just the commits of one push, so content that landed
earlier (a refused run, a cancelled run, a bypass) is checked every time.

Along `catalogue`'s first-parent history (each merge counted as one change
against its first parent, renames as a deletion plus an addition):

- the root commit is the bootstrap: it may not add publishers or packages;
- for every path other than the generated ones (artifacts/, index.json)
  that has ever existed, the commit that last added, changed or deleted it
  must be the root, or the merge commit of a pull request merged into the
  catalogue branch (matched by GitHub's recorded merge commit) that a
  maintainer approved:
    * the approval is the reviewer's latest review and is APPROVED;
    * it was given on the pull request's final head commit;
    * the reviewer's numeric account id is in MAINTAINER_IDS;
    * the reviewer is neither the pull request's author nor the author or
      committer of any of its commits (no self-approval);
- a merged pull request may never change generated files.

A forced push, a shallow clone, an API error, a truncated list or a
malformed MAINTAINER_IDS fails closed. Exit status: 0 approved, 1 refused.

Environment: GITHUB_REPOSITORY, GH_TOKEN, EVENT_AFTER, EVENT_FORCED,
MAINTAINER_IDS, BRANCH, REPO_DIR (the catalogue clone), GITHUB_API_URL.
"""

import json
import os
import re
import subprocess
import sys
import urllib.error
import urllib.request

GENERATED_PREFIXES = ("artifacts/",)
GENERATED_FILES = ("index.json",)
SUBMISSION_PREFIXES = ("publishers/", "packages/")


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
            if page > 100:
                raise Refused(f"too many pages for {path}")


class Git:
    def __init__(self, directory):
        self.directory = directory

    def run(self, *args):
        result = subprocess.run(
            ["git", "-C", self.directory, *args],
            capture_output=True, text=True, encoding="utf-8",
        )
        if result.returncode != 0:
            raise Refused(f"git {' '.join(args)} failed: {result.stderr.strip()}")
        return result.stdout

    def mainline(self, after):
        """[(commit, parents, [(status, path)])], newest first, along the
        first parent; merges diffed against their first parent, no renames."""
        if self.run("rev-parse", "--is-shallow-repository").strip() != "false":
            raise Refused("the catalogue clone is shallow; Publish needs its full history")
        out = self.run(
            "log", "--first-parent", "-m", "--no-renames", "--name-status",
            "--format=@@%H %P", after, "--",
        )
        commits = []
        for line in out.splitlines():
            if line.startswith("@@"):
                fields = line[2:].split()
                commits.append((fields[0], fields[1:], []))
            elif line.strip():
                status, path = line.split("\t", 1)
                commits[-1][2].append((status[0], path))
        return commits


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


def user_id(user):
    return user.get("id") if isinstance(user, dict) else None


def pull_request_problem(api, repo, pr, maintainers):
    """Why the merged pull request is not approved, or None."""
    number = pr["number"]
    head = pr["head"]["sha"]
    involved = {user_id(pr.get("user"))}
    for commit in api.get_all(f"repos/{repo}/pulls/{number}/commits"):
        involved.add(user_id(commit.get("author")))
        involved.add(user_id(commit.get("committer")))
    involved.discard(None)
    latest = {}
    for review in api.get_all(f"repos/{repo}/pulls/{number}/reviews"):
        reviewer = user_id(review.get("user"))
        if reviewer is None:
            continue
        # Comments neither give nor withdraw an approval.
        if review.get("state") in ("APPROVED", "CHANGES_REQUESTED", "DISMISSED"):
            latest[reviewer] = review
    approvers = [
        reviewer
        for reviewer, review in latest.items()
        if review.get("state") == "APPROVED"
        and review.get("commit_id") == head
        and reviewer in maintainers
        and reviewer not in involved
    ]
    if approvers:
        return None
    if any(r.get("state") == "APPROVED" and r.get("commit_id") != head for r in latest.values()):
        return f"pull request #{number}: changed after its approval (head {head[:7]} was not approved)"
    return (
        f"pull request #{number}: no approval on its final commit by a maintainer "
        "who did not write or commit any of it"
    )


def check(api, git, repo, after, forced, maintainers, branch):
    """Problems that refuse the publication (empty: approved)."""
    if forced:
        return [f"a forced push to {branch} is never published"]
    if not re.fullmatch(r"[0-9a-f]{40}", after or ""):
        return ["the pushed commit is unknown"]
    mainline = git.mainline(after)
    roots = [c for c, parents, _ in mainline if not parents]
    if len(roots) != 1:
        return ["the catalogue history must have exactly one root (the bootstrap)"]
    root = roots[0]

    problems = []
    last_change = {}
    for commit, _, changes in mainline:  # newest first
        for _, path in changes:
            last_change.setdefault(path, commit)
    root_changes = next(changes for c, _, changes in mainline if c == root)
    seeded = [
        path for _, path in root_changes
        if path.startswith(SUBMISSION_PREFIXES) and not path.endswith(".gitkeep")
    ]
    if seeded:
        problems.append(f"the bootstrap commit must not add submissions ({seeded[0]})")

    merged = {}
    for pr in api.get_all(f"repos/{repo}/pulls?state=closed&base={branch}"):
        if pr.get("merged_at") and pr.get("merge_commit_sha") and pr.get("base", {}).get("ref") == branch:
            merged[pr["merge_commit_sha"]] = pr

    # A reviewed pull request may never change generated files.
    for commit, _, changes in mainline:
        if commit in merged and any(is_generated(path) for _, path in changes):
            problems.append(
                f"pull request #{merged[commit]['number']} changed generated files "
                "(only Publish writes artifacts/ and index.json)"
            )

    needed = {}
    for path, commit in sorted(last_change.items()):
        if not is_generated(path) and commit != root:
            needed.setdefault(commit, path)
    verdicts = {}
    for commit, path in needed.items():
        pr = merged.get(commit)
        if pr is None:
            problems.append(f"{commit[:7]} changed {path} without a merged, reviewed pull request")
            continue
        number = pr["number"]
        if number not in verdicts:
            verdicts[number] = pull_request_problem(api, repo, pr, maintainers)
        if verdicts[number]:
            problems.append(f"{commit[:7]} ({path}): {verdicts[number]}")
    return problems


def main():
    env = os.environ
    try:
        maintainers = parse_maintainers(env.get("MAINTAINER_IDS"))
        api = GitHub(env.get("GITHUB_API_URL", "https://api.github.com"), env["GH_TOKEN"])
        problems = check(
            api,
            Git(env.get("REPO_DIR", ".")),
            env["GITHUB_REPOSITORY"],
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
    print("Everything in the catalogue was approved by a maintainer on its final commit.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
