"""Tests for the Publish approval gate (catalogue .github/scripts/
check_publish_approvals.py): real git histories (merge commits, squash
merges, direct pushes, Publish's own commits) and simulated GitHub API
answers, including pagination.

Run: python -I -B -m unittest discover -s marketplace/tests -p "test_*.py"
(also run by the Rust test suite).
"""

import importlib.util
import pathlib
import subprocess
import sys
import tempfile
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
MAINTAINERS = {MAINTAINER, SECOND}


class FakeGitHub:
    """Answers list endpoints page by page (per_page=100) from a table."""

    def __init__(self):
        self.lists = {}
        self.fail = set()

    def get(self, path):
        base, _, query = path.partition("?")
        params = dict(p.split("=", 1) for p in query.split("&") if p)
        key = base + (f"?state={params['state']}&base={params['base']}" if "state" in params else "")
        if key in self.fail:
            raise gate.Refused(f"HTTP 502 for {key}")
        if key not in self.lists:
            raise gate.Refused(f"unexpected API call {path}")
        page, per_page = int(params.get("page", 1)), int(params.get("per_page", 30))
        items = self.lists[key]
        return items[(page - 1) * per_page: page * per_page]

    def get_all(self, path):
        return gate.GitHub.get_all(self, path)


class Catalogue:
    """A real catalogue repository plus the GitHub records of its PRs."""

    def __init__(self, test):
        self.tmp = tempfile.TemporaryDirectory()
        test.addCleanup(self.tmp.cleanup)
        self.dir = pathlib.Path(self.tmp.name) / "catalogue"
        self.api = FakeGitHub()
        self.prs = []
        self.api.lists[f"repos/{REPO}/pulls?state=closed&base={BRANCH}"] = self.prs
        self.next_pr = 1
        self.git("init", "-q", "-b", BRANCH, str(self.dir), cwd=self.tmp.name)
        self.write("publishers/.gitkeep", "")
        self.write("packages/.gitkeep", "")
        self.write(".github/workflows/publish.yml", "name: Publish\n")
        self.write("moderation.json", '{"yanked": {}}\n')
        self.root = self.commit("bootstrap")

    def git(self, *args, cwd=None):
        result = subprocess.run(
            ["git", "-c", "user.name=t", "-c", "user.email=t@example.invalid",
             "-c", "core.autocrlf=false", *args],
            cwd=cwd or self.dir, capture_output=True, text=True, check=True,
        )
        return result.stdout.strip()

    def write(self, path, text):
        target = self.dir / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(text)

    def commit(self, message):
        self.git("add", "-A")
        self.git("commit", "-q", "--allow-empty", "-m", message)
        return self.git("rev-parse", "HEAD")

    def direct(self, files=None, delete=(), message="direct"):
        for path, text in (files or {}).items():
            self.write(path, text)
        for path in delete:
            self.git("rm", "-q", path)
        return self.commit(message)

    def pull_request(self, files=None, delete=(), author=CONTRIBUTOR, reviews=None,
                     committers=(), squash=False):
        """Merge a PR (merge commit, or squash) and record it like GitHub."""
        number = self.next_pr
        self.next_pr += 1
        if squash:
            for path, text in (files or {}).items():
                self.write(path, text)
            for path in delete:
                self.git("rm", "-q", path)
            merge = self.commit(f"PR #{number} (squash)")
            head = "f" * 40
        else:
            self.git("checkout", "-q", "-b", f"pr{number}")
            for path, text in (files or {}).items():
                self.write(path, text)
            for path in delete:
                self.git("rm", "-q", path)
            head = self.commit(f"PR #{number}")
            self.git("checkout", "-q", BRANCH)
            self.git("merge", "-q", "--no-ff", "-m", f"Merge PR #{number}", f"pr{number}")
            merge = self.git("rev-parse", "HEAD")
        reviews = [{"user": {"id": MAINTAINER}, "state": "APPROVED", "commit_id": head}] \
            if reviews is None else [dict(r, commit_id=r.get("commit_id", head)) for r in reviews]
        self.prs.append({
            "number": number, "user": {"id": author}, "head": {"sha": head},
            "base": {"ref": BRANCH}, "merged_at": "2026-11-30T12:00:00Z",
            "merge_commit_sha": merge,
        })
        self.api.lists[f"repos/{REPO}/pulls/{number}/reviews"] = reviews
        self.api.lists[f"repos/{REPO}/pulls/{number}/commits"] = [
            {"author": {"id": author}, "committer": {"id": 19864447}}
        ] + [{"author": {"id": c}, "committer": {"id": c}} for c in committers]
        return merge, head

    def publish(self):
        """Publish's own commits: generated files only, no pull request."""
        self.write("artifacts/acme.gain/1.0.0/acme.gain-1.0.0.pwpkg", "bytes")
        self.commit("Publish artifacts")
        self.write("index.json", '{"kind": "patchwork-catalogue"}\n')
        return self.commit("Publish index")

    def check(self, forced=False, maintainers=MAINTAINERS, directory=None):
        head = self.git("rev-parse", "HEAD")
        return gate.check(self.api, gate.Git(str(directory or self.dir)), REPO, head,
                          forced, set(maintainers), BRANCH)


PACKAGE = {"packages/acme/gain/1.0.0/gain.pwnode": "{}", "publishers/acme.json": "{}"}


class PublishApprovalGate(unittest.TestCase):
    def test_an_approved_merged_submission_is_published(self):
        c = Catalogue(self)
        c.pull_request(PACKAGE)
        c.publish()
        self.assertEqual(c.check(), [])

    def test_an_approved_squash_merge_is_published(self):
        c = Catalogue(self)
        c.pull_request(PACKAGE, squash=True)
        self.assertEqual(c.check(), [])

    def test_an_unreviewed_submission_is_refused(self):
        c = Catalogue(self)
        c.pull_request(PACKAGE, reviews=[])
        problems = c.check()
        self.assertTrue(problems)
        self.assertIn("no approval on its final commit", problems[0])

    def test_changes_after_the_approval_are_refused(self):
        c = Catalogue(self)
        c.pull_request(PACKAGE, reviews=[{"user": {"id": MAINTAINER}, "state": "APPROVED",
                                          "commit_id": "0" * 40}])
        self.assertIn("changed after its approval", c.check()[0])

    def test_review_state_semantics(self):
        c = Catalogue(self)
        c.pull_request(PACKAGE, reviews=[
            {"user": {"id": MAINTAINER}, "state": "APPROVED"},
            {"user": {"id": MAINTAINER}, "state": "CHANGES_REQUESTED"},
        ])
        self.assertTrue(c.check(), "a later change request withdraws the approval")
        c = Catalogue(self)
        c.pull_request(PACKAGE, reviews=[
            {"user": {"id": MAINTAINER}, "state": "APPROVED"},
            {"user": {"id": MAINTAINER}, "state": "DISMISSED"},
        ])
        self.assertTrue(c.check(), "a dismissed approval does not count")
        c = Catalogue(self)
        c.pull_request(PACKAGE, reviews=[
            {"user": {"id": MAINTAINER}, "state": "APPROVED"},
            {"user": {"id": MAINTAINER}, "state": "COMMENTED"},
        ])
        self.assertEqual(c.check(), [], "a comment does not withdraw it")

    def test_only_an_uninvolved_maintainer_approves(self):
        c = Catalogue(self)
        c.pull_request(PACKAGE, reviews=[{"user": {"id": OUTSIDER}, "state": "APPROVED"}])
        self.assertTrue(c.check(), "a non-maintainer")
        c = Catalogue(self)
        c.pull_request({".github/workflows/publish.yml": "changed\n"}, author=MAINTAINER)
        self.assertTrue(c.check(), "self-approval of a workflow change")
        c = Catalogue(self)
        c.pull_request(PACKAGE, reviews=[{"user": {"id": SECOND}, "state": "APPROVED"}],
                       committers=(SECOND,))
        self.assertTrue(c.check(), "the approver committed to the pull request")
        c = Catalogue(self)
        c.pull_request({".github/workflows/publish.yml": "changed\n"}, author=MAINTAINER,
                       reviews=[{"user": {"id": SECOND}, "state": "APPROVED"}])
        self.assertEqual(c.check(), [], "another maintainer approved")

    def test_content_that_landed_earlier_is_checked_again_later(self):
        # An unreviewed direct commit is refused, and stays refused when a
        # later, approved pull request triggers Publish.
        c = Catalogue(self)
        c.direct({"packages/evil/x/1.0.0/x.pwnode": "{}"})
        self.assertTrue(c.check())
        c.pull_request(PACKAGE)
        problems = c.check()
        self.assertTrue(problems)
        self.assertIn("packages/evil/x/1.0.0/x.pwnode", problems[0])
        # Removed again through an approved pull request: clean.
        c.pull_request(delete=["packages/evil/x/1.0.0/x.pwnode"])
        self.assertEqual(c.check(), [])

    def test_unreviewed_deletions_and_renames_are_refused(self):
        c = Catalogue(self)
        c.pull_request(PACKAGE)
        c.direct(delete=["packages/acme/gain/1.0.0/gain.pwnode"])
        self.assertTrue(c.check(), "an unreviewed takedown")
        c = Catalogue(self)
        c.pull_request(PACKAGE)
        (c.dir / "artifacts").mkdir(exist_ok=True)
        c.git("mv", "packages/acme/gain/1.0.0/gain.pwnode", "artifacts/gain.pwnode")
        c.commit("rename into artifacts/")
        self.assertTrue(c.check(), "a rename into a generated folder")
        c = Catalogue(self)
        c.direct({"moderation.json": '{"yanked": {"x@1": "spam"}}\n'})
        self.assertTrue(c.check(), "an unreviewed moderation change")

    def test_a_pull_request_may_not_change_generated_files(self):
        c = Catalogue(self)
        c.pull_request({"index.json": "{}"})
        self.assertIn("changed generated files", c.check()[0])

    def test_publish_commits_need_no_review(self):
        c = Catalogue(self)
        c.pull_request(PACKAGE)
        c.publish()
        c.publish()
        self.assertEqual(c.check(), [])

    def test_rebase_merges_are_refused(self):
        c = Catalogue(self)
        # Two rebased commits on the mainline; GitHub records only the last.
        c.direct({"packages/acme/gain/1.0.0/gain.pwnode": "{}"}, message="rebased 1")
        last = c.direct({"publishers/acme.json": "{}"}, message="rebased 2")
        c.prs.append({"number": 9, "user": {"id": CONTRIBUTOR}, "head": {"sha": last},
                      "base": {"ref": BRANCH}, "merged_at": "x", "merge_commit_sha": last})
        c.api.lists[f"repos/{REPO}/pulls/9/reviews"] = [
            {"user": {"id": MAINTAINER}, "state": "APPROVED", "commit_id": last}]
        c.api.lists[f"repos/{REPO}/pulls/9/commits"] = []
        problems = c.check()
        self.assertEqual(len(problems), 1)
        self.assertIn("gain.pwnode", problems[0])

    def test_the_bootstrap_must_be_the_only_root_and_empty(self):
        c = Catalogue(self)
        c.git("checkout", "-q", "--orphan", "other")
        c.git("rm", "-r", "-q", "--cached", ".")
        c.git("clean", "-f", "-d", "-q")
        c.write("packages/evil/x.pwnode", "{}")
        c.commit("unrelated root")
        c.git("checkout", "-q", BRANCH)
        c.git("merge", "-q", "--allow-unrelated-histories", "-m", "join", "other")
        problems = c.check()
        self.assertTrue(problems, "an unreviewed history merged in")
        self.assertIn("packages/evil/x.pwnode", problems[0])
        # A bootstrap commit that already holds a submission is refused.
        seeded = Catalogue(self)
        seeded.git("checkout", "-q", "--orphan", "fresh")
        seeded.write("packages/acme/x/1.0.0/x.pwnode", "{}")
        seeded.git("add", "-A")
        seeded.git("commit", "-q", "-m", "seeded bootstrap")
        self.assertIn("must not add submissions", seeded.check()[0])

    def test_forced_pushes_and_shallow_clones_are_refused(self):
        c = Catalogue(self)
        c.pull_request(PACKAGE)
        self.assertIn("forced push", c.check(forced=True)[0])
        shallow = pathlib.Path(c.tmp.name) / "shallow"
        c.git("clone", "-q", "--depth", "1", f"file://{c.dir.as_posix()}", str(shallow))
        with self.assertRaises(gate.Refused):
            c.check(directory=shallow)

    def test_every_page_of_pull_requests_is_read(self):
        c = Catalogue(self)
        for n in range(150):
            c.prs.append({"number": 1000 + n, "user": {"id": CONTRIBUTOR}, "head": {"sha": "0" * 40},
                          "base": {"ref": BRANCH}, "merged_at": "x", "merge_commit_sha": f"{n:040x}"})
        c.pull_request(PACKAGE)  # appended last: on page 2
        self.assertEqual(c.check(), [])

    def test_api_errors_fail_closed(self):
        c = Catalogue(self)
        c.pull_request(PACKAGE)
        c.api.fail.add(f"repos/{REPO}/pulls/1/reviews")
        with self.assertRaises(gate.Refused):
            c.check()

    def test_maintainer_ids(self):
        self.assertEqual(gate.parse_maintainers("1001, 1002"), {1001, 1002})
        self.assertEqual(gate.parse_maintainers(""), set())
        for bad in ("octocat", "0123", "-5", "1001;1002"):
            with self.assertRaises(gate.Refused):
                gate.parse_maintainers(bad)
        c = Catalogue(self)
        c.pull_request(PACKAGE)
        self.assertTrue(c.check(maintainers=()), "no maintainers: nothing is approved")


if __name__ == "__main__":
    unittest.main()
