//! The migrated `pr_wait.py --self-test` (64 verdict checks).
//!
//! The Python tool patches `get_json` and exercises snapshot assembly, the evidence rules, the
//! pagination loops and the host call points without a network. This module performs the same 64
//! assertions with fake fetchers, so `cargo test` covers them and `crafty wait --self-test` keeps
//! its PASS line. Failure diagnostics are Rust `Debug` renderings instead of Python `repr` (the
//! documented `--self-test` FAIL divergence); the PASS line and assertion count are identical.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use serde_json::{json, Value};

use super::host::WaitError;
use super::host::{
    get_pages, gitea_snapshot, github_snapshot, resolve_info, GITEA_PER_PAGE, PER_PAGE,
};
use super::snapshot::{
    merge_checks, review_decision, verdict, Checks, Snapshot, GITHUB_APPROVED,
    GITHUB_CHANGES_STATES,
};

const HEAD: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const OLD_HEAD: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn checks(pairs: &[(&str, &str)]) -> Checks {
    let mut checks = Checks::new();
    for (name, state) in pairs {
        checks.insert((*name).to_string(), (*state).to_string());
    }
    checks
}

fn snapshot(
    host: &'static str,
    checks: Checks,
    draft: bool,
    review: &'static str,
    mergeable: Value,
) -> Snapshot {
    Snapshot {
        host,
        number: Value::from(1),
        head: HEAD.to_string(),
        draft,
        mergeable,
        checks,
        review,
        url: "x".to_string(),
    }
}

fn github_green() -> Snapshot {
    snapshot(
        "github",
        checks(&[
            ("lint", "success"),
            ("test", "success"),
            ("agents", "success"),
        ]),
        false,
        "approved",
        Value::Bool(true),
    )
}

fn variant(
    base: &Snapshot,
    checks: Checks,
    draft: bool,
    review: &'static str,
    mergeable: Value,
) -> Snapshot {
    Snapshot {
        checks,
        draft,
        review,
        mergeable,
        ..base.clone()
    }
}

struct Reporter {
    checks: usize,
    failures: Vec<String>,
}

impl Reporter {
    fn new() -> Self {
        Reporter {
            checks: 0,
            failures: Vec::new(),
        }
    }

    fn check<T: PartialEq + std::fmt::Debug>(
        &mut self,
        name: &str,
        got: T,
        expected: T,
        label: &str,
    ) {
        self.checks += 1;
        if got != expected {
            self.failures.push(format!(
                "{name}: expected {label} {expected:?}, got {got:?}"
            ));
        }
    }

    fn expect(
        &mut self,
        name: &str,
        snapshot: &Snapshot,
        until: &str,
        expected_code: i32,
        expected_word: Option<&str>,
        required: &[String],
    ) {
        let (code, word, _) = verdict(snapshot, until, required);
        self.checks += 1;
        if code != expected_code {
            self.failures
                .push(format!("{name}: expected exit {expected_code}, got {code}"));
        }
        if let Some(expected_word) = expected_word {
            self.check(&format!("{name} state"), word, expected_word, "state");
        }
    }

    fn check_expect(&mut self, name: &str, got: bool, detail: &str) {
        self.checks += 1;
        if !got {
            self.failures.push(format!("{name}: {detail}"));
        }
    }
}

fn required(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| (*name).to_string()).collect()
}

/// Run the 64 assertions; returns `(count, failures)`.
pub(crate) fn self_test_cases() -> (usize, Vec<String>) {
    let mut report = Reporter::new();

    let green = github_green();
    report.expect("green", &green, "green", 0, Some("green"), &[]);
    report.expect("ready", &green, "ready", 0, Some("ready"), &[]);
    let red = variant(
        &green,
        checks(&[("lint", "success"), ("test", "failure")]),
        false,
        "approved",
        Value::Bool(true),
    );
    report.expect("red", &red, "green", 1, Some("attention"), &[]);
    let pending = variant(
        &green,
        checks(&[("lint", "success"), ("test", "in_progress")]),
        false,
        "approved",
        Value::Bool(true),
    );
    report.expect("pending", &pending, "green", 4, Some("pending"), &[]);
    let draft = variant(
        &green,
        green.checks.clone(),
        true,
        "approved",
        Value::Bool(true),
    );
    report.expect("draft", &draft, "ready", 4, Some("draft"), &[]);
    report.expect("draft-until-green", &draft, "green", 0, Some("green"), &[]);
    let changes = variant(
        &green,
        green.checks.clone(),
        false,
        "changes_requested",
        Value::Bool(true),
    );
    report.expect(
        "changes-requested",
        &changes,
        "green",
        1,
        Some("attention"),
        &[],
    );
    let conflict = variant(
        &green,
        green.checks.clone(),
        false,
        "approved",
        Value::Bool(false),
    );
    report.expect("conflict", &conflict, "green", 1, Some("attention"), &[]);
    let gitea_green = snapshot(
        "gitea",
        checks(&[("ci", "success")]),
        false,
        "approved",
        Value::Bool(true),
    );
    report.expect("gitea-green", &gitea_green, "ready", 0, Some("ready"), &[]);

    // A report with no checks, only skipped/neutral checks, or a missing required check is never
    // green: "nothing failed" is not "everything passed".
    let no_checks = variant(&green, Checks::new(), false, "approved", Value::Bool(true));
    report.expect(
        "no-checks-until-green",
        &no_checks,
        "green",
        4,
        Some("pending"),
        &[],
    );
    report.expect(
        "no-checks-until-ready",
        &no_checks,
        "ready",
        4,
        Some("pending"),
        &[],
    );
    let skipped = variant(
        &green,
        checks(&[("lint", "success"), ("optional", "skipped")]),
        false,
        "approved",
        Value::Bool(true),
    );
    report.expect(
        "skipped-is-not-green",
        &skipped,
        "green",
        4,
        Some("pending"),
        &[],
    );
    let neutral = variant(
        &green,
        checks(&[("lint", "success"), ("flaky", "neutral")]),
        false,
        "approved",
        Value::Bool(true),
    );
    report.expect(
        "neutral-is-not-green",
        &neutral,
        "ready",
        4,
        Some("pending"),
        &[],
    );
    let stale = variant(
        &green,
        checks(&[("lint", "success"), ("ci", "stale")]),
        false,
        "approved",
        Value::Bool(true),
    );
    report.expect(
        "stale-conclusion-is-not-green",
        &stale,
        "green",
        4,
        Some("pending"),
        &[],
    );
    let unknown = variant(
        &green,
        checks(&[("lint", "success"), ("ci", "future-conclusion")]),
        false,
        "approved",
        Value::Bool(true),
    );
    report.expect(
        "unknown-conclusion-is-not-green",
        &unknown,
        "green",
        4,
        Some("pending"),
        &[],
    );
    let lint_only = variant(
        &green,
        checks(&[("lint", "success")]),
        false,
        "approved",
        Value::Bool(true),
    );
    report.expect(
        "missing-required-check",
        &lint_only,
        "green",
        4,
        Some("pending"),
        &required(&["ci"]),
    );
    let ci_only = variant(
        &green,
        checks(&[("ci", "success")]),
        false,
        "approved",
        Value::Bool(true),
    );
    report.expect(
        "required-check-present",
        &ci_only,
        "green",
        0,
        Some("green"),
        &required(&["ci"]),
    );

    // A ready verdict needs an approving review on the current head; pending is not ready.
    let review_pending = variant(
        &green,
        green.checks.clone(),
        false,
        "pending",
        Value::Bool(true),
    );
    report.expect(
        "review-pending-not-ready",
        &review_pending,
        "ready",
        4,
        Some("pending"),
        &[],
    );
    let gitea_old_approval = variant(
        &gitea_green,
        gitea_green.checks.clone(),
        false,
        "pending",
        Value::Bool(true),
    );
    report.expect(
        "gitea-review-pending-not-ready",
        &gitea_old_approval,
        "ready",
        4,
        Some("pending"),
        &[],
    );

    // Legacy commit statuses count even when the host reports no check-runs; a check-run wins ties.
    report.check(
        "status-only",
        merge_checks(&[], &[json!({"context": "ci", "state": "success"})]),
        checks(&[("ci", "success")]),
        "checks",
    );
    report.check(
        "status-failure",
        merge_checks(&[], &[json!({"context": "ci", "state": "failure"})]),
        checks(&[("ci", "failure")]),
        "checks",
    );
    report.check(
        "check-run-wins",
        merge_checks(
            &[json!({"name": "ci", "status": "completed", "conclusion": "success"})],
            &[json!({"context": "ci", "state": "pending"})],
        ),
        checks(&[("ci", "success")]),
        "checks",
    );
    let status_green = variant(
        &green,
        merge_checks(&[], &[json!({"context": "ci", "state": "success"})]),
        false,
        "approved",
        Value::Bool(true),
    );
    report.expect(
        "status-only-snapshot-green",
        &status_green,
        "green",
        0,
        Some("green"),
        &[],
    );
    // Pagination: a >100-item answer is read in full instead of being truncated to one page.
    let pages: HashMap<usize, Value> = HashMap::from([
        (
            1,
            json!({"check_runs": (0..PER_PAGE).map(|index| json!({"name": format!("c{index}")})).collect::<Vec<Value>>()}),
        ),
        (2, json!({"check_runs": [json!({"name": "tail"})]})),
    ]);
    let fetched: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let fetch = {
        let fetched = fetched.clone();
        move |url: &str| -> Result<Value, WaitError> {
            fetched.borrow_mut().push(url.to_string());
            let page = page_number(url);
            Ok(pages
                .get(&page)
                .cloned()
                .unwrap_or_else(|| json!({"check_runs": []})))
        }
    };
    let paged = get_pages(
        "https://api.example.com/checks",
        Some("check_runs"),
        "per_page",
        PER_PAGE,
        &fetch,
    )
    .expect("pagination fetch");
    report.check_expect(
        "pagination",
        paged.len() == PER_PAGE + 1 && fetched.borrow().len() == 3,
        &format!(
            "expected {} items over 3 calls (two data pages plus the empty-page probe), got {} over {}",
            PER_PAGE + 1,
            paged.len(),
            fetched.borrow().len()
        ),
    );
    let short = get_pages(
        "https://api.example.com/checks",
        Some("check_runs"),
        "per_page",
        PER_PAGE,
        &|_url| Ok(json!({"check_runs": [{"name": "only"}]})),
    )
    .expect("short page fetch");
    report.check_expect(
        "pagination-short-page",
        short.len() == 1,
        &format!("expected 1 item, got {}", short.len()),
    );

    let fake_pr = json!({"head": {"sha": HEAD}, "draft": false, "mergeable": true, "number": 1});
    let assembled = super::snapshot::github_snapshot_from(
        &fake_pr,
        &[],
        &[json!({"context": "ci", "state": "success"})],
        &[],
    )
    .expect("assembled snapshot");
    report.expect(
        "assembled-status-only-green",
        &assembled,
        "green",
        0,
        Some("green"),
        &[],
    );
    let assembled_fail = super::snapshot::github_snapshot_from(
        &fake_pr,
        &[],
        &[json!({"context": "ci", "state": "failure"})],
        &[],
    )
    .expect("assembled snapshot");
    report.expect(
        "assembled-status-failure",
        &assembled_fail,
        "green",
        1,
        Some("attention"),
        &[],
    );
    let gitea_assembled = super::snapshot::gitea_snapshot_from(
        &fake_pr,
        &[json!({"context": "ci", "state": "success"})],
        &[],
    )
    .expect("assembled snapshot");
    report.expect(
        "assembled-gitea-status-green",
        &gitea_assembled,
        "green",
        0,
        Some("green"),
        &[],
    );

    // Reviews bind to the reported head and the latest review per reviewer wins.
    let mut review = |name: &str, reviews: &[Value], expected: &str| {
        report.check(
            name,
            review_decision(reviews, HEAD, GITHUB_APPROVED, &GITHUB_CHANGES_STATES),
            expected,
            "review",
        );
    };
    review(
        "stale-approval-ignored",
        &[
            json!({"user": {"login": "rev"}, "state": "APPROVED", "commit_id": OLD_HEAD, "submitted_at": "t1"}),
        ],
        "pending",
    );
    review(
        "head-approval",
        &[
            json!({"user": {"login": "rev"}, "state": "APPROVED", "commit_id": HEAD, "submitted_at": "t1"}),
        ],
        "approved",
    );
    review(
        "latest-per-reviewer",
        &[
            json!({"user": {"login": "rev"}, "state": "CHANGES_REQUESTED", "commit_id": HEAD, "submitted_at": "t1"}),
            json!({"user": {"login": "rev"}, "state": "APPROVED", "commit_id": HEAD, "submitted_at": "t2"}),
        ],
        "approved",
    );
    review(
        "latest-changes",
        &[
            json!({"user": {"login": "rev"}, "state": "APPROVED", "commit_id": HEAD, "submitted_at": "t1"}),
            json!({"user": {"login": "rev"}, "state": "CHANGES_REQUESTED", "commit_id": HEAD, "submitted_at": "t2"}),
        ],
        "changes_requested",
    );
    review(
        "dismissed-is-not-approval",
        &[
            json!({"user": {"login": "rev"}, "state": "APPROVED", "commit_id": HEAD, "submitted_at": "t1"}),
            json!({"user": {"login": "rev"}, "state": "DISMISSED", "commit_id": HEAD, "submitted_at": "t2"}),
        ],
        "pending",
    );
    // Gitea reports a dismissal as a flag on an APPROVED review, not as a DISMISSED state.
    review(
        "gitea-dismissed-flag-is-not-approval",
        &[
            json!({"user": {"login": "rev"}, "state": "APPROVED", "dismissed": true, "commit_id": HEAD, "submitted_at": "t1"}),
        ],
        "pending",
    );
    review(
        "gitea-stale-review-ignored",
        &[
            json!({"user": {"login": "rev"}, "state": "APPROVED", "stale": true, "commit_id": HEAD, "submitted_at": "t1"}),
        ],
        "pending",
    );
    review(
        "gitea-dismissed-after-approve",
        &[
            json!({"user": {"login": "rev"}, "state": "APPROVED", "commit_id": HEAD, "submitted_at": "t1"}),
            json!({"user": {"login": "rev"}, "state": "APPROVED", "dismissed": true, "commit_id": HEAD, "submitted_at": "t2"}),
        ],
        "pending",
    );

    // Gitea list endpoints use `limit` (max 50 per page), not `per_page`.
    let gitea_pages: HashMap<usize, Value> = HashMap::from([
        (
            1,
            json!({"items": (0..GITEA_PER_PAGE).map(|index| json!({"id": index})).collect::<Vec<Value>>()}),
        ),
        (2, json!({"items": [json!({"id": 50})]})),
    ]);
    let gitea_urls: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let gitea_fetch = {
        let gitea_urls = gitea_urls.clone();
        move |url: &str| -> Result<Value, WaitError> {
            gitea_urls.borrow_mut().push(url.to_string());
            let page = page_number(url);
            Ok(gitea_pages
                .get(&page)
                .cloned()
                .unwrap_or_else(|| json!({"items": []})))
        }
    };
    let gitea_items = get_pages(
        "https://gitea.example.com/api/reviews",
        Some("items"),
        "limit",
        GITEA_PER_PAGE,
        &gitea_fetch,
    )
    .expect("gitea pagination fetch");
    if gitea_items.len() != GITEA_PER_PAGE + 1 || gitea_urls.borrow().len() != 3 {
        report.failures.push(format!(
            "gitea-pagination: expected {} items over 3 calls, got {} over {}",
            GITEA_PER_PAGE + 1,
            gitea_items.len(),
            gitea_urls.borrow().len()
        ));
    } else if !gitea_urls.borrow()[0].contains("limit=")
        || gitea_urls.borrow()[0].contains("per_page=")
    {
        report.failures.push(format!(
            "gitea-pagination: wrong page parameter in {:?}",
            gitea_urls.borrow()[0]
        ));
    }

    // Call-point guards: the snapshot functions must paginate with the host's own parameter. The
    // fake host answers a foreign parameter with its default page, so the current-head approval
    // after item 30 is only reachable with the right call (`per_page` on GitHub, `limit` on Gitea).
    for server in ["github", "gitea"] {
        report.checks += 1;
        let (fetch, calls) = fake_host(server);
        let info = if server == "github" {
            super::host::Info {
                host: super::host::HostKind::Github,
                owner: "o".to_string(),
                repo: "r".to_string(),
                base: "https://github.com".to_string(),
            }
        } else {
            super::host::Info {
                host: super::host::HostKind::Gitea,
                owner: "o".to_string(),
                repo: "r".to_string(),
                base: "https://gitea.example.com".to_string(),
            }
        };
        let result = if server == "github" {
            github_snapshot(&info, 7, &fetch)
        } else {
            gitea_snapshot(&info, 7, &fetch)
        };
        let calls = calls.borrow();
        let review_urls: Vec<&String> = calls
            .iter()
            .filter(|url| url.contains("/reviews"))
            .collect();
        let joined = review_urls
            .iter()
            .map(|url| url.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        let expected_param = if server == "github" {
            "per_page="
        } else {
            "limit="
        };
        let foreign_param = if server == "github" {
            "limit="
        } else {
            "per_page="
        };
        if joined.contains(foreign_param) || !joined.contains(expected_param) {
            report.failures.push(format!(
                "{server}-snapshot-reviews-page-param: expected {expected_param:?} in {review_urls:?}"
            ));
        }
        if !review_urls.iter().any(|url| url.contains("page=2")) {
            report.failures.push(format!(
                "{server}-snapshot-reviews-pagination: page 2 of reviews was not read ({review_urls:?})"
            ));
        }
        match result {
            Ok(snapshot) if snapshot.review == "approved" => {}
            Ok(snapshot) => report.failures.push(format!(
                "{server}-snapshot-latest-review: expected approved, got {:?} (the approval after the default page was lost)",
                snapshot.review
            )),
            Err(error) => report.failures.push(format!(
                "{server}-snapshot-latest-review: snapshot failed: {}",
                error.0
            )),
        }
    }

    // `--host gitea` without `--server` falls back to the origin remote instead of crashing on None.
    let gitea_parsed = super::host::ParsedUrl {
        host: "gitea.example.com".to_string(),
        owner: "owner".to_string(),
        repo: "repo".to_string(),
        base: "https://gitea.example.com".to_string(),
    };
    let elsewhere = super::host::ParsedUrl {
        host: "elsewhere.example.com".to_string(),
        owner: "owner".to_string(),
        repo: "repo".to_string(),
        base: "https://elsewhere.example.com".to_string(),
    };
    fn expect_info(
        report: &mut Reporter,
        name: &str,
        server: Option<&str>,
        parsed: Option<&super::host::ParsedUrl>,
        expected: Option<&str>,
    ) {
        let info = resolve_info(Some("gitea"), "owner", "repo", server, parsed);
        report.check(
            name,
            info.map(|info| info.base),
            expected.map(str::to_string),
            "base",
        );
    }
    expect_info(
        &mut report,
        "gitea-no-server",
        None,
        Some(&gitea_parsed),
        Some("https://gitea.example.com"),
    );
    expect_info(
        &mut report,
        "gitea-server-wins",
        Some("https://gitea.example.com/"),
        Some(&elsewhere),
        Some("https://gitea.example.com"),
    );
    expect_info(&mut report, "gitea-no-server-no-remote", None, None, None);

    (report.checks, report.failures)
}

fn page_number(url: &str) -> usize {
    // Look for `page=` as its own query parameter (`&page=` / `?page=`), not inside `per_page=`.
    let marker = "page=";
    let mut position = None;
    for (index, _) in url.match_indices(marker) {
        if index == 0 || matches!(url.as_bytes()[index - 1], b'&' | b'?') {
            position = Some(index);
            break;
        }
    }
    let Some(position) = position else {
        return 0;
    };
    url[position + marker.len()..]
        .chars()
        .take_while(|character| character.is_ascii_digit())
        .collect::<String>()
        .parse()
        .unwrap_or(0)
}

/// The fake host used by the call-point guards: replay payloads by path/page and record every URL.
fn fake_host(server: &str) -> (Box<super::host::Fetch<'static>>, Rc<RefCell<Vec<String>>>) {
    let calls: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let recorder = calls.clone();
    let server = server.to_string();
    let fetch = move |url: &str| -> Result<Value, WaitError> {
        recorder.borrow_mut().push(url.to_string());
        let page = page_number(url);
        if url.ends_with("/pulls/7") {
            return Ok(
                json!({"head": {"sha": HEAD}, "draft": false, "mergeable": true, "html_url": "x"}),
            );
        }
        if url.contains("/check-runs") {
            return Ok(
                json!({"check_runs": [{"name": "ci", "status": "completed", "conclusion": "success"}]}),
            );
        }
        if url.contains("/status") {
            return Ok(json!({"statuses": [{"context": "ci", "status": "success"}]}));
        }
        if url.contains("/reviews") {
            let state = if server == "github" {
                "COMMENTED"
            } else {
                "COMMENT"
            };
            if server == "github" && url.contains("limit=") {
                return Ok(Value::Array(
                    (0..30)
                        .map(|id| json!({"id": id, "user": {"login": format!("early{id}")}, "state": state, "commit_id": HEAD}))
                        .collect(),
                ));
            }
            if server == "gitea" && url.contains("per_page=") {
                return Ok(Value::Array(
                    (0..30)
                        .map(|id| json!({"id": id, "user": {"login": format!("early{id}")}, "state": state, "commit_id": HEAD}))
                        .collect(),
                ));
            }
            if page == 1 {
                let size = if server == "github" {
                    PER_PAGE
                } else {
                    GITEA_PER_PAGE
                };
                return Ok(Value::Array(
                    (0..size)
                        .map(|id| json!({"id": id, "user": {"login": format!("early{id}")}, "state": state, "commit_id": HEAD}))
                        .collect(),
                ));
            }
            if page == 2 {
                return Ok(Value::Array(vec![
                    json!({"id": 500, "user": {"login": "rev"}, "state": "APPROVED", "commit_id": HEAD}),
                ]));
            }
            return Ok(Value::Array(Vec::new()));
        }
        Err(WaitError(format!(
            "{server} snapshot made an unexpected call: {url}"
        )))
    };
    (Box::new(fetch), calls)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrated_self_test_passes_all_sixty_four_checks() {
        let (checks, failures) = self_test_cases();
        assert_eq!(checks, 64);
        assert!(failures.is_empty(), "failures: {failures:?}");
    }
}
