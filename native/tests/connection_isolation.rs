//! Public-API isolation tests for `Connection` (issue #9).
//!
//! These tests run only local fake services on loopback ports. They use
//! synthetic secrets and assert exact request targets and headers, redirect
//! refusal, error redaction, and that credentials never move to another
//! port, origin, forwarded endpoint, or Pi session. See
//! `docs/gpui/connection-matrix.md` for the scenario table.

use diff_tool_native::api::Connection;
use diff_tool_native::wire::{
    BootstrapResponse, DiffResponse, DiffSource, DiffSummary, RepoInfo, Session, Turn, TurnStatus,
    Worktree, WorktreesResponse,
};
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const TOKEN_A: &str = "synthetic-token-alpha-9f27";
const TOKEN_B: &str = "synthetic-token-beta-51c0";
const TOKEN_SPECIAL: &str = "synth+token/alpha=";
const REVIEW_A: &str = "synthetic-review-alpha-0123456789abcdef";
const REVIEW_B: &str = "synthetic-review-beta-fedcba9876543210";
const PI_A: &str = "pi:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const PI_B: &str = "pi:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const HERDR: &str = "herdr:cccccccccccccccccccccccccccccccc";

#[test]
fn forwarded_port_sends_credentials_only_to_its_own_port() {
    // A forwarded port arrives as a loopback name or address. Both spellings
    // must reach only the service bound to that exact port.
    for host in ["127.0.0.1", "localhost"] {
        let target = FakeServer::start(
            "127.0.0.1",
            vec![
                json(200, &bootstrap_json(vec![], vec![])),
                json(200, &diff_json(DiffSource::Worktree, "")),
            ],
        );
        let bystander = FakeServer::start("127.0.0.1", vec![]);
        let link = format!(
            "{}?token={TOKEN_A}&source=worktree",
            target.url_for_host(host)
        );
        let connection = Connection::parse(&link).expect("forwarded loopback link parses");
        let (_, loaded) = connection.load().expect("forwarded service loads");
        assert_eq!(loaded.source, DiffSource::Worktree);

        let expected_host = format!("{host}:{}", target.port);
        let requests = target.finish();
        assert_eq!(requests.len(), 2, "host spelling {host}");
        assert_eq!(requests[0].method, "GET");
        assert_eq!(requests[0].target, "/api/bootstrap");
        assert_eq!(
            requests[1].target, "/api/diff?source=worktree",
            "host spelling {host}"
        );
        for request in &requests {
            assert_eq!(request.header("x-diff-tool-token"), Some(TOKEN_A));
            assert_eq!(request.header("x-diff-tool-review"), None);
            assert_eq!(request.header("authorization"), None);
            assert_eq!(request.header("cookie"), None);
            assert_eq!(request.header("host"), Some(expected_host.as_str()));
            assert_no_secret_in_target(request, TOKEN_A);
        }
        assert_eq!(
            bystander.finish().len(),
            0,
            "credentials must not reach another local port"
        );
    }
}

#[test]
fn redirects_to_other_ports_and_paths_are_refused_without_a_retry() {
    let bystander = FakeServer::start("127.0.0.1", vec![]);
    for status in [301_u16, 302, 303, 307, 308] {
        let other_port_url = bystander.url.clone();
        let server = FakeServer::start(
            "127.0.0.1",
            vec![FakeResponse {
                status,
                reason: "Redirect",
                body: String::new(),
                extra_headers: format!("Location: {other_port_url}api/bootstrap\r\n"),
            }],
        );
        let link = format!("{}?token={TOKEN_A}&source=worktree", server.url);
        let connection = Connection::parse(&link).expect("link parses");
        let error = connection.load().expect_err("redirect must be refused");
        assert_eq!(error, "Review service returned an unexpected redirect");
        assert_no_secret(&error, TOKEN_A);
        assert!(!error.contains("127.0.0.1"), "error leaked host: {error}");
        let requests = server.finish();
        assert_eq!(requests.len(), 1, "status {status} must not be followed");
        assert_eq!(requests[0].header("x-diff-tool-token"), Some(TOKEN_A));
    }
    // A redirect on the second request of a load is refused the same way.
    let server = FakeServer::start(
        "127.0.0.1",
        vec![
            json(200, &bootstrap_json(vec![], vec![])),
            FakeResponse {
                status: 307,
                reason: "Temporary Redirect",
                body: String::new(),
                extra_headers: format!("Location: {}api/diff?source=worktree\r\n", bystander.url),
            },
        ],
    );
    let link = format!("{}?token={TOKEN_A}&source=worktree", server.url);
    let connection = Connection::parse(&link).expect("link parses");
    let error = connection
        .load()
        .expect_err("diff redirect must be refused");
    assert_eq!(error, "Review service returned an unexpected redirect");
    assert_eq!(server.finish().len(), 2, "bootstrap plus refused diff");
    assert_eq!(
        bystander.finish().len(),
        0,
        "no redirect may deliver credentials to the other port"
    );

    // A same-origin relative redirect is refused too, not just cross-origin.
    let server = FakeServer::start(
        "127.0.0.1",
        vec![FakeResponse {
            status: 302,
            reason: "Found",
            body: String::new(),
            extra_headers: "Location: /api/diff?source=worktree\r\n".to_string(),
        }],
    );
    let link = format!("{}?token={TOKEN_A}&source=worktree", server.url);
    let connection = Connection::parse(&link).expect("link parses");
    let error = connection
        .load()
        .expect_err("relative redirect must be refused");
    assert_eq!(error, "Review service returned an unexpected redirect");
    assert_eq!(server.finish().len(), 1);
}

#[test]
fn denial_errors_redact_both_secrets_hosts_and_urls() {
    for status in [401_u16, 403] {
        let encoded_token = "synth%2Btoken%2Falpha%3D";
        let server = FakeServer::start("127.0.0.1", vec![]);
        let port = server.port.to_string();
        let body = serde_json::json!({
            "error": format!(
                "denied token={TOKEN_SPECIAL} review={REVIEW_A}                  at http://127.0.0.1:{port}/api/bootstrap?token={encoded_token}                  see https://example.com/help?token={TOKEN_SPECIAL}"
            )
        })
        .to_string();
        server.enqueue(json(status, &body));
        let link = format!(
            "{}?token=synth%2Btoken%2Falpha%3D&session={PI_A}&source=worktree#review={REVIEW_A}",
            server.url
        );
        let connection = Connection::parse(&link).expect("Pi link parses");
        let error = connection
            .load()
            .expect_err("denial must surface as an error");
        assert_no_secret(&error, TOKEN_SPECIAL);
        assert_no_secret(&error, encoded_token);
        assert_no_secret(&error, REVIEW_A);
        assert!(!error.contains("127.0.0.1"), "error leaked host: {error}");
        assert!(!error.contains(&port), "error leaked port: {error}");
        assert!(!error.contains("example.com"), "error leaked URL: {error}");
        assert!(
            error.contains("[redacted]"),
            "error was not redacted: {error}"
        );
        assert!(error.contains("[url]"), "error kept a URL: {error}");
        let requests = server.finish();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].header("x-diff-tool-token"), Some(TOKEN_SPECIAL));
        assert_eq!(requests[0].header("x-diff-tool-review"), Some(REVIEW_A));
    }
}

#[test]
fn unreachable_forwarded_port_fails_without_leaking_the_endpoint() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind probe listener");
    let port = listener.local_addr().expect("listener address").port();
    drop(listener);
    let link = format!("http://127.0.0.1:{port}/?token={TOKEN_A}&source=worktree");
    let connection = Connection::parse(&link).expect("link parses");
    let error = connection.load().expect_err("closed port must fail");
    assert_eq!(error, "Could not reach the review service");
    assert_no_secret(&error, TOKEN_A);
    assert!(!error.contains("127.0.0.1"), "error leaked host: {error}");
    assert!(
        !error.contains(&port.to_string()),
        "error leaked port: {error}"
    );
}

#[test]
fn wrong_pi_session_never_requests_a_foreign_turn() {
    let foreign = ready_turn("foreign-turn", PI_B);
    let bootstrap = bootstrap_json(vec![foreign], vec![session(PI_B)]);

    // Pinned to PI_A while only PI_B is connected: fail closed after bootstrap.
    let server = FakeServer::start("127.0.0.1", vec![json(200, &bootstrap)]);
    let link = format!(
        "{}?token={TOKEN_A}&session={PI_A}&source=turn&turnId=foreign-turn#review={REVIEW_A}",
        server.url
    );
    let connection = Connection::parse(&link).expect("link parses");
    let error = connection
        .load()
        .expect_err("foreign Pi session must be denied");
    assert_eq!(
        error,
        "This Pi session is unavailable; reopen the link from Pi"
    );
    let requests = server.finish();
    assert_eq!(requests.len(), 1, "no diff request may be sent");
    assert_eq!(requests[0].target, "/api/bootstrap");
    assert_eq!(requests[0].header("x-diff-tool-token"), Some(TOKEN_A));
    assert_eq!(requests[0].header("x-diff-tool-review"), Some(REVIEW_A));

    // Unpinned while PI_B is connected: its turn is not accessible either.
    let server = FakeServer::start("127.0.0.1", vec![json(200, &bootstrap)]);
    let link = format!(
        "{}?token={TOKEN_B}&source=turn&turnId=foreign-turn",
        server.url
    );
    let connection = Connection::parse(&link).expect("link parses");
    let error = connection
        .load()
        .expect_err("unpinned foreign turn must be denied");
    assert_eq!(error, "The requested turn is unavailable");
    assert_eq!(server.finish().len(), 1, "no diff request may be sent");
}

#[test]
fn unpinned_connection_does_not_expose_other_pi_sessions_or_turns() {
    let bootstrap = BootstrapResponse {
        repo: RepoInfo {
            name: "repo".to_string(),
            path: "/tmp/repo".to_string(),
            branch: "main".to_string(),
            head: None,
        },
        turns: vec![
            ready_turn("pi-a-turn", PI_A),
            ready_turn("pi-b-turn", PI_B),
            ready_turn("herdr-turn", HERDR),
            ready_turn("local-turn", "local"),
        ],
        sessions: vec![session(PI_A), session(PI_B), session(HERDR)],
        herdr_available: false,
    };
    fn ids<'a>(turns: &[&'a Turn]) -> Vec<&'a str> {
        turns.iter().map(|turn| turn.id.as_str()).collect()
    }

    let unpinned = Connection::parse("http://127.0.0.1:3000/?source=worktree").unwrap();
    let exposed: Vec<&str> = unpinned
        .sessions(&bootstrap)
        .iter()
        .map(|session| session.id.as_str())
        .collect();
    assert_eq!(exposed, vec![HERDR]);
    let timeline = ids(&unpinned.timeline(&bootstrap, None));
    assert!(!timeline.contains(&"pi-a-turn"));
    assert!(!timeline.contains(&"pi-b-turn"));
    assert_eq!(
        ids(&unpinned.pinned_timeline(&bootstrap)),
        vec!["local-turn"]
    );

    let pinned = Connection::parse(&format!(
        "http://127.0.0.1:3000/?session={PI_A}#review={REVIEW_A}"
    ))
    .unwrap();
    let exposed: Vec<&str> = pinned
        .sessions(&bootstrap)
        .iter()
        .map(|session| session.id.as_str())
        .collect();
    assert_eq!(exposed, vec![PI_A, HERDR]);
    assert_eq!(
        ids(&pinned.timeline(&bootstrap, Some(PI_A))),
        vec!["pi-a-turn", "local-turn"]
    );
    assert_eq!(
        ids(&pinned.timeline(&bootstrap, Some(PI_B))),
        vec!["local-turn"],
        "another session's Pi turn must stay inaccessible"
    );
}

#[test]
fn review_token_is_sent_only_for_a_pinned_pi_session() {
    // (link suffix, expected review header)
    let cases: Vec<(String, Option<&str>)> = vec![
        (format!("&session={HERDR}#review={REVIEW_A}"), None),
        (format!("#review={REVIEW_A}"), None),
        (String::new(), None),
        (format!("&session={PI_A}"), None),
    ];
    for (suffix, expected_review) in cases {
        let server = FakeServer::start("127.0.0.1", vec![json(200, &worktrees_json())]);
        let link = format!("{}?token={TOKEN_A}{suffix}", server.url);
        let connection = Connection::parse(&link).expect("link parses");
        connection.worktrees().expect("worktrees load");
        let requests = server.finish();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].target, "/api/worktrees");
        assert_eq!(requests[0].header("x-diff-tool-token"), Some(TOKEN_A));
        assert_eq!(requests[0].header("x-diff-tool-review"), expected_review);
        assert_no_secret_in_target(&requests[0], REVIEW_A);
        assert_no_secret_in_target(&requests[0], TOKEN_A);
    }

    // A pinned Pi session with a review token sends it as its own header.
    let server = FakeServer::start("127.0.0.1", vec![json(200, &worktrees_json())]);
    let link = format!(
        "{}?token={TOKEN_A}&session={PI_A}#review={REVIEW_A}",
        server.url
    );
    let connection = Connection::parse(&link).expect("Pi link parses");
    connection.worktrees().expect("worktrees load");
    let requests = server.finish();
    assert_eq!(requests[0].header("x-diff-tool-review"), Some(REVIEW_A));
}

#[test]
fn exact_targets_and_headers_for_every_read_endpoint() {
    let server = FakeServer::start(
        "127.0.0.1",
        vec![
            json(200, &worktrees_json()),
            json(200, &serde_json::json!({ "refs": [] }).to_string()),
            json(200, &bootstrap_json(vec![], vec![session(PI_A)])),
            json(200, &diff_json(DiffSource::Worktree, "")),
        ],
    );
    let link = format!(
        "{}?token={TOKEN_A}&session={PI_A}&source=worktree&worktree=%2Ftmp%2Fwork%20tree&base=main&target=ignored#review={REVIEW_A}",
        server.url
    );
    let expected_host = format!("127.0.0.1:{}", server.port);
    let connection = Connection::parse(&link).expect("link parses");

    connection.worktrees().expect("worktrees load");
    connection.refs("feat x").expect("refs load");
    connection.load().expect("bootstrap and diff load");

    let requests = server.finish();
    let targets: Vec<&str> = requests
        .iter()
        .map(|request| request.target.as_str())
        .collect();
    assert_eq!(
        targets,
        vec![
            "/api/worktrees",
            "/api/refs?q=feat+x",
            "/api/bootstrap",
            "/api/diff?source=worktree&worktree=%2Ftmp%2Fwork+tree&base=main",
        ]
    );
    for request in &requests {
        assert_eq!(request.method, "GET");
        assert_eq!(count_header(request, "x-diff-tool-token"), 1);
        assert_eq!(count_header(request, "x-diff-tool-review"), 1);
        assert_eq!(request.header("x-diff-tool-token"), Some(TOKEN_A));
        assert_eq!(request.header("x-diff-tool-review"), Some(REVIEW_A));
        assert_eq!(request.header("host"), Some(expected_host.as_str()));
        assert_eq!(request.header("authorization"), None);
        assert_eq!(request.header("cookie"), None);
        assert_eq!(request.header("origin"), None);
        assert_no_secret_in_target(request, TOKEN_A);
        assert_no_secret_in_target(request, REVIEW_A);
        assert!(!request.target.contains("target="), "ignored target leaked");
        assert!(!request.target.contains("ignored"), "ignored target leaked");
    }
}

#[test]
fn two_connections_to_one_service_keep_their_own_credentials_and_endpoint() {
    let server = FakeServer::start(
        "127.0.0.1",
        vec![
            json(200, &worktrees_json()),
            json(200, &worktrees_json()),
            json(200, &diff_json(DiffSource::Worktree, "")),
            json(200, &bootstrap_json(vec![], vec![])),
            json(200, &diff_json(DiffSource::Worktree, "")),
        ],
    );
    let bystander = FakeServer::start("127.0.0.1", vec![]);
    let expected_host = format!("127.0.0.1:{}", server.port);
    let alpha = Connection::parse(&format!(
        "{}?token={TOKEN_A}&worktree=%2Ftmp%2Falpha&source=worktree",
        server.url
    ))
    .expect("alpha parses");
    let beta = Connection::parse(&format!(
        "{}?token={TOKEN_B}&worktree=%2Ftmp%2Fbeta&source=worktree",
        server.url
    ))
    .expect("beta parses");

    alpha.worktrees().expect("alpha worktrees");
    beta.worktrees().expect("beta worktrees");

    // Switching worktree is an endpoint-selection change inside the same
    // origin: it must keep alpha's origin and token, and not mutate alpha.
    let switched = alpha.with_worktree(Some("/tmp/switched tree"));
    switched
        .load_diff(DiffSource::Worktree, None, None, None)
        .expect("switched diff loads");
    assert_eq!(alpha.selected_worktree(), Some("/tmp/alpha"));
    assert_eq!(switched.selected_worktree(), Some("/tmp/switched tree"));

    beta.load().expect("beta loads through its own connection");

    let requests = server.finish();
    assert_eq!(requests.len(), 5);
    assert_eq!(requests[0].header("x-diff-tool-token"), Some(TOKEN_A));
    assert_eq!(requests[1].header("x-diff-tool-token"), Some(TOKEN_B));
    assert_eq!(
        requests[2].target,
        "/api/diff?source=worktree&worktree=%2Ftmp%2Fswitched+tree"
    );
    assert_eq!(requests[2].header("x-diff-tool-token"), Some(TOKEN_A));
    assert_eq!(
        requests[4].target,
        "/api/diff?source=worktree&worktree=%2Ftmp%2Fbeta"
    );
    assert_eq!(requests[4].header("x-diff-tool-token"), Some(TOKEN_B));
    for request in &requests {
        assert_eq!(request.header("host"), Some(expected_host.as_str()));
        assert_no_secret_in_target(request, TOKEN_A);
        assert_no_secret_in_target(request, TOKEN_B);
    }
    // No request ever carried the other connection's token.
    assert_ne!(requests[0].header("x-diff-tool-token"), Some(TOKEN_B));
    assert_ne!(requests[1].header("x-diff-tool-token"), Some(TOKEN_A));
    assert_eq!(bystander.finish().len(), 0);
}

#[test]
fn system_proxy_environment_does_not_divert_credentials() {
    struct EnvGuard(Vec<(&'static str, Option<String>)>);
    impl Drop for EnvGuard {
        fn drop(&mut self) {
            for (key, old) in &self.0 {
                // SAFETY: restoring values this test set itself. Other tests
                // build clients with proxies disabled, so a brief window in
                // which a dead proxy is advertised cannot divert them.
                unsafe {
                    match old {
                        Some(value) => std::env::set_var(key, value),
                        None => std::env::remove_var(key),
                    }
                }
            }
        }
    }
    let keys = [
        "HTTP_PROXY",
        "http_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "ALL_PROXY",
        "all_proxy",
    ];
    let saved: Vec<(&'static str, Option<String>)> = keys
        .iter()
        .map(|key| (*key, std::env::var(key).ok()))
        .collect();
    let _guard = EnvGuard(saved);
    for key in keys {
        // SAFETY: see EnvGuard. Values are restored on drop.
        unsafe { std::env::set_var(key, "http://127.0.0.1:1") };
    }

    let server = FakeServer::start("127.0.0.1", vec![json(200, &worktrees_json())]);
    let link = format!("{}?token={TOKEN_A}", server.url);
    let connection = Connection::parse(&link).expect("link parses");
    connection
        .worktrees()
        .expect("direct loopback request must bypass the dead proxy");
    let requests = server.finish();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].header("x-diff-tool-token"), Some(TOKEN_A));
}

#[test]
fn rejected_links_echo_no_secret_and_make_no_request() {
    let server = FakeServer::start("127.0.0.1", vec![]);
    let secret = "synthetic-leak-check-secret";
    let rejected: Vec<String> = vec![
        format!("http://example.com:3000/?token={secret}"),
        format!("http://192.168.1.20:3000/?token={secret}"),
        format!("https://127.0.0.1:3000/?token={secret}"),
        format!("http://user:{secret}@127.0.0.1:3000/"),
        format!("{}api/bootstrap?token={secret}", server.url),
        format!("{}?token={secret}&token={secret}", server.url),
        format!("{}?token=bad%0A{secret}", server.url),
        format!("http://127.0.0.1:0/?token={secret}"),
        format!("http://[::ffff:127.0.0.1]:3000/?token={secret}"),
        format!(
            "{}?session={PI_A}#review={REVIEW_A}&review={REVIEW_B}",
            server.url
        ),
    ];
    for raw in &rejected {
        let error = match Connection::parse(raw) {
            Ok(_) => panic!("link must be rejected: {raw}"),
            Err(error) => error,
        };
        assert_no_secret(&error, secret);
        assert_no_secret(&error, REVIEW_A);
        assert_no_secret(&error, REVIEW_B);
    }
    assert_eq!(server.finish().len(), 0, "rejected links must not connect");
}

#[test]
fn ipv6_loopback_origin_sends_credentials_only_there() {
    let Ok(server) = FakeServer::start_ipv6(vec![
        json(200, &bootstrap_json(vec![], vec![])),
        json(200, &diff_json(DiffSource::Worktree, "")),
    ]) else {
        eprintln!("IPv6 loopback unavailable; skipping IPv6 case");
        return;
    };
    let expected_host = format!("[::1]:{}", server.port);
    let link = format!("{}?token={TOKEN_A}&source=worktree", server.url);
    let connection = Connection::parse(&link).expect("IPv6 link parses");
    connection.load().expect("IPv6 service loads");
    let requests = server.finish();
    assert_eq!(requests.len(), 2);
    for request in &requests {
        assert_eq!(request.header("x-diff-tool-token"), Some(TOKEN_A));
        assert_eq!(request.header("host"), Some(expected_host.as_str()));
        assert_no_secret_in_target(request, TOKEN_A);
    }
}

// --- helpers ---------------------------------------------------------------

fn count_header(request: &Recorded, name: &str) -> usize {
    request
        .headers
        .iter()
        .filter(|(key, _)| key == name)
        .count()
}

fn assert_no_secret(text: &str, secret: &str) {
    assert!(!text.contains(secret), "secret leaked into: {text}");
}

fn assert_no_secret_in_target(request: &Recorded, secret: &str) {
    assert_no_secret(&request.target, secret);
    assert!(
        !request.target.contains("token="),
        "token in target: {}",
        request.target
    );
}

fn session(id: &str) -> Session {
    Session {
        id: id.to_string(),
        name: Some("Pi".to_string()),
        status: Some("connected".to_string()),
        cwd: Some("/tmp/repo".to_string()),
    }
}

fn ready_turn(id: &str, session_id: &str) -> Turn {
    Turn {
        id: id.to_string(),
        session_id: session_id.to_string(),
        status: TurnStatus::Ready,
        started_at: "2025-01-01T00:00:00.000Z".to_string(),
        ready_at: Some("2025-01-01T00:00:01.000Z".to_string()),
        before_tree: "before".to_string(),
        after_tree: Some("after".to_string()),
        label: None,
    }
}

fn bootstrap_json(turns: Vec<Turn>, sessions: Vec<Session>) -> String {
    serde_json::to_string(&BootstrapResponse {
        repo: RepoInfo {
            name: "repo".to_string(),
            path: "/tmp/repo".to_string(),
            branch: "main".to_string(),
            head: None,
        },
        turns,
        sessions,
        herdr_available: false,
    })
    .expect("bootstrap JSON")
}

fn diff_json(source: DiffSource, turn_id: &str) -> String {
    serde_json::to_string(&DiffResponse {
        previews: Default::default(),
        id: format!("diff-{turn_id}"),
        revision: "revision".to_string(),
        source,
        label: "label".to_string(),
        base: "base".to_string(),
        target: "target".to_string(),
        files: Vec::new(),
        summary: DiffSummary {
            files: 0,
            additions: 0,
            deletions: 0,
        },
    })
    .expect("diff JSON")
}

fn worktrees_json() -> String {
    serde_json::to_string(&WorktreesResponse {
        worktrees: vec![Worktree {
            path: "/tmp/repo".to_string(),
            name: "repo".to_string(),
            branch: "main".to_string(),
            current: true,
            changes: Some(0),
        }],
    })
    .expect("worktrees JSON")
}

struct FakeResponse {
    status: u16,
    reason: &'static str,
    body: String,
    extra_headers: String,
}

fn json(status: u16, body: &str) -> FakeResponse {
    FakeResponse {
        status,
        reason: if status == 200 { "OK" } else { "Error" },
        body: body.to_string(),
        extra_headers: String::new(),
    }
}

struct Recorded {
    method: String,
    target: String,
    headers: Vec<(String, String)>,
}

impl Recorded {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }
}

struct FakeServer {
    url: String,
    port: u16,
    requests: Arc<Mutex<Vec<Recorded>>>,
    queue: Arc<Mutex<VecDeque<FakeResponse>>>,
    closed: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl FakeServer {
    fn start(bind_host: &str, responses: Vec<FakeResponse>) -> Self {
        Self::bind(bind_host, responses).expect("fake listener binds")
    }

    fn start_ipv6(responses: Vec<FakeResponse>) -> Result<Self, std::io::Error> {
        Self::bind("::1", responses)
    }

    fn bind(bind_host: &str, responses: Vec<FakeResponse>) -> std::io::Result<Self> {
        let listener = TcpListener::bind((bind_host, 0))?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let closed = Arc::new(AtomicBool::new(false));
        let captured = Arc::clone(&requests);
        let signal = Arc::clone(&closed);
        let queue_handle = Arc::new(Mutex::new(VecDeque::from(responses)));
        let shared_queue = Arc::clone(&queue_handle);
        let handle = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !signal.load(Ordering::SeqCst) && Instant::now() < deadline {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream.set_nonblocking(false).ok();
                        stream.set_read_timeout(Some(Duration::from_secs(2))).ok();
                        let mut raw = Vec::new();
                        let mut chunk = [0u8; 4096];
                        let mut complete = false;
                        while !complete {
                            match stream.read(&mut chunk) {
                                Ok(0) | Err(_) => break,
                                Ok(read) => {
                                    raw.extend_from_slice(&chunk[..read]);
                                    complete = raw.windows(4).any(|window| window == b"\r\n\r\n");
                                }
                            }
                        }
                        if raw.is_empty() {
                            continue;
                        }
                        let text = String::from_utf8_lossy(&raw);
                        let mut lines = text.split("\r\n");
                        let request_line = lines.next().unwrap_or_default();
                        let mut parts = request_line.split(' ');
                        let method = parts.next().unwrap_or_default().to_string();
                        let target = parts.next().unwrap_or_default().to_string();
                        let mut headers = Vec::new();
                        for line in lines {
                            if line.is_empty() {
                                break;
                            }
                            if let Some((name, value)) = line.split_once(':') {
                                headers.push((
                                    name.trim().to_ascii_lowercase(),
                                    value.trim().to_string(),
                                ));
                            }
                        }
                        captured.lock().expect("requests mutex").push(Recorded {
                            method,
                            target,
                            headers,
                        });
                        let response = shared_queue
                            .lock()
                            .expect("response queue mutex")
                            .pop_front()
                            .unwrap_or_else(|| FakeResponse {
                                status: 500,
                                reason: "Error",
                                body: "{\"error\":\"unexpected extra request\"}".to_string(),
                                extra_headers: String::new(),
                            });
                        let _ = write!(
                            stream,
                            "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{}Connection: close\r\n\r\n",
                            response.status,
                            response.reason,
                            response.body.len(),
                            response.extra_headers
                        );
                        let _ = stream.write_all(response.body.as_bytes());
                        let _ = stream.flush();
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
        });
        let url = if bind_host.contains(':') {
            format!("http://[{bind_host}]:{port}/")
        } else {
            format!("http://{bind_host}:{port}/")
        };
        Ok(Self {
            url,
            port,
            requests,
            queue: Arc::clone(&queue_handle),
            closed,
            handle: Some(handle),
        })
    }

    fn enqueue(&self, response: FakeResponse) {
        self.queue
            .lock()
            .expect("response queue mutex")
            .push_back(response);
    }

    fn url_for_host(&self, host: &str) -> String {
        let host = if host.contains(':') {
            format!("[{host}]")
        } else {
            host.to_string()
        };
        format!("http://{host}:{}/", self.port)
    }

    fn finish(mut self) -> Vec<Recorded> {
        self.closed.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            handle.join().expect("fake server thread");
        }
        let mut requests = self.requests.lock().expect("requests mutex");
        std::mem::take(&mut *requests)
    }
}
