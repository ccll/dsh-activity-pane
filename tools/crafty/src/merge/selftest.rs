//! Python `auto_merge.py --self-test` port: 66 checks.
//!
//! The Python tool's `self_test()` is the semantic oracle for the eligibility matrix, the review
//! and pagination helpers, the snapshot assembly and the merge/enqueue outcome handling. It patches
//! the module-level `api` function to prove that pagination, comment ids and review binding are
//! wired into the fetch path (not just into the pure helpers); this port injects the same fake
//! through `host::snapshot_impl`'s `read` hook and `host::get_pages`'s `fetch` hook.
//!
//! `--self-test` prints the Python PASS line byte for byte (`auto_merge self-test: PASS (66
//! checks)`) so the differential harness can compare it exactly; the same cases also run as a Rust
//! unit test, so `cargo test` covers them without Python.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{json, Value};

use std::rc::Rc;

use super::config::{policy, Policy};
use super::host::{get_pages, snapshot_impl, HostKind, GITEA_PER_PAGE, PER_PAGE};
use super::rules::{
    classify, enqueue, merge, review_sets, Comment, EnqueueCall, MergeCall, MergeOutcome, Snapshot,
    GITEA_CHANGES_STATES, GITHUB_APPROVED, GITHUB_CHANGES_STATES,
};
use super::{MergeError, Outcome};
use crate::workflow::rules::find_gate;

const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
const OLD: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

struct SelfTest {
    cases: usize,
    failures: Vec<String>,
}

impl SelfTest {
    fn new() -> Self {
        SelfTest {
            cases: 0,
            failures: Vec::new(),
        }
    }

    fn record(&mut self, name: &str, condition: bool, detail: &str) {
        self.cases += 1;
        if !condition {
            if detail.is_empty() {
                self.failures.push(name.to_string());
            } else {
                self.failures.push(format!("{name}: {detail}"));
            }
        }
    }

    fn expect(
        &mut self,
        name: &str,
        snapshot: &Snapshot,
        eligible: bool,
        needle: Option<&str>,
        pol: &Policy,
        precheck: bool,
    ) -> &'static str {
        let (ok, reasons, risk, _) = classify(snapshot, pol, precheck);
        self.cases += 1;
        if ok != eligible {
            self.failures.push(format!(
                "{name}: expected eligible={eligible}, got {ok} ({})",
                reasons.join("; ")
            ));
        }
        if let Some(needle) = needle {
            if !reasons.iter().any(|reason| reason.contains(needle)) {
                self.failures.push(format!(
                    "{name}: expected a reason containing {needle:?}, got {reasons:?}"
                ));
            }
        }
        risk
    }

    // Mirrors the Python helper's argument list (reviews, head, expected sets, state sets).
    #[allow(clippy::too_many_arguments)]
    fn expect_reviews(
        &mut self,
        name: &str,
        reviews: &[Value],
        head: &str,
        approved: &[&str],
        changes: &[&str],
        approved_state: &str,
        change_states: &[&str],
    ) {
        let got = review_sets(reviews, head, approved_state, change_states);
        let expected = (
            approved.iter().map(|login| login.to_string()).collect(),
            changes.iter().map(|login| login.to_string()).collect(),
        );
        self.record(
            name,
            got == expected,
            &format!("expected {expected:?}, got {got:?}"),
        );
    }
}

// --------------------------------------------------------------------------- fixtures

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_string()).collect()
}

fn base_policy() -> Policy {
    policy(&json!({
        "risk": {
            "high_paths": ["auth/", "billing/", "migrations/", "src/api/"],
            "gate_paths": [".github/", "tests/", "docs/spec/"],
            "auto_merge": {
                "label": "auto-merge",
                "human_approval_label": "owner-approved",
                "require_checks": ["ci"],
                "require_review": true,
                "review_check": "review",
                "allow_risk": ["low"],
                "require_spec": false
            }
        }
    }))
}

fn success_merge_call() -> MergeCall {
    Box::new(|_method: &str| Ok((json!({"merged": true}), 200)))
}

fn base_snapshot() -> Snapshot {
    Snapshot {
        host: "github",
        head: HEAD.to_string(),
        state: json!("open"),
        merged: false,
        draft: false,
        mergeable: json!(true),
        body: "Fixes #1\n\nSpec: R-0001\n\nEvidence: x\n".to_string(),
        author: "impl-bot".to_string(),
        labels: strings(&["auto-merge"]),
        files: strings(&["src/app.ts"]),
        checks: BTreeMap::from([("ci".to_string(), "success".to_string())]),
        approvals: BTreeSet::from(["review-bot".to_string()]),
        changes_requested: BTreeSet::new(),
        comments: Vec::new(),
        issue_labels: strings(&["stage:ready"]),
        merge_call: Some(success_merge_call()),
        enqueue_call: None,
    }
}

fn comment(id: i64, created_at: &str, body: &str) -> Comment {
    Comment {
        id,
        author: "review-bot".to_string(),
        created_at: created_at.to_string(),
        body: body.to_string(),
    }
}

fn marker(id: i64, created_at: &str, body: &str) -> Comment {
    Comment {
        id,
        author: "checker-bot".to_string(),
        created_at: created_at.to_string(),
        body: body.to_string(),
    }
}

fn attr<'a>(attrs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    attrs
        .iter()
        .rev()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

/// Python's fake snapshot assembly: the `read` hook the Python self-test installs for `api`.
fn workflow_snapshot() -> Snapshot {
    let comments = vec![
        comment(
            1,
            "2026-01-01T00:00:01Z",
            &format!(
                "<!-- agent:reviewer phase=code run=x -->\n\
                 <!-- crafty:gate code-review verdict=approve head={HEAD} -->"
            ),
        ),
        comment(
            2,
            "2026-01-01T00:00:02Z",
            &format!(
                "<!-- agent:verifier run=x -->\n\
                 <!-- crafty:gate verification verdict=pass head={HEAD} -->"
            ),
        ),
        comment(
            3,
            "2026-01-01T00:00:03Z",
            &format!(
                "<!-- agent:checker phase=advance run=x -->\n\
                 <!-- crafty:gate integration verdict=pass head={HEAD} -->"
            ),
        ),
    ];
    let mut snapshot = base_snapshot();
    snapshot.labels = strings(&["auto-merge", "stage:merge-pending"]);
    snapshot.comments = comments;
    snapshot
}

fn workflow_policy() -> Policy {
    policy(&json!({
        "risk": {
            "high_paths": ["auth/", "billing/", "migrations/", "src/api/"],
            "gate_paths": [".github/", "tests/", "docs/spec/"],
            "auto_merge": {
                "label": "auto-merge",
                "human_approval_label": "owner-approved",
                "require_checks": ["ci"],
                "require_review": true,
                "review_check": "review",
                "allow_risk": ["low"],
                "require_spec": false
            }
        },
        "workflow": {"enabled": true, "owners": ["owner-login"]}
    }))
}

fn page_of(url: &str) -> usize {
    let position = url
        .find("?page=")
        .map(|position| position + "?page=".len())
        .or_else(|| url.find("&page=").map(|position| position + "&page=".len()));
    let Some(position) = position else {
        return 0;
    };
    url[position..]
        .split('&')
        .next()
        .and_then(|page| page.parse::<usize>().ok())
        .unwrap_or(0)
}

fn filenames(names: &[String]) -> Value {
    Value::Array(names.iter().map(|name| json!({"filename": name})).collect())
}

fn numbered_files(prefix: &str, count: usize) -> Vec<String> {
    (0..count).map(|index| format!("{prefix}{index}")).collect()
}

// --------------------------------------------------------------------------- the 66 checks

/// Python `self_test()`: returns the failure list and the check count.
pub(crate) fn self_test() -> (Vec<String>, usize) {
    let mut test = SelfTest::new();
    let base_pol = base_policy();

    // ----- eligibility matrix (the Python `expect(...)` cases) -----
    test.expect("clean", &base_snapshot(), true, None, &base_pol, false);

    let mut draft = base_snapshot();
    draft.draft = true;
    test.expect("draft", &draft, false, Some("draft"), &base_pol, false);

    let mut no_label = base_snapshot();
    no_label.labels = Vec::new();
    test.expect(
        "no-label",
        &no_label,
        false,
        Some("missing label"),
        &base_pol,
        false,
    );
    test.expect("no-label-precheck", &no_label, true, None, &base_pol, true);

    let mut red_ci = base_snapshot();
    red_ci
        .checks
        .insert("ci".to_string(), "failure".to_string());
    test.expect(
        "red-ci",
        &red_ci,
        false,
        Some("is failure"),
        &base_pol,
        false,
    );

    let mut pending_ci = base_snapshot();
    pending_ci
        .checks
        .insert("ci".to_string(), "in_progress".to_string());
    test.expect(
        "pending-ci",
        &pending_ci,
        false,
        Some("is in_progress"),
        &base_pol,
        false,
    );

    let mut changes = base_snapshot();
    changes.changes_requested = BTreeSet::from(["human".to_string()]);
    test.expect(
        "changes",
        &changes,
        false,
        Some("changes requested"),
        &base_pol,
        false,
    );

    let mut self_approval = base_snapshot();
    self_approval.approvals = BTreeSet::from(["impl-bot".to_string()]);
    test.expect(
        "self-approval",
        &self_approval,
        false,
        Some("no approval from someone other than the author"),
        &base_pol,
        false,
    );

    let mut review_check = base_snapshot();
    review_check.approvals = BTreeSet::new();
    review_check
        .checks
        .insert("review".to_string(), "success".to_string());
    test.expect("review-check", &review_check, true, None, &base_pol, false);

    let mut high_path = base_snapshot();
    high_path.files = strings(&["src/api/handlers.ts"]);
    test.expect(
        "high-path",
        &high_path,
        false,
        Some("high-risk path"),
        &base_pol,
        false,
    );
    let mut high_path_approved = base_snapshot();
    high_path_approved.files = strings(&["src/api/handlers.ts"]);
    high_path_approved.labels = strings(&["auto-merge", "owner-approved"]);
    test.expect(
        "high-path-approved",
        &high_path_approved,
        true,
        None,
        &base_pol,
        false,
    );

    let mut gate_path = base_snapshot();
    gate_path.files = strings(&["tests/thing.test.ts"]);
    test.expect(
        "gate-path",
        &gate_path,
        false,
        Some("gate paths"),
        &base_pol,
        false,
    );

    let mut gate_declared = base_snapshot();
    gate_declared.files = strings(&[".github/workflows/ci.yml"]);
    gate_declared.body = "Fixes #1\n\nGate change: yes\n".to_string();
    test.expect(
        "gate-declared-no-approval",
        &gate_declared,
        false,
        Some("owner"),
        &base_pol,
        false,
    );
    let mut gate_declared_approved = base_snapshot();
    gate_declared_approved.files = strings(&[".github/workflows/ci.yml"]);
    gate_declared_approved.body = "Fixes #1\n\nGate change: yes\n".to_string();
    gate_declared_approved.labels = strings(&["auto-merge", "owner-approved"]);
    test.expect(
        "gate-declared-approved",
        &gate_declared_approved,
        true,
        None,
        &base_pol,
        false,
    );

    let mut conflict = base_snapshot();
    conflict.mergeable = json!(false);
    test.expect(
        "conflict",
        &conflict,
        false,
        Some("conflict"),
        &base_pol,
        false,
    );

    let mut default_declared = base_snapshot();
    default_declared.body = "Fixes #1\n\nChanges a default: yes - new tool default\n".to_string();
    test.expect(
        "default-declared-no-approval",
        &default_declared,
        false,
        Some("Changes a default"),
        &base_pol,
        false,
    );
    let mut default_declared_approved = base_snapshot();
    default_declared_approved.body =
        "Fixes #1\n\nChanges a default: yes - new tool default\n".to_string();
    default_declared_approved.labels = strings(&["auto-merge", "owner-approved"]);
    test.expect(
        "default-declared-approved",
        &default_declared_approved,
        true,
        None,
        &base_pol,
        false,
    );

    // A high_paths entry written as `src/api/**` must still match, like the checker's normaliser.
    let glob_policy = policy(&json!({
        "risk": {
            "high_paths": ["src/api/**"],
            "gate_paths": [".github/", "tests/", "docs/spec/"],
            "auto_merge": {"require_checks": ["ci"], "require_review": true, "review_check": "review"}
        }
    }));
    let mut high_glob = base_snapshot();
    high_glob.files = strings(&["src/api/handlers.ts"]);
    test.expect(
        "high-path-glob",
        &high_glob,
        false,
        Some("high-risk path"),
        &glob_policy,
        false,
    );

    // A declared `crafty:risk level=high` enters the computed risk tier even on the 1.x path.
    let declared_comments = || {
        vec![comment(
            1,
            "2026-01-01T00:00:01Z",
            "<!-- crafty:risk level=high -->",
        )]
    };
    let mut declared_high = base_snapshot();
    declared_high.comments = declared_comments();
    let risk = test.expect(
        "declared-high",
        &declared_high,
        false,
        Some("declared high"),
        &base_pol,
        false,
    );
    test.record(
        "declared-high-risk-tier",
        risk == "high",
        &format!("expected risk high, got {risk}"),
    );
    let mut declared_high_approved = base_snapshot();
    declared_high_approved.comments = declared_comments();
    declared_high_approved.labels = strings(&["auto-merge", "owner-approved"]);
    test.expect(
        "declared-high-approved",
        &declared_high_approved,
        true,
        None,
        &base_pol,
        false,
    );
    let mut old_head_risk = base_snapshot();
    old_head_risk.comments = vec![comment(
        2,
        "2026-01-01T00:00:02Z",
        &format!("<!-- crafty:risk level=high head={OLD} -->"),
    )];
    test.expect(
        "declared-high-old-head-ignored",
        &old_head_risk,
        true,
        None,
        &base_pol,
        false,
    );

    // Holds block on the 1.x path too, where no stage labels exist.
    let mut hold = base_snapshot();
    hold.labels = strings(&["auto-merge", "hold:info"]);
    test.expect("hold-on-1x", &hold, false, Some("hold"), &base_pol, false);
    let mut blocked_issue = base_snapshot();
    blocked_issue.issue_labels = strings(&["blocked"]);
    test.expect(
        "blocked-issue-on-1x",
        &blocked_issue,
        false,
        Some("blocked"),
        &base_pol,
        false,
    );

    // ----- native reviews: latest per reviewer, bound to the current head -----
    test.expect_reviews(
        "stale-approval-ignored",
        &[json!({"id": 1, "user": {"login": "rev"}, "state": "APPROVED", "commit_id": OLD, "submitted_at": "t1"})],
        HEAD,
        &[],
        &[],
        GITHUB_APPROVED,
        &GITHUB_CHANGES_STATES,
    );
    test.expect_reviews(
        "head-approval",
        &[json!({"id": 2, "user": {"login": "rev"}, "state": "APPROVED", "commit_id": HEAD, "submitted_at": "t1"})],
        HEAD,
        &["rev"],
        &[],
        GITHUB_APPROVED,
        &GITHUB_CHANGES_STATES,
    );
    test.expect_reviews(
        "latest-per-reviewer",
        &[
            json!({"id": 3, "user": {"login": "rev"}, "state": "CHANGES_REQUESTED", "commit_id": HEAD, "submitted_at": "t1"}),
            json!({"id": 4, "user": {"login": "rev"}, "state": "APPROVED", "commit_id": HEAD, "submitted_at": "t2"}),
        ],
        HEAD,
        &["rev"],
        &[],
        GITHUB_APPROVED,
        &GITHUB_CHANGES_STATES,
    );
    test.expect_reviews(
        "approve-then-changes",
        &[
            json!({"id": 5, "user": {"login": "rev"}, "state": "APPROVED", "commit_id": HEAD, "submitted_at": "t1"}),
            json!({"id": 6, "user": {"login": "rev"}, "state": "CHANGES_REQUESTED", "commit_id": HEAD, "submitted_at": "t2"}),
        ],
        HEAD,
        &[],
        &["rev"],
        GITHUB_APPROVED,
        &GITHUB_CHANGES_STATES,
    );
    test.expect_reviews(
        "dismissed-clears-approval",
        &[
            json!({"id": 7, "user": {"login": "rev"}, "state": "APPROVED", "commit_id": HEAD, "submitted_at": "t1"}),
            json!({"id": 8, "user": {"login": "rev"}, "state": "DISMISSED", "commit_id": HEAD, "submitted_at": "t2"}),
        ],
        HEAD,
        &[],
        &[],
        GITHUB_APPROVED,
        &GITHUB_CHANGES_STATES,
    );
    test.expect_reviews(
        "gitea-dismissed-flag-is-not-approval",
        &[json!({"id": 31, "user": {"login": "rev"}, "state": "APPROVED", "dismissed": true, "commit_id": HEAD, "submitted_at": "t1"})],
        HEAD,
        &[],
        &[],
        GITHUB_APPROVED,
        &GITHUB_CHANGES_STATES,
    );
    test.expect_reviews(
        "gitea-stale-flag-is-not-approval",
        &[json!({"id": 32, "user": {"login": "rev"}, "state": "APPROVED", "stale": true, "commit_id": HEAD, "submitted_at": "t1"})],
        HEAD,
        &[],
        &[],
        GITHUB_APPROVED,
        &GITHUB_CHANGES_STATES,
    );
    test.expect_reviews(
        "gitea-dismissed-after-approve",
        &[
            json!({"id": 33, "user": {"login": "rev"}, "state": "APPROVED", "commit_id": HEAD, "submitted_at": "t1"}),
            json!({"id": 34, "user": {"login": "rev"}, "state": "APPROVED", "dismissed": true, "commit_id": HEAD, "submitted_at": "t2"}),
        ],
        HEAD,
        &[],
        &[],
        GITHUB_APPROVED,
        &GITHUB_CHANGES_STATES,
    );
    test.expect_reviews(
        "gitea-request-changes-then-approve",
        &[
            json!({"id": 9, "user": {"login": "rev"}, "state": "REQUEST_CHANGES", "commit_id": HEAD, "submitted_at": "t1"}),
            json!({"id": 10, "user": {"login": "rev"}, "state": "APPROVED", "commit_id": HEAD, "submitted_at": "t2"}),
        ],
        HEAD,
        &["rev"],
        &[],
        GITHUB_APPROVED,
        &GITEA_CHANGES_STATES,
    );

    // ----- pagination: >100 items read in full, Gitea's own `limit` param, caps and repeats -----
    {
        let mut fetched: Vec<String> = Vec::new();
        let pages: BTreeMap<usize, Vec<String>> = BTreeMap::from([
            (1, numbered_files("f", PER_PAGE)),
            (2, vec!["tail".to_string()]),
        ]);
        let mut fetch = |url: &str| -> Result<Value, MergeError> {
            fetched.push(url.to_string());
            let page = page_of(url);
            Ok(match pages.get(&page) {
                Some(names) => filenames(names),
                None => Value::Array(Vec::new()),
            })
        };
        let paged = get_pages(
            &mut fetch,
            "https://api.example.com",
            "/pulls/1/files",
            None,
            "per_page",
            PER_PAGE,
        )
        .expect("pages");
        test.record(
            "pagination",
            paged.len() == PER_PAGE + 1 && fetched.len() == 3,
            &format!(
                "expected {} files over 3 calls (two data pages plus the empty probe), got {} over {}",
                PER_PAGE + 1,
                paged.len(),
                fetched.len()
            ),
        );
    }
    {
        let mut fetch =
            |_url: &str| -> Result<Value, MergeError> { Ok(json!([{"filename": "only"}])) };
        let short = get_pages(
            &mut fetch,
            "https://api.example.com",
            "/pulls/1/files",
            None,
            "per_page",
            PER_PAGE,
        )
        .expect("short page");
        test.record(
            "pagination-short-page",
            short.len() == 1,
            &format!("expected 1 file, got {}", short.len()),
        );
    }
    {
        // An instance may cap a page below the requested size: the loop must keep going to the
        // empty page instead of treating the short page as the end.
        let mut capped_pages: Vec<Vec<String>> = (0..3)
            .map(|page| {
                (0..30)
                    .map(|index| format!("src/f{}", page * 30 + index))
                    .collect()
            })
            .collect();
        capped_pages.push(vec!["src/tail".to_string()]);
        let mut calls: Vec<String> = Vec::new();
        let mut fetch = |url: &str| -> Result<Value, MergeError> {
            calls.push(url.to_string());
            let page = page_of(url);
            Ok(match capped_pages.get(page - 1) {
                Some(names) => filenames(names),
                None => Value::Array(Vec::new()),
            })
        };
        let capped = get_pages(
            &mut fetch,
            "https://gitea.example.com",
            "/pulls/1/files",
            None,
            "limit",
            GITEA_PER_PAGE,
        )
        .expect("capped pages");
        test.record(
            "pagination-capped-page",
            capped.len() == 91 && calls.len() == 5,
            &format!(
                "expected 91 files over 5 calls, got {} over {}",
                capped.len(),
                calls.len()
            ),
        );
    }
    {
        // A host that ignores pagination repeats page one: dedupe must end the loop.
        let mut calls = 0usize;
        let mut fetch = |_url: &str| -> Result<Value, MergeError> {
            calls += 1;
            Ok(json!([{"filename": "same"}]))
        };
        let repeated = get_pages(
            &mut fetch,
            "https://gitea.example.com",
            "/pulls/1/files",
            None,
            "limit",
            GITEA_PER_PAGE,
        )
        .expect("repeated page");
        test.record(
            "pagination-repeated-page",
            repeated.len() == 1 && calls == 2,
            &format!(
                "expected 1 item over 2 calls, got {} over {calls}",
                repeated.len()
            ),
        );
    }
    {
        let mut gitea_urls: Vec<String> = Vec::new();
        let mut fetch = |url: &str| -> Result<Value, MergeError> {
            gitea_urls.push(url.to_string());
            Ok(Value::Array(Vec::new()))
        };
        let _ = get_pages(
            &mut fetch,
            "https://gitea.example.com",
            "/pulls/1/files",
            None,
            "limit",
            GITEA_PER_PAGE,
        )
        .expect("gitea param");
        test.record(
            "pagination-gitea-param",
            gitea_urls
                .first()
                .is_some_and(|url| url.contains("limit=") && !url.contains("per_page=")),
            gitea_urls.first().map(String::as_str).unwrap_or("no call"),
        );
    }

    // ----- gate markers order by created_at then comment id, the checker's comparator -----
    let same_timestamp = vec![
        marker(
            11,
            "2026-01-01T00:00:01Z",
            &format!("<!-- crafty:gate integration verdict=fail head={HEAD} -->"),
        ),
        marker(
            12,
            "2026-01-01T00:00:01Z",
            &format!("<!-- crafty:gate integration verdict=pass head={HEAD} -->"),
        ),
    ];
    let found = find_gate(&same_timestamp, "integration");
    test.record(
        "marker-order-by-id",
        found
            .as_ref()
            .is_some_and(|(_, attrs)| attr(attrs, "verdict") == Some("pass")),
        &format!(
            "got {:?}",
            found.as_ref().and_then(|(_, attrs)| attr(attrs, "verdict"))
        ),
    );
    let reverse = vec![
        marker(
            13,
            "2026-01-01T00:00:01Z",
            &format!("<!-- crafty:gate integration verdict=pass head={HEAD} -->"),
        ),
        marker(
            14,
            "2026-01-01T00:00:01Z",
            &format!("<!-- crafty:gate integration verdict=fail head={HEAD} -->"),
        ),
    ];
    let found = find_gate(&reverse, "integration");
    test.record(
        "marker-order-by-id-reverse",
        found
            .as_ref()
            .is_some_and(|(_, attrs)| attr(attrs, "verdict") == Some("fail")),
        &format!(
            "got {:?}",
            found.as_ref().and_then(|(_, attrs)| attr(attrs, "verdict"))
        ),
    );
    let out_of_order = vec![
        marker(
            21,
            "2026-01-01T00:00:01Z",
            &format!("<!-- crafty:gate integration verdict=pass head={HEAD} -->"),
        ),
        marker(
            20,
            "2026-01-01T00:00:01Z",
            &format!("<!-- crafty:gate integration verdict=fail head={HEAD} -->"),
        ),
    ];
    let found = find_gate(&out_of_order, "integration");
    test.record(
        "marker-order-out-of-order-ids",
        found
            .as_ref()
            .is_some_and(|(_, attrs)| attr(attrs, "verdict") == Some("pass")),
        &format!(
            "got {:?}",
            found.as_ref().and_then(|(_, attrs)| attr(attrs, "verdict"))
        ),
    );

    // ----- 2.0 workflow: the marker/stage/linked-issue rules -----
    let workflow_pol = workflow_policy();
    test.expect(
        "workflow-clean",
        &workflow_snapshot(),
        true,
        None,
        &workflow_pol,
        false,
    );
    let mut forged = workflow_snapshot();
    forged.comments[1].body = forged.comments[1]
        .body
        .replace("agent:verifier", "agent:reviewer");
    test.expect(
        "workflow-forged-role-marker",
        &forged,
        false,
        Some("verification marker"),
        &workflow_pol,
        false,
    );
    let mut wrong_stage = workflow_snapshot();
    wrong_stage.labels = strings(&["auto-merge", "stage:verifying"]);
    test.expect(
        "workflow-stage",
        &wrong_stage,
        false,
        Some("stage:merge-pending"),
        &workflow_pol,
        false,
    );
    let mut workflow_hold = workflow_snapshot();
    workflow_hold.issue_labels = strings(&["hold:info", "needs-owner"]);
    test.expect(
        "workflow-hold",
        &workflow_hold,
        false,
        Some("hold"),
        &workflow_pol,
        false,
    );
    let mut no_integration = workflow_snapshot();
    no_integration.comments = Vec::new();
    test.expect(
        "workflow-no-integration",
        &no_integration,
        false,
        Some("integration"),
        &workflow_pol,
        false,
    );
    let mut late_fail = workflow_snapshot();
    late_fail.comments.push(marker(
        15,
        "2026-01-01T00:00:03Z",
        &format!(
            "<!-- agent:checker phase=advance run=y -->\n\
             <!-- crafty:gate integration verdict=fail head={HEAD} -->"
        ),
    ));
    test.expect(
        "workflow-latest-fail-by-id",
        &late_fail,
        false,
        Some("integration"),
        &workflow_pol,
        false,
    );

    // ----- snapshot assembly: prove pagination, comment ids and review binding are wired in -----
    {
        let old = OLD.to_string();
        let head = HEAD.to_string();
        let mut read = move |url: &str| -> Result<Value, MergeError> {
            if url.ends_with("/pulls/7") {
                return Ok(json!({
                    "head": {"sha": head},
                    "state": "open", "merged": false, "draft": false, "mergeable": true,
                    "body": "Fixes #1\n", "user": {"login": "impl-bot"},
                    "labels": [], "html_url": "x"
                }));
            }
            if url.contains("/pulls/7/files") {
                let page = page_of(url);
                let names = if page == 1 {
                    numbered_files("src/f", PER_PAGE)
                        .into_iter()
                        .map(|name| format!("{name}.py"))
                        .collect::<Vec<_>>()
                } else {
                    vec!["src/api/last.py".to_string()]
                };
                return Ok(filenames(&names));
            }
            if url.contains("/check-runs") {
                return Ok(
                    json!({"check_runs": [{"name": "ci", "status": "completed", "conclusion": "success"}]}),
                );
            }
            if url.contains("/issues/7/comments") {
                let page = page_of(url);
                if page == 1 {
                    return Ok(json!(numbered_comments(1000, PER_PAGE, "note")));
                }
                return Ok(json!([{
                    "id": 42, "user": {"login": "review-bot"},
                    "created_at": "2026-01-01T00:00:01Z",
                    "body": format!("<!-- crafty:gate integration verdict=pass head={HEAD} -->")
                }]));
            }
            if url.contains("/issues/1") {
                return Ok(json!({"labels": [{"name": "hold:info"}], "state": "open"}));
            }
            if url.contains("/reviews") {
                let page = page_of(url);
                if page < 2 {
                    let noise: Vec<Value> = (0..PER_PAGE)
                        .map(|index| {
                            json!({
                                "id": index, "user": {"login": format!("noise{index}")},
                                "state": "COMMENTED", "commit_id": OLD, "submitted_at": "t0"
                            })
                        })
                        .collect();
                    return Ok(Value::Array(noise));
                }
                return Ok(json!([
                    {"id": 101, "user": {"login": "rev"}, "state": "APPROVED", "commit_id": old, "submitted_at": "t1"},
                    {"id": 102, "user": {"login": "rev"}, "state": "APPROVED", "commit_id": HEAD, "submitted_at": "t2"}
                ]));
            }
            unreachable!("github snapshot made an unexpected call: {url}");
        };
        let snapshot = snapshot_impl(
            HostKind::Github,
            7,
            "https://api.github.com/repos/owner/repo",
            "repos/owner/repo",
            &mut read,
        )
        .expect("github snapshot");
        test.record(
            "github-snapshot-pagination",
            snapshot.files.len() == PER_PAGE + 1,
            &format!(
                "expected {} files, got {}",
                PER_PAGE + 1,
                snapshot.files.len()
            ),
        );
        test.record(
            "github-snapshot-check-runs",
            snapshot.checks == BTreeMap::from([("ci".to_string(), "success".to_string())]),
            &format!("got {:?}", snapshot.checks),
        );
        test.record(
            "github-snapshot-review-binding",
            snapshot.approvals == BTreeSet::from(["rev".to_string()])
                && snapshot.changes_requested.is_empty(),
            &format!(
                "got {:?} / {:?}",
                snapshot.approvals, snapshot.changes_requested
            ),
        );
        test.record(
            "github-snapshot-comment-pagination",
            snapshot.comments.len() == PER_PAGE + 1,
            &format!(
                "expected {} comments, got {}",
                PER_PAGE + 1,
                snapshot.comments.len()
            ),
        );
        test.record(
            "github-snapshot-comment-id",
            snapshot
                .comments
                .last()
                .is_some_and(|comment| comment.id == 42),
            &format!("got {:?}", snapshot.comments.last()),
        );
        test.record(
            "github-snapshot-linked-issue",
            snapshot.issue_labels == strings(&["hold:info"]),
            &format!("got {:?}", snapshot.issue_labels),
        );
    }
    {
        let mut calls: Vec<String> = Vec::new();
        let old = OLD.to_string();
        let head = HEAD.to_string();
        let mut read = |url: &str| -> Result<Value, MergeError> {
            calls.push(url.to_string());
            if url.ends_with("/pulls/7") {
                return Ok(json!({
                    "head": {"sha": head},
                    "state": "open", "merged": false, "draft": false, "mergeable": true,
                    "body": "Fixes #1\n", "user": {"login": "impl-bot"},
                    "labels": [], "html_url": "x"
                }));
            }
            if url.contains("/pulls/7/files") {
                let page = page_of(url);
                if page == 1 {
                    return Ok(filenames(&numbered_files("src/f", GITEA_PER_PAGE)));
                }
                if page == 2 {
                    return Ok(filenames(&numbered_files("src/g", 10)));
                }
                return Ok(Value::Array(Vec::new()));
            }
            if url.contains("/status") {
                return Ok(
                    json!({"state": "success", "statuses": [{"context": "ci / ci (pull_request)", "status": "success"}]}),
                );
            }
            if url.contains("/issues/7/comments") {
                let page = page_of(url);
                if page == 1 {
                    return Ok(json!(numbered_comments(2000, GITEA_PER_PAGE, "note")));
                }
                if page == 2 {
                    return Ok(json!([{
                        "id": 42, "user": {"login": "review-bot"},
                        "created_at": "2026-01-01T00:00:01Z", "body": "note"
                    }]));
                }
                return Ok(Value::Array(Vec::new()));
            }
            if url.contains("/issues/1") {
                return Ok(json!({"labels": [], "state": "open"}));
            }
            if url.contains("/reviews") {
                let page = page_of(url);
                if page == 1 {
                    let noise: Vec<Value> = (0..GITEA_PER_PAGE)
                        .map(|index| {
                            json!({
                                "id": index, "user": {"login": format!("noise{index}")},
                                "state": "COMMENT", "commit_id": OLD, "submitted_at": "t0"
                            })
                        })
                        .collect();
                    return Ok(Value::Array(noise));
                }
                return Ok(json!([
                    {"id": 101, "user": {"login": "rev"}, "state": "REQUEST_CHANGES", "commit_id": old, "submitted_at": "t1"},
                    {"id": 102, "user": {"login": "rev"}, "state": "APPROVED", "commit_id": HEAD, "submitted_at": "t2"}
                ]));
            }
            unreachable!("gitea snapshot made an unexpected call: {url}");
        };
        let snapshot = snapshot_impl(
            HostKind::Gitea,
            7,
            "https://gitea.example.com/api/v1/repos/owner/repo",
            "/repos/owner/repo",
            &mut read,
        )
        .expect("gitea snapshot");
        test.record(
            "gitea-snapshot-limit-pagination",
            calls
                .iter()
                .any(|url| url.contains("/files") && url.contains("limit=")),
            &format!(
                "calls: {:?}",
                calls
                    .iter()
                    .filter(|url| url.contains("/files"))
                    .collect::<Vec<_>>()
            ),
        );
        test.record(
            "gitea-snapshot-files-pagination",
            snapshot.files.len() == GITEA_PER_PAGE + 10
                && calls
                    .iter()
                    .any(|url| url.contains("/files") && url.contains("page=2")),
            &format!(
                "expected {} files over 2 pages, got {}",
                GITEA_PER_PAGE + 10,
                snapshot.files.len()
            ),
        );
        test.record(
            "gitea-snapshot-comment-limit",
            calls
                .iter()
                .any(|url| url.contains("/issues/7/comments") && url.contains("limit="))
                && snapshot.comments.len() == GITEA_PER_PAGE + 1
                && snapshot
                    .comments
                    .last()
                    .is_some_and(|comment| comment.id == 42),
            &format!(
                "calls: {:?}; comments: {}",
                calls
                    .iter()
                    .filter(|url| url.contains("/comments"))
                    .collect::<Vec<_>>(),
                snapshot.comments.len()
            ),
        );
        test.record(
            "gitea-snapshot-review-pagination",
            snapshot.approvals == BTreeSet::from(["rev".to_string()]),
            &format!("expected {{'rev'}}, got {:?}", snapshot.approvals),
        );
        test.record(
            "gitea-snapshot-old-head-review-ignored",
            snapshot.changes_requested.is_empty(),
            &format!("got {:?}", snapshot.changes_requested),
        );
    }
    {
        // An instance that caps a page below the requested `limit` must not hide later files: the
        // last file is a high-risk path, so a short-page stop would classify this PR as eligible.
        let head = HEAD.to_string();
        let mut read = move |url: &str| -> Result<Value, MergeError> {
            if url.ends_with("/pulls/7") {
                return Ok(json!({
                    "head": {"sha": head},
                    "state": "open", "merged": false, "draft": false, "mergeable": true,
                    "body": "Fixes #1\n", "user": {"login": "impl-bot"},
                    "labels": [], "html_url": "x"
                }));
            }
            if url.contains("/pulls/7/files") {
                let page = page_of(url);
                let mut names: Vec<String> = (0..30)
                    .map(|index| format!("src/f{}.py", page * 30 + index))
                    .collect();
                if page == 3 {
                    names = vec!["src/api/auth.py".to_string()];
                }
                if page <= 3 {
                    return Ok(filenames(&names));
                }
                return Ok(Value::Array(Vec::new()));
            }
            if url.contains("/status") {
                return Ok(
                    json!({"statuses": [{"context": "ci / ci (pull_request)", "status": "success"}]}),
                );
            }
            if url.contains("/issues/7/comments") {
                return Ok(Value::Array(Vec::new()));
            }
            if url.contains("/issues/1") {
                return Ok(json!({"labels": [], "state": "open"}));
            }
            if url.contains("/reviews") {
                return Ok(Value::Array(Vec::new()));
            }
            unreachable!("capped gitea snapshot made an unexpected call: {url}");
        };
        let snapshot = snapshot_impl(
            HostKind::Gitea,
            7,
            "https://gitea.example.com/api/v1/repos/owner/repo",
            "/repos/owner/repo",
            &mut read,
        )
        .expect("capped gitea snapshot");
        let capped_policy = policy(&json!({
            "risk": {
                "high_paths": ["src/api/"],
                "gate_paths": [".github/", "tests/", "docs/spec/"],
                "auto_merge": {"require_checks": ["ci"], "require_review": true, "review_check": "review"}
            }
        }));
        let (eligible, reasons, risk, _) = classify(&snapshot, &capped_policy, false);
        test.record(
            "gitea-snapshot-capped-page-not-truncated",
            snapshot.files.len() == 61,
            &format!(
                "expected 61 files reading through a 30-item cap, got {}",
                snapshot.files.len()
            ),
        );
        test.record(
            "gitea-snapshot-capped-page-high-risk",
            risk == "high" && !eligible,
            &format!(
                "expected risk high/ineligible from the last-page high-risk file, got risk={risk} \
                 eligible={eligible} ({})",
                reasons.join("; ")
            ),
        );
    }

    // ----- merge/enqueue outcome handling -----
    {
        let calls = Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
        let recorded = Rc::clone(&calls);
        let mut snapshot = base_snapshot();
        snapshot.host = "gitea";
        snapshot.enqueue_call = Some(Box::new(move || {
            recorded.borrow_mut().push("enqueue".to_string());
            Ok(json!({"state": "queued", "position": 1}))
        }) as EnqueueCall);
        let accepted = enqueue(&snapshot).expect("enqueue");
        drop(snapshot);
        test.record(
            "enqueue-accepted",
            accepted && !calls.borrow().is_empty(),
            "",
        );
        let mut unsupported = base_snapshot();
        unsupported.enqueue_call = None;
        test.record(
            "enqueue-unsupported",
            !enqueue(&unsupported).expect("enqueue unsupported"),
            "",
        );
    }
    {
        let methods = Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
        let mut snapshot = base_snapshot();
        let recorded = Rc::clone(&methods);
        snapshot.merge_call = Some(Box::new(move |method: &str| {
            recorded.borrow_mut().push(method.to_string());
            Ok((json!({"merged": true}), 200))
        }));
        let merged = merge(&snapshot).expect("merge");
        drop(snapshot);
        let gitea_ok = {
            let mut snapshot = base_snapshot();
            snapshot.host = "gitea";
            let recorded = Rc::clone(&methods);
            snapshot.merge_call = Some(Box::new(move |method: &str| {
                recorded.borrow_mut().push(method.to_string());
                Ok((json!({}), 200))
            }));
            merge(&snapshot).expect("gitea 200")
        };
        let redirected = {
            let mut snapshot = base_snapshot();
            snapshot.host = "gitea";
            let recorded = Rc::clone(&methods);
            snapshot.merge_call = Some(Box::new(move |method: &str| {
                recorded.borrow_mut().push(method.to_string());
                Ok((json!({}), 201))
            }));
            merge(&snapshot).expect("gitea 201")
        };
        test.record(
            "merge-real",
            merged
                == MergeOutcome {
                    merged: true,
                    queued: false,
                },
            &format!("got {merged:?}"),
        );
        test.record(
            "merge-gitea-200",
            gitea_ok
                == MergeOutcome {
                    merged: true,
                    queued: false,
                },
            &format!("got {gitea_ok:?}"),
        );
        test.record(
            "merge-gitea-queue",
            redirected
                == MergeOutcome {
                    merged: false,
                    queued: true,
                },
            &format!("got {redirected:?}"),
        );
        test.record(
            "merge-method-is-merge",
            *methods.borrow()
                == [
                    "merge".to_string(),
                    "merge".to_string(),
                    "merge".to_string(),
                ],
            &format!(
                "expected ['merge', 'merge', 'merge'], got {:?}",
                methods.borrow()
            ),
        );
    }

    (test.failures, test.cases)
}

/// Python `self_test()`'s output contract: PASS/FAIL on stdout, exit 0/1.
pub(crate) fn self_test_outcome() -> Outcome {
    let (failures, cases) = self_test();
    if failures.is_empty() {
        Outcome {
            exit: 0,
            stdout: format!("auto_merge self-test: PASS ({cases} checks)\n"),
            stderr: String::new(),
        }
    } else {
        let mut stdout = String::from("auto_merge self-test: FAIL\n");
        for failure in &failures {
            stdout.push_str("  - ");
            stdout.push_str(failure);
            stdout.push('\n');
        }
        Outcome {
            exit: 1,
            stdout,
            stderr: String::new(),
        }
    }
}

/// Python `comments_sorted` helper used by the self-test's marker checks.
fn numbered_comments(start: i64, count: usize, body: &str) -> Vec<Value> {
    (0..count)
        .map(|index| {
            json!({
                "id": start + index as i64,
                "user": {"login": "review-bot"},
                "created_at": "2026-01-01T00:00:01Z",
                "body": body
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_self_test_cases_all_pass() {
        let (failures, cases) = self_test();
        assert_eq!(cases, 66, "the Python tool records 66 checks");
        assert!(failures.is_empty(), "failures: {failures:#?}");
        let outcome = self_test_outcome();
        assert_eq!(outcome.stdout, "auto_merge self-test: PASS (66 checks)\n");
        assert_eq!(outcome.exit, 0);
    }
}
