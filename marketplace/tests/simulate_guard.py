"""Local simulation of the "Submission paths" guard's decision.

Runs `patchwork catalogue check-paths` exactly as submission-paths.yml does
(same arguments, the same saved GitHub API answers), against synthesized
pull requests. Covers the guard's own part of deployment gate tests 2-4
and 6, plus maintainer and fail-closed cases. GitHub's own behaviour
(where statuses attach, fork tokens, ruleset sources) needs the live gate.

    python -I -B marketplace/tests/simulate_guard.py VALIDATOR
"""

import json
import pathlib
import subprocess
import sys
import tempfile

HEAD = "c" * 40
OTHER = "d" * 40
CONTRIBUTOR, MAINTAINER = 101, 900
MAINTAINERS = "900,901"


def pull(changed, author, head=HEAD, base="catalogue"):
    return {
        "number": 7, "state": "open", "changed_files": changed,
        "user": {"login": f"user{author}", "id": author, "type": "User"},
        "head": {"sha": head, "ref": "submission", "repo": {"full_name": "someone/fork"}},
        "base": {"sha": "e" * 40, "ref": base},
    }


def entry(name, status="added", previous=None):
    item = {"sha": "0", "filename": name, "status": status, "additions": 1, "deletions": 0, "changes": 1}
    if previous:
        item["previous_filename"] = previous
    return item


def run(validator, files, author=CONTRIBUTOR, before=None, after=None, base="catalogue",
        maintainers=MAINTAINERS, drop_last_page=False):
    with tempfile.TemporaryDirectory() as tmp:
        tmp = pathlib.Path(tmp)
        pages = tmp / "pages"
        pages.mkdir()
        chunks = [files[i:i + 100] for i in range(0, len(files), 100)]
        if len(files) % 100 == 0:
            chunks.append([])
        if drop_last_page:
            chunks = chunks[:-1]
        for n, chunk in enumerate(chunks, 1):
            (pages / f"{n}.json").write_text(json.dumps(chunk))
        (tmp / "before.json").write_text(json.dumps(before or pull(len(files), author, base=base)))
        (tmp / "after.json").write_text(json.dumps(after or pull(len(files), author, base=base)))
        result = subprocess.run(
            [validator, "catalogue", "check-paths", "--repository", "owner/patchwork",
             "--pull-before", str(tmp / "before.json"), "--pull-after", str(tmp / "after.json"),
             "--pages", str(pages), "--head-sha", HEAD, "--default-branch", "catalogue",
             "--maintainer-ids", maintainers],
            capture_output=True, text=True,
        )
        return result.returncode, (result.stdout + result.stderr).strip()


def main(validator):
    package = [entry("packages/acme/gain/1.0.0/package.json"), entry("packages/acme/gain/1.0.0/gain.pwnode")]
    cases = [
        ("contributor package submission passes", dict(files=package), 0),
        ("gate 2: a contributor PR adding .github/workflows/x.yml fails",
         dict(files=package + [entry(".github/workflows/x.yml")]), 1),
        ("gate 3: a look-alike 'Submission paths' workflow in a PR fails the guard",
         dict(files=[entry(".github/workflows/submission-paths.yml")]), 1),
        ("a contributor changing index.json fails", dict(files=[entry("index.json", "modified")]), 1),
        ("a contributor adding an artifact fails", dict(files=[entry("artifacts/acme.gain/1.0.0/x.pwpkg")]), 1),
        ("a contributor changing the Publish scripts fails",
         dict(files=[entry(".github/scripts/check_publish_approvals.py", "modified")]), 1),
        ("a rename out of .github is checked at both ends",
         dict(files=[entry("packages/acme/x.md", "renamed", previous=".github/workflows/publish.yml")]), 1),
        ("a maintainer may change catalogue configuration",
         dict(files=[entry(".github/workflows/validate.yml", "modified")], author=MAINTAINER), 0),
        ("nobody, not even a maintainer, may change index.json",
         dict(files=[entry("index.json", "modified")], author=MAINTAINER), 1),
        ("gate 4: the head changed during the check fails",
         dict(files=package, after=pull(2, CONTRIBUTOR, head=OTHER)), 1),
        ("gate 6: a PR targeting main fails", dict(files=package, base="main"), 1),
        ("an incomplete changed-file list fails closed",
         dict(files=[entry(f"packages/acme/gain/1.0.0/f{i}.json") for i in range(150)], drop_last_page=True), 1),
        ("a malformed MAINTAINER_IDS fails every PR", dict(files=package, maintainers="octocat"), 1),
    ]
    failures = 0
    for name, kwargs, expected in cases:
        code, output = run(validator, **kwargs)
        ok = (code == 0) == (expected == 0)
        failures += not ok
        print(f"{'PASS' if ok else 'FAIL'}: {name} (exit {code})")
        if not ok:
            print("   ", output.replace("\n", "\n    "))
    print(f"{len(cases) - failures} of {len(cases)} guard simulation checks passed.")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1]))
