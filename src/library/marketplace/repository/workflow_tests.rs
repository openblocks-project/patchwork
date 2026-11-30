//! Security properties of the Marketplace workflows (the templates in
//! `marketplace/`, installed on `main` and the `catalogue` branch). These
//! cannot run on GitHub from a test, so their structure is checked here,
//! and the Publish approval gate's own tests (Python) are run.

const PUBLISH: &str =
    include_str!("../../../../marketplace/catalogue-repository/.github/workflows/publish.yml");
const VALIDATE: &str =
    include_str!("../../../../marketplace/catalogue-repository/.github/workflows/validate.yml");
const GUARD: &str =
    include_str!("../../../../marketplace/default-branch/.github/workflows/submission-paths.yml");
const PUSH_SCRIPT: &str =
    include_str!("../../../../marketplace/catalogue-repository/.github/scripts/push.sh");
const PUBLISH_SCRIPT: &str =
    include_str!("../../../../marketplace/catalogue-repository/.github/scripts/publish.sh");

/// The YAML lines that are not comments.
fn code(workflow: &str) -> Vec<&str> {
    workflow
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .collect()
}

/// The body of the step named `name` (until the next step).
fn step<'a>(workflow: &'a str, name: &str) -> &'a str {
    let start = workflow
        .find(&format!("- name: {name}"))
        .unwrap_or_else(|| panic!("step {name:?} missing"));
    let rest = &workflow[start + 2..];
    let end = rest.find("\n      - name:").map_or(rest.len(), |i| i);
    &rest[..end]
}

fn position(workflow: &str, needle: &str) -> usize {
    workflow
        .find(needle)
        .unwrap_or_else(|| panic!("{needle:?} missing"))
}

// S2: every action is pinned to a full commit hash (no tags or branches).
#[test]
fn every_marketplace_action_is_pinned_to_a_commit() {
    for (name, workflow) in [
        ("publish", PUBLISH),
        ("validate", VALIDATE),
        ("guard", GUARD),
    ] {
        let uses: Vec<&str> = code(workflow)
            .into_iter()
            .filter(|line| line.trim_start().starts_with("uses:") || line.contains("- uses:"))
            .collect();
        assert!(!uses.is_empty(), "{name}: no actions found");
        for line in uses {
            let reference = line
                .split("uses:")
                .nth(1)
                .unwrap()
                .split('#')
                .next()
                .unwrap()
                .trim();
            let (_, hash) = reference
                .split_once('@')
                .unwrap_or_else(|| panic!("{name}: unpinned {reference}"));
            assert!(
                hash.len() == 40 && hash.chars().all(|c| c.is_ascii_hexdigit()),
                "{name}: {reference} is not pinned to a full commit hash"
            );
        }
    }
}

// S1: the deploy key exists only in the final push step; nothing keeps
// credentials in a checkout; the validator and its dependencies' build
// scripts run before (and without) the key.
#[test]
fn the_deploy_key_is_only_given_to_the_final_push() {
    let lines = code(PUBLISH);
    let secrets: Vec<&&str> = lines.iter().filter(|l| l.contains("secrets.")).collect();
    assert_eq!(
        secrets.len(),
        1,
        "exactly one secret reference: {secrets:?}"
    );
    assert!(secrets[0].contains("secrets.CATALOGUE_DEPLOY_KEY"));
    let push = step(PUBLISH, "Push (the only step with the deploy key)");
    assert!(push.contains("secrets.CATALOGUE_DEPLOY_KEY"));
    assert!(push.contains("push.sh"));
    // The push is the last step, after building, approving and generating.
    let push_at = position(PUBLISH, "- name: Push (the only step with the deploy key)");
    for earlier in [
        "- name: Build the validator",
        "- name: Check publication approvals",
        "- name: Validate and generate",
    ] {
        assert!(
            position(PUBLISH, earlier) < push_at,
            "{earlier} must come first"
        );
    }
    assert!(
        !PUBLISH[push_at..].contains("\n      - name:"),
        "the push is the last step"
    );
    // No credential kept by any checkout, and no ssh-key input.
    let checkouts = lines
        .iter()
        .filter(|l| l.contains("actions/checkout@"))
        .count();
    let without = lines
        .iter()
        .filter(|l| l.contains("persist-credentials: false"))
        .count();
    assert_eq!(checkouts, without, "every checkout drops its credentials");
    assert!(!PUBLISH.contains("ssh-key:"));
    // The key is never written to a git config; its file is removed.
    assert!(!code(PUSH_SCRIPT).iter().any(|l| l.contains("git config")));
    assert!(PUSH_SCRIPT.contains("trap 'rm -rf \"$work\"' EXIT"));
    assert!(PUSH_SCRIPT.contains("StrictHostKeyChecking=yes"));
    // Only generated files are pushed; nothing without the key.
    assert!(PUSH_SCRIPT.contains("only artifacts/ and index.json are generated"));
    assert!(PUSH_SCRIPT.contains("the deploy key is not available"));
}

// S5: no Actions cache where trust matters (Publish holds the key; the
// guard decides the required status).
#[test]
fn publish_and_the_guard_use_no_actions_cache() {
    for (name, workflow) in [("publish", PUBLISH), ("guard", GUARD)] {
        let cached = code(workflow)
            .into_iter()
            .any(|l| l.contains("rust-cache") || l.contains("actions/cache"));
        assert!(!cached, "{name} must not restore or save a cache");
    }
}

// S9: Publish checks approvals (by GitHub's API, not the submitter's
// identity) before generating, with read-only permissions.
#[test]
fn publish_requires_approval_and_has_read_only_permissions() {
    let approvals = step(PUBLISH, "Check publication approvals");
    assert!(approvals.contains("check_publish_approvals.py"));
    assert!(approvals.contains("MAINTAINER_IDS: ${{ vars.MAINTAINER_IDS }}"));
    assert!(approvals.contains("EVENT_FORCED: ${{ github.event.forced }}"));
    assert!(!approvals.contains("secrets."));
    let lines = code(PUBLISH);
    assert!(
        !lines.iter().any(|l| l.contains(": write")),
        "no write permission"
    );
    assert!(PUBLISH.contains("permissions:\n  contents: read\n"));
    assert!(lines.iter().any(|l| l.trim() == "pull-requests: read"));
    assert!(PUBLISH.contains("on:\n  push:\n    branches: [catalogue]\n"));
    assert!(!lines.iter().any(|l| l.contains("pull_request")));
    assert!(PUBLISH.contains("environment: publish"));
    // The event's own commit is published, never a newer, unchecked tip.
    let checkout = step(PUBLISH, "Check out the catalogue at the pushed commit");
    assert!(checkout.contains("ref: ${{ github.sha }}"));
    // Publish's own commits never make the next run publish again.
    assert!(PUBLISH_SCRIPT.contains("':(exclude)index.json' ':(exclude)artifacts'"));
}

// Fork pull requests get no secrets and cannot change privileged workflows:
// Validate runs as `pull_request` without secrets; the guard runs from
// `main` (`pull_request_target`), reads only, and builds nothing from the PR.
#[test]
fn pull_request_workflows_get_no_secrets_or_write_access() {
    let validate = code(VALIDATE);
    assert!(VALIDATE.contains("on:\n  pull_request:\n    branches: [catalogue]\n"));
    assert!(!validate.iter().any(|l| l.contains("pull_request_target")));
    assert!(!validate.iter().any(|l| l.contains("secrets.")));
    assert!(!validate.iter().any(|l| l.contains(": write")));
    let checkouts = validate
        .iter()
        .filter(|l| l.contains("actions/checkout@"))
        .count();
    let without = validate
        .iter()
        .filter(|l| l.contains("persist-credentials: false"))
        .count();
    assert_eq!(checkouts, without);

    let guard = code(GUARD);
    assert!(GUARD.contains("pull_request_target:"));
    assert!(GUARD.contains("branches: [catalogue]"));
    assert!(GUARD.contains("permissions: {}"));
    assert!(!guard.iter().any(|l| l.contains("secrets.")));
    // Only the report job may write, and only commit statuses.
    let writes: Vec<&&str> = guard.iter().filter(|l| l.contains(": write")).collect();
    assert_eq!(writes.len(), 1, "{writes:?}");
    assert_eq!(writes[0].trim(), "statuses: write");
    let report = &GUARD[position(GUARD, "\n  report:")..];
    assert!(
        !code(report).iter().any(|l| {
            let l = l.trim_start();
            l.starts_with("uses:") || l.starts_with("- uses:")
        }),
        "the report job checks out and runs nothing"
    );
    // The checker is the pinned validator, never the pull request.
    assert!(GUARD.contains("repository: ${{ vars.PATCHWORK_REPOSITORY }}"));
    assert!(GUARD.contains("ref: ${{ vars.PATCHWORK_COMMIT }}"));
    assert!(!GUARD.contains("github.event.pull_request.head.ref"));
}

// The Publish approval gate's own tests (simulated GitHub answers): fork
// submissions, modified workflows, unauthorized publishing, changes after
// approval, self-approval, forced pushes, API failures.
#[test]
fn the_publish_approval_gate_tests_pass() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let run = std::process::Command::new("python")
        .args(["-I", "-B", "-m", "unittest", "discover", "-s"])
        .arg(root.join("marketplace").join("tests"))
        .args(["-p", "test_*.py"])
        .output();
    match run {
        Ok(output) => assert!(
            output.status.success(),
            "approval gate tests failed:\n{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ),
        Err(error) => eprintln!("python is not available; approval gate tests skipped: {error}"),
    }
}
