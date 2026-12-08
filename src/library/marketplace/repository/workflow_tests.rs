//! Security properties of the Marketplace workflows (the templates in
//! `marketplace/`, installed on `main` and the `catalogue` branch). These
//! cannot run on GitHub from a test, so their structure is checked here,
//! and the Publish approval gate's own tests (Python) are run.

/// A template's text with line endings normalized: checkouts may convert
/// them (CI checks out with CRLF outside the catalogue's `* -text`).
macro_rules! template {
    ($name:ident, $path:literal) => {
        fn $name() -> &'static str {
            static TEXT: std::sync::LazyLock<String> =
                std::sync::LazyLock::new(|| include_str!($path).replace("\r\n", "\n"));
            &TEXT
        }
    };
}

template!(
    publish,
    "../../../../marketplace/catalogue-repository/.github/workflows/publish.yml"
);
template!(
    validate,
    "../../../../marketplace/catalogue-repository/.github/workflows/validate.yml"
);
template!(
    guard,
    "../../../../marketplace/default-branch/.github/workflows/submission-paths.yml"
);
template!(
    push_script,
    "../../../../marketplace/catalogue-repository/.github/scripts/push.sh"
);
template!(
    publish_script,
    "../../../../marketplace/catalogue-repository/.github/scripts/publish.sh"
);
template!(
    catalogue_ruleset,
    "../../../../marketplace/github-settings/catalogue-ruleset.json"
);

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
        ("publish", publish()),
        ("validate", validate()),
        ("guard", guard()),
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
    let generate = job(publish(), "generate");
    let push = job(publish(), "push");
    // Exactly one secret, in the push job's last step.
    assert_eq!(
        code(publish())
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
    for line in code(publish()) {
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
    let checkouts = code(publish())
        .iter()
        .filter(|l| l.contains("actions/checkout@"))
        .count();
    let without = code(publish())
        .iter()
        .filter(|l| l.contains("persist-credentials: false"))
        .count();
    assert_eq!(checkouts, without, "every checkout drops its credentials");
    assert!(!publish().contains("ssh-key:"));
}

// push.sh trusts nothing from the generate job and keeps the key off disk
// configs: it verifies the bundle, disables hooks and pins ssh.
#[test]
fn push_sh_verifies_the_bundle_before_the_key_is_used() {
    let key_at = position(push_script(), "printf '%s\\n' \"$DEPLOY_KEY\"");
    for check in [
        "git bundle verify",
        "the bundle does not build on the pushed commit",
        "must hold 1 or 2 commits",
        "the bundle contains a merge",
        "--no-renames",
        "only artifacts/ and index.json are generated",
        "only regular files are added or updated",
        "the deploy key is not available",
        "export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1",
        "unset GIT_SSH GIT_SSH_COMMAND",
    ] {
        assert!(
            position(push_script(), check) < key_at,
            "{check} must come before the key"
        );
    }
    assert!(!code(push_script()).iter().any(|l| l.contains("git config")));
    assert!(push_script().contains("trap 'rm -rf \"$work\"' EXIT"));
    assert!(push_script().contains("StrictHostKeyChecking=yes"));
    assert!(push_script().contains("core.hooksPath=/dev/null push"));
    assert!(push_script().contains("${SSH_BIN:-/usr/bin/ssh}"));
    assert!(
        push_script().contains("$ssh_bin\\\" -F /dev/null -i"),
        "ssh ignores ~/.ssh/config"
    );
}

// S5: no Actions cache where trust matters (Publish; the guard decides the
// required status).
#[test]
fn publish_and_the_guard_use_no_actions_cache() {
    for (name, workflow) in [("publish", publish()), ("guard", guard())] {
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
    let generate = job(publish(), "generate");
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
    assert!(!has(publish(), ": write"), "no write permission");
    assert!(publish().contains("on:\n  push:\n    branches: [catalogue]\n"));
    assert!(!has(publish(), "pull_request"));
    // publish.sh refuses a shallow clone (the endless-loop guard) and takes
    // generated_at from content commits only.
    assert!(publish_script().contains("--is-shallow-repository"));
    assert!(publish_script().contains("':(exclude)index.json' ':(exclude)artifacts'"));
}

// GitHub passes no repository variables to pull requests from forks (seen
// live: Validate failed closed on every fork pull request). So Validate
// pins the validator in the file, and Publish refuses a pin that differs
// from the variables it builds with.
#[test]
fn validate_pins_the_validator_without_repository_variables() {
    for name in ["PATCHWORK_REPOSITORY", "PATCHWORK_COMMIT"] {
        assert!(!has(validate(), &format!("vars.{name}")), "{name}");
    }
    let pin: Vec<&str> = code(validate())
        .into_iter()
        .filter(|l| l.trim_start().starts_with("VALIDATOR_COMMIT:"))
        .collect();
    assert_eq!(pin.len(), 1, "{pin:?}");
    let hash = pin[0].trim().trim_start_matches("VALIDATOR_COMMIT:").trim();
    let hash = hash.trim_matches('"');
    assert!(
        hash.len() == 40 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
        "a full lowercase commit hash, quoted: {}",
        pin[0]
    );
    let checkout = step(
        job(validate(), "validate"),
        "Check out the validator (Patchwork at a reviewed commit)",
    );
    assert!(checkout.contains("repository: ${{ github.repository }}"));
    assert!(checkout.contains("ref: ${{ env.VALIDATOR_COMMIT }}"));

    let generate = job(publish(), "generate");
    let drift = step(generate, "Check that Validate builds the same validator");
    assert!(drift.contains("catalogue/.github/workflows/validate.yml"));
    assert!(drift.contains("\"$PATCHWORK_REPOSITORY\" != \"$GITHUB_REPOSITORY\""));
    assert!(drift.contains("\"$pinned\" != \"$PATCHWORK_COMMIT\""));
    assert!(
        position(
            generate,
            "- name: Check that Validate builds the same validator"
        ) < position(generate, "- name: Build the validator")
    );
}

// Fork pull requests get no secrets and cannot change privileged workflows.
#[test]
fn pull_request_workflows_get_no_secrets_or_write_access() {
    assert!(validate().contains("on:\n  pull_request:\n    branches: [catalogue]\n"));
    assert!(!has(validate(), "pull_request_target"));
    assert!(!has(validate(), "secrets"));
    assert!(!has(validate(), ": write"));
    let checkouts = code(validate())
        .iter()
        .filter(|l| l.contains("actions/checkout@"))
        .count();
    let without = code(validate())
        .iter()
        .filter(|l| l.contains("persist-credentials: false"))
        .count();
    assert_eq!(checkouts, without);

    assert!(guard().contains("pull_request_target:"));
    assert!(guard().contains("branches: [catalogue]"));
    assert!(guard().contains("permissions: {}"));
    assert!(!has(guard(), "secrets"));
    let writes: Vec<&str> = code(guard())
        .into_iter()
        .filter(|l| l.contains(": write"))
        .collect();
    assert_eq!(writes.len(), 1, "{writes:?}");
    assert_eq!(writes[0].trim(), "statuses: write");
    assert!(
        uses(job(guard(), "report")).is_empty(),
        "the report job runs no action"
    );
    assert!(guard().contains("repository: ${{ vars.PATCHWORK_REPOSITORY }}"));
    assert!(guard().contains("ref: ${{ vars.PATCHWORK_COMMIT }}"));
    assert!(!guard().contains("github.event.pull_request.head.ref"));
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

/// GitHub's app id of GitHub Actions (`GET /apps/github-actions`): the
/// source the guard's status and the Validate check are posted by.
const GITHUB_ACTIONS_APP_ID: u64 = 15368;

// S10: the `catalogue` ruleset requires exactly the checks the workflows
// produce, only from GitHub Actions, and keeps the review and merge rules
// the approval gate relies on.
#[test]
fn the_catalogue_ruleset_matches_the_workflows() {
    let ruleset: serde_json::Value = serde_json::from_str(catalogue_ruleset()).unwrap();
    assert_eq!(ruleset["target"], "branch");
    assert_eq!(ruleset["enforcement"], "active");
    assert_eq!(
        ruleset["conditions"]["ref_name"]["include"],
        serde_json::json!(["refs/heads/catalogue"])
    );
    // Only the deploy key (Publish's push job) bypasses it.
    assert_eq!(
        ruleset["bypass_actors"],
        serde_json::json!([{ "actor_id": null, "actor_type": "DeployKey", "bypass_mode": "always" }])
    );
    let rules = ruleset["rules"].as_array().unwrap();
    let rule = |kind: &str| {
        rules
            .iter()
            .find(|r| r["type"] == kind)
            .unwrap_or_else(|| panic!("rule {kind} missing"))
    };
    rule("deletion");
    rule("non_fast_forward");
    let review = &rule("pull_request")["parameters"];
    assert!(review["required_approving_review_count"].as_u64().unwrap() >= 1);
    assert_eq!(review["require_code_owner_review"], true);
    assert_eq!(
        review["require_last_push_approval"], true,
        "S9: new approval after changes"
    );
    assert_eq!(review["dismiss_stale_reviews_on_push"], true);
    assert_eq!(
        review["allowed_merge_methods"],
        serde_json::json!(["merge", "squash"]),
        "the approval gate matches merge commits; no rebase merges"
    );

    let checks = &rule("required_status_checks")["parameters"];
    assert_eq!(checks["strict_required_status_checks_policy"], true);
    let required: Vec<(String, u64)> = checks["required_status_checks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            (
                c["context"].as_str().unwrap().to_string(),
                c["integration_id"]
                    .as_u64()
                    .expect("every check restricted to a source"),
            )
        })
        .collect();
    // The names are exactly what the workflows post.
    assert!(guard().contains("-f context=\"Submission paths\""));
    assert!(validate().contains("    name: Validate submission\n"));
    assert_eq!(
        required,
        [
            ("Submission paths".to_string(), GITHUB_ACTIONS_APP_ID),
            ("Validate submission".to_string(), GITHUB_ACTIONS_APP_ID),
        ],
        "S10: both checks, from GitHub Actions only"
    );
    // The guard posts its status with the workflow's own token, so GitHub
    // attributes it to the GitHub Actions app.
    let report = job(guard(), "report");
    assert!(report.contains("GH_TOKEN: ${{ github.token }}"));
    assert!(report.contains("statuses/${HEAD_SHA}"));
}
