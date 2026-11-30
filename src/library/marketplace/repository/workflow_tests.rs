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

/// The lines that are not comments.
fn code(text: &str) -> Vec<&str> {
    text.lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .collect()
}

fn has(text: &str, needle: &str) -> bool {
    code(text).iter().any(|l| l.contains(needle))
}

/// The text of job `name` under `jobs:` (until the next job).
fn job<'a>(workflow: &'a str, name: &str) -> &'a str {
    let jobs = position(workflow, "\njobs:\n");
    let section = &workflow[jobs..];
    let start = section
        .find(&format!("\n  {name}:\n"))
        .unwrap_or_else(|| panic!("job {name} missing"));
    let rest = &section[start + 1..];
    // The job ends where the next line indented by exactly two spaces starts.
    let end = rest
        .match_indices('\n')
        .map(|(i, _)| i)
        .find(|&i| {
            let next = &rest[i + 1..];
            next.starts_with("  ") && !next.starts_with("   ")
        })
        .unwrap_or(rest.len());
    &rest[..end]
}

/// The step named `name` within `text` (until the next step).
fn step<'a>(text: &'a str, name: &str) -> &'a str {
    let start = text
        .find(&format!("- name: {name}"))
        .unwrap_or_else(|| panic!("step {name:?} missing"));
    let rest = &text[start + 2..];
    let end = rest.find("\n      - name:").unwrap_or(rest.len());
    &rest[..end]
}

fn position(text: &str, needle: &str) -> usize {
    text.find(needle)
        .unwrap_or_else(|| panic!("{needle:?} missing"))
}

fn uses(text: &str) -> Vec<String> {
    code(text)
        .into_iter()
        .filter_map(|line| {
            let line = line.trim_start().trim_start_matches("- ");
            line.strip_prefix("uses:")
                .map(|r| r.split('#').next().unwrap().trim().to_string())
        })
        .collect()
}

// S2: every action is pinned to a full commit hash (no tags or branches).
#[test]
fn every_marketplace_action_is_pinned_to_a_commit() {
    for (name, workflow) in [
        ("publish", PUBLISH),
        ("validate", VALIDATE),
        ("guard", GUARD),
    ] {
        let all = uses(workflow);
        assert!(!all.is_empty(), "{name}: no actions found");
        for reference in all {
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

// S1/H2: the deploy key lives in a separate job on a fresh runner, which
// builds nothing and runs only GitHub's own pinned actions and push.sh.
#[test]
fn the_deploy_key_is_isolated_in_the_push_job() {
    let generate = job(PUBLISH, "generate");
    let push = job(PUBLISH, "push");
    // Exactly one secret, in the push job's last step.
    assert_eq!(
        code(PUBLISH)
            .iter()
            .filter(|l| l.contains("secrets"))
            .count(),
        1,
        "exactly one secret reference"
    );
    let last = step(push, "Verify and push (the only step with the deploy key)");
    assert!(last.contains("DEPLOY_KEY: ${{ secrets.CATALOGUE_DEPLOY_KEY }}"));
    assert!(last.contains("bash .github/scripts/push.sh"));
    assert!(!push[position(push, "- name: Verify and push")..][2..].contains("- name:"));
    // The generate job: no secret, no environment.
    assert!(!has(generate, "secrets"));
    assert!(!has(generate, "environment:"));
    // The push job: environment publish, after generate, a fresh runner,
    // and nothing that builds or runs third-party code.
    assert!(has(push, "environment: publish"));
    assert!(has(push, "needs: generate"));
    assert!(has(push, "runs-on: ubuntu-latest"));
    for forbidden in [
        "cargo",
        "rust-toolchain",
        "rust-cache",
        "patchwork.exe",
        "python",
        "pip install",
        "npm ",
    ] {
        assert!(!has(push, forbidden), "push job runs {forbidden}");
    }
    for action in uses(push) {
        assert!(
            action.starts_with("actions/checkout@")
                || action.starts_with("actions/download-artifact@"),
            "push job runs {action}"
        );
    }
    for line in code(PUBLISH) {
        for persisted in ["GITHUB_ENV", "GITHUB_PATH", "BASH_ENV"] {
            if line.contains(persisted) {
                assert!(
                    generate.contains(line),
                    "only the generate job may touch {persisted}: {line}"
                );
            }
        }
    }
    // Every checkout drops its credentials; no ssh-key input anywhere.
    let checkouts = code(PUBLISH)
        .iter()
        .filter(|l| l.contains("actions/checkout@"))
        .count();
    let without = code(PUBLISH)
        .iter()
        .filter(|l| l.contains("persist-credentials: false"))
        .count();
    assert_eq!(checkouts, without, "every checkout drops its credentials");
    assert!(!PUBLISH.contains("ssh-key:"));
}

// push.sh trusts nothing from the generate job and keeps the key off disk
// configs: it verifies the bundle, disables hooks and pins ssh.
#[test]
fn push_sh_verifies_the_bundle_before_the_key_is_used() {
    let key_at = position(PUSH_SCRIPT, "printf '%s\\n' \"$DEPLOY_KEY\"");
    for check in [
        "git bundle verify",
        "the bundle does not build on the pushed commit",
        "must hold 1 or 2 commits",
        "the bundle contains a merge",
        "--no-renames",
        "only artifacts/ and index.json are generated",
        "only regular files are added or updated",
        "the deploy key is not available",
    ] {
        assert!(
            position(PUSH_SCRIPT, check) < key_at,
            "{check} must come before the key"
        );
    }
    assert!(!code(PUSH_SCRIPT).iter().any(|l| l.contains("git config")));
    assert!(PUSH_SCRIPT.contains("trap 'rm -rf \"$work\"' EXIT"));
    assert!(PUSH_SCRIPT.contains("StrictHostKeyChecking=yes"));
    assert!(PUSH_SCRIPT.contains("core.hooksPath=/dev/null push"));
    assert!(PUSH_SCRIPT.contains("${SSH_BIN:-/usr/bin/ssh}"));
}

// S5: no Actions cache where trust matters (Publish; the guard decides the
// required status).
#[test]
fn publish_and_the_guard_use_no_actions_cache() {
    for (name, workflow) in [("publish", PUBLISH), ("guard", GUARD)] {
        assert!(
            !has(workflow, "rust-cache") && !has(workflow, "actions/cache"),
            "{name} must not restore or save a cache"
        );
    }
}

// S9/M1/H1: the gate checks the whole history before anything is built;
// the generate job has the full history; read-only permissions.
#[test]
fn publish_checks_approvals_on_the_full_history_first() {
    let generate = job(PUBLISH, "generate");
    let checkout = step(
        generate,
        "Check out the catalogue at the pushed commit (full history)",
    );
    assert!(checkout.contains("ref: ${{ github.sha }}"));
    assert!(checkout.contains("fetch-depth: 0"));
    let gate = step(generate, "Check publication approvals");
    assert!(gate.contains("check_publish_approvals.py"));
    assert!(gate.contains("MAINTAINER_IDS: ${{ vars.MAINTAINER_IDS }}"));
    assert!(gate.contains("EVENT_FORCED: ${{ github.event.forced }}"));
    assert!(gate.contains("REPO_DIR: catalogue"));
    let gate_at = position(generate, "- name: Check publication approvals");
    for later in [
        "- name: Install Rust",
        "- name: Build the validator",
        "- name: Validate and generate",
    ] {
        assert!(
            gate_at < position(generate, later),
            "the gate runs before {later}"
        );
    }
    assert!(!has(PUBLISH, ": write"), "no write permission");
    assert!(PUBLISH.contains("on:\n  push:\n    branches: [catalogue]\n"));
    assert!(!has(PUBLISH, "pull_request"));
    // publish.sh refuses a shallow clone (the endless-loop guard) and takes
    // generated_at from content commits only.
    assert!(PUBLISH_SCRIPT.contains("--is-shallow-repository"));
    assert!(PUBLISH_SCRIPT.contains("':(exclude)index.json' ':(exclude)artifacts'"));
}

// Fork pull requests get no secrets and cannot change privileged workflows.
#[test]
fn pull_request_workflows_get_no_secrets_or_write_access() {
    assert!(VALIDATE.contains("on:\n  pull_request:\n    branches: [catalogue]\n"));
    assert!(!has(VALIDATE, "pull_request_target"));
    assert!(!has(VALIDATE, "secrets"));
    assert!(!has(VALIDATE, ": write"));
    let checkouts = code(VALIDATE)
        .iter()
        .filter(|l| l.contains("actions/checkout@"))
        .count();
    let without = code(VALIDATE)
        .iter()
        .filter(|l| l.contains("persist-credentials: false"))
        .count();
    assert_eq!(checkouts, without);

    assert!(GUARD.contains("pull_request_target:"));
    assert!(GUARD.contains("branches: [catalogue]"));
    assert!(GUARD.contains("permissions: {}"));
    assert!(!has(GUARD, "secrets"));
    let writes: Vec<&str> = code(GUARD)
        .into_iter()
        .filter(|l| l.contains(": write"))
        .collect();
    assert_eq!(writes.len(), 1, "{writes:?}");
    assert_eq!(writes[0].trim(), "statuses: write");
    assert!(
        uses(job(GUARD, "report")).is_empty(),
        "the report job runs no action"
    );
    assert!(GUARD.contains("repository: ${{ vars.PATCHWORK_REPOSITORY }}"));
    assert!(GUARD.contains("ref: ${{ vars.PATCHWORK_COMMIT }}"));
    assert!(!GUARD.contains("github.event.pull_request.head.ref"));
}

// The Publish approval gate's own tests (real git histories, simulated
// GitHub answers). Python is required: a missing interpreter fails.
#[test]
fn the_publish_approval_gate_tests_pass() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let output = std::process::Command::new("python")
        .args(["-I", "-B", "-m", "unittest", "discover", "-s"])
        .arg(root.join("marketplace").join("tests"))
        .args(["-p", "test_*.py"])
        .output()
        .expect("python is required to test the Publish approval gate");
    assert!(
        output.status.success(),
        "approval gate tests failed:\n{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
