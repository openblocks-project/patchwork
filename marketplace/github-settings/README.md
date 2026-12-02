# GitHub settings the Marketplace depends on

`catalogue-ruleset.json` is the ruleset for the `catalogue` branch, in
GitHub's ruleset format (Settings -> Rules -> Rulesets -> New -> Import a
ruleset, or `POST /repos/<owner>/<repo>/rulesets`). The workflows and the
Publish approval gate rely on it; `cargo test` checks that it stays
consistent with them (`workflow_tests.rs`):

- **Required checks and their source (S10).** "Submission paths" (the
  commit status the guard on `main` posts) and "Validate submission" (the
  Validate job), each restricted to integration id **15368**, the GitHub
  Actions app. A status of the same name posted by a person or another app
  (for example with a personal token by someone with write access) does
  not satisfy them.
- **Reviews.** Pull request required, 1 approval, Code Owner review, stale
  approvals dismissed, approval of the most recent push (S9: a submission
  changed after its approval needs a new one).
- **Merge methods.** Merge or squash only. The approval gate matches each
  change to the merge commit GitHub records for its pull request; rebase
  merges would produce unmatched commits (refused).
- **History.** No force pushes, no deletion.
- **Bypass.** Deploy keys only (the Publish push job). No standing bypass
  for maintainers or administrators.

Apply it only after both checks have run once on a pull request (so they
are selectable), and immediately after the `catalogue` branch is created.
