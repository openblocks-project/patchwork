"""Tests for the Publish approval gate (catalogue .github/scripts/
check_publish_approvals.py), against simulated GitHub API answers.

Run: python -I -B -m unittest discover -s marketplace/tests -p "test_*.py"
(also run by the Rust test suite).
"""

import importlib.util
import pathlib
import sys
import unittest

# Never write bytecode next to the catalogue template's scripts.
sys.dont_write_bytecode = True

SCRIPT = (
    pathlib.Path(__file__).resolve().parents[1]
    / "catalogue-repository" / ".github" / "scripts" / "check_publish_approvals.py"
)
spec = importlib.util.spec_from_file_location("check_publish_approvals", SCRIPT)
gate = importlib.util.module_from_spec(spec)
spec.loader.exec_module(gate)

REPO = "owner/patchwork"
BRANCH = "catalogue"
MAINTAINER, SECOND, CONTRIBUTOR, OUTSIDER = 1001, 1002, 2001, 3001
BEFORE, MERGE, PR_COMMIT, BOT_ARTIFACTS, BOT_INDEX, DIRECT = (
    "1" * 40, "2" * 40, "3" * 40, "4" * 40, "5" * 40, "6" * 40,
)
HEAD, OLD_HEAD = "7" * 40, "8" * 40


class FakeGitHub:
    """Answers GET paths from a table; anything else is an API error."""

    def __init__(self, routes):
        self.routes = routes
        self.calls = []

    def get(self, path):
        self.calls.append(path)
        for prefix, answer in self.routes.items():
            if path == prefix or path.startswith(prefix + "?") or path.startswith(prefix + "&"):
                if isinstance(answer, Exception):
                    raise answer
                return answer
        raise gate.Refused(f"unexpected API call {path}")

    def get_all(self, path):
        return self.get(path)


def review(user, state, commit):
    return {"user": {"id": user}, "state": state, "commit_id": commit}


def pr(number=7, author=CONTRIBUTOR, head=HEAD, merged=True, base=BRANCH):
    return {
        "number": number,
        "user": {"id": author},
        "head": {"sha": head},
        "base": {"ref": base},
        "merged_at": "2026-11-30T12:00:00Z" if merged else None,
    }


def routes(commits, reviews, pull=None, files=None):
    """A merged submission: commits in the push, reviews of PR #7."""
    pull = pull or pr()
    files = files or {}
    table = {
        f"repos/{REPO}/compare/{BEFORE}...{commits[-1]}": {
            "status": "ahead",
            "total_commits": len(commits),
            "commits": [{"sha": sha} for sha in commits],
        },
        f"repos/{REPO}/pulls/7": pull,
        f"repos/{REPO}/pulls/7/reviews": reviews,
    }
    for sha in commits:
        table[f"repos/{REPO}/commits/{sha}"] = {
            "files": [{"filename": f} for f in files.get(sha, ["packages/ns/node/1.0.0/node.pwnode"])]
        }
        table[f"repos/{REPO}/commits/{sha}/pulls"] = [pull] if sha in (PR_COMMIT, MERGE) else []
    return table


def run(table, after=MERGE, before=BEFORE, forced=False, maintainers=(MAINTAINER, SECOND)):
    return gate.check(FakeGitHub(table), REPO, before, after, forced, set(maintainers), BRANCH)


class PublishApprovalGate(unittest.TestCase):
    def test_a_maintainer_approved_fork_submission_is_published(self):
        table = routes([PR_COMMIT, MERGE], [review(MAINTAINER, "APPROVED", HEAD)])
        self.assertEqual(run(table), [])

    def test_an_unreviewed_fork_submission_is_refused(self):
        table = routes([PR_COMMIT, MERGE], [])
        problems = run(table)
        self.assertTrue(problems)
        self.assertIn("no approval by a maintainer", problems[0])

    def test_changes_after_the_approval_are_refused(self):
        table = routes([PR_COMMIT, MERGE], [review(MAINTAINER, "APPROVED", OLD_HEAD)])
        problems = run(table)
        self.assertTrue(problems)
        self.assertIn("changed after its approval", problems[0])

    def test_a_later_change_request_withdraws_an_approval(self):
        table = routes(
            [PR_COMMIT, MERGE],
            [review(MAINTAINER, "APPROVED", HEAD), review(MAINTAINER, "CHANGES_REQUESTED", HEAD)],
        )
        self.assertTrue(run(table))

    def test_a_comment_does_not_withdraw_an_approval(self):
        table = routes(
            [PR_COMMIT, MERGE],
            [review(MAINTAINER, "APPROVED", HEAD), review(MAINTAINER, "COMMENTED", HEAD)],
        )
        self.assertEqual(run(table), [])

    def test_an_approval_by_a_non_maintainer_is_not_enough(self):
        table = routes([PR_COMMIT, MERGE], [review(OUTSIDER, "APPROVED", HEAD)])
        self.assertTrue(run(table))

    def test_a_maintainer_cannot_approve_their_own_pull_request(self):
        # Modified workflows: a maintainer's configuration change still needs
        # another maintainer; the author's identity never approves.
        table = routes(
            [PR_COMMIT, MERGE],
            [review(MAINTAINER, "APPROVED", HEAD)],
            pull=pr(author=MAINTAINER),
            files={PR_COMMIT: [".github/workflows/publish.yml"], MERGE: [".github/workflows/publish.yml"]},
        )
        self.assertTrue(run(table))
        table[f"repos/{REPO}/pulls/7/reviews"] = [review(SECOND, "APPROVED", HEAD)]
        self.assertEqual(run(table), [])

    def test_a_direct_push_without_a_pull_request_is_refused(self):
        # Unauthorized publishing: a commit that bypassed review.
        table = routes([DIRECT], [])
        problems = run(table, after=DIRECT)
        self.assertEqual(len(problems), 1)
        self.assertIn("without a merged pull request", problems[0])

    def test_an_unmerged_or_other_branch_pull_request_does_not_count(self):
        for pull in (pr(merged=False), pr(base="main")):
            table = routes([PR_COMMIT, MERGE], [review(MAINTAINER, "APPROVED", HEAD)], pull=pull)
            self.assertTrue(run(table), pull)

    def test_publish_commits_need_no_review(self):
        table = routes(
            [BOT_ARTIFACTS, BOT_INDEX],
            [],
            files={
                BOT_ARTIFACTS: ["artifacts/ns.node/1.0.0/ns.node-1.0.0.pwpkg"],
                BOT_INDEX: ["index.json"],
            },
        )
        self.assertEqual(run(table, after=BOT_INDEX), [])

    def test_a_generated_file_mixed_with_a_submission_is_reviewed(self):
        table = routes(
            [DIRECT],
            [],
            files={DIRECT: ["index.json", "packages/ns/node/1.0.0/node.pwnode"]},
        )
        self.assertTrue(run(table, after=DIRECT))

    def test_a_forced_push_is_refused(self):
        table = routes([PR_COMMIT, MERGE], [review(MAINTAINER, "APPROVED", HEAD)])
        self.assertIn("forced push", run(table, forced=True)[0])

    def test_a_new_branch_must_start_empty(self):
        empty = {f"repos/{REPO}/git/trees/{MERGE}": {"truncated": False, "tree": [
            {"type": "blob", "path": "publishers/.gitkeep"},
            {"type": "blob", "path": ".github/workflows/publish.yml"},
        ]}}
        self.assertEqual(run(empty, before=gate.ZERO), [])
        seeded = {f"repos/{REPO}/git/trees/{MERGE}": {"truncated": False, "tree": [
            {"type": "blob", "path": "packages/ns/node/1.0.0/node.pwnode"},
        ]}}
        self.assertIn("must start empty", run(seeded, before=gate.ZERO)[0])

    def test_api_errors_and_inconsistent_answers_fail_closed(self):
        table = routes([PR_COMMIT, MERGE], [review(MAINTAINER, "APPROVED", HEAD)])
        table[f"repos/{REPO}/pulls/7/reviews"] = gate.Refused("HTTP 502")
        with self.assertRaises(gate.Refused):
            run(table)
        table = routes([PR_COMMIT, MERGE], [review(MAINTAINER, "APPROVED", HEAD)])
        table[f"repos/{REPO}/compare/{BEFORE}...{MERGE}"]["total_commits"] = 300
        self.assertTrue(run(table))
        table[f"repos/{REPO}/compare/{BEFORE}...{MERGE}"]["status"] = "diverged"
        self.assertIn("not a fast-forward", run(table)[0])

    def test_maintainer_ids_must_be_numeric(self):
        self.assertEqual(gate.parse_maintainers("1001, 1002"), {1001, 1002})
        self.assertEqual(gate.parse_maintainers(""), set())
        for bad in ("octocat", "0123", "-5", "1001;1002"):
            with self.assertRaises(gate.Refused):
                gate.parse_maintainers(bad)

    def test_no_maintainers_means_nothing_is_approved(self):
        table = routes([PR_COMMIT, MERGE], [review(MAINTAINER, "APPROVED", HEAD)])
        self.assertTrue(run(table, maintainers=()))


if __name__ == "__main__":
    unittest.main()
