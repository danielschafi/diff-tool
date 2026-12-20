//! Read-only client for the local Diff Tool HTTP service.
//!
//! `Connection` accepts a pasted loopback review link, keeps its credentials in
//! private memory, and performs only `GET /api/bootstrap` and `GET /api/diff`.
//! Redirects and system proxies are disabled and response bodies are bounded.

use crate::wire::{
    BootstrapResponse, DiffResponse, DiffSource, ErrorResponse, RefsResponse, Session, Turn,
    TurnStatus, WorktreesResponse,
};
use reqwest::blocking::{Client, Response};
use reqwest::header::HeaderValue;
use reqwest::redirect::Policy;
use serde::de::DeserializeOwned;
use std::collections::HashSet;
use std::io::Read;
use std::time::Duration;
use url::{Host, Url};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_BODY_BYTES: usize = 32 * 1024 * 1024;

/// An immutable, parsed review link. Secrets never appear in `Debug` output
/// because `Connection` deliberately does not implement `Debug`.
#[derive(Clone)]
pub struct Connection {
    origin: Url,
    client: Client,
    token: Option<String>,
    review: Option<String>,
    session: Option<String>,
    worktree: Option<String>,
    requested_source: Option<DiffSource>,
    turn_id: Option<String>,
    base: Option<String>,
    target: Option<String>,
}

impl Connection {
    /// Parse and validate a pasted review URL.
    ///
    /// Only root-path `http://` links on a loopback host are accepted. Userinfo,
    /// duplicate selection parameters, non-root paths, and invalid credentials
    /// are rejected before any network access occurs.
    pub fn parse(raw: &str) -> Result<Self, String> {
        let raw = raw.trim();
        if raw.is_empty() {
            return Err("Enter a Diff Tool review link".to_string());
        }
        if raw.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return Err("Review link contains invalid whitespace".to_string());
        }
        let scheme_end = raw
            .find("://")
            .ok_or_else(|| "Review link must be an HTTP loopback URL".to_string())?;
        let authority = &raw[scheme_end + 3..];
        let authority_end = authority.find(['/', '?', '#']).unwrap_or(authority.len());
        if authority[..authority_end].contains('@') {
            return Err("Review link must not include credentials".to_string());
        }

        let url = Url::parse(raw).map_err(|_| "Review link is not a valid URL".to_string())?;
        if url.scheme() != "http" {
            return Err("Review link must use http on a loopback address".to_string());
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err("Review link must not include credentials".to_string());
        }
        let loopback = match url.host() {
            Some(Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
            Some(Host::Ipv4(ip)) => ip.is_loopback(),
            Some(Host::Ipv6(ip)) => ip.is_loopback(),
            None => false,
        };
        if !loopback {
            return Err("Review link must point to a loopback address".to_string());
        }
        if url.port() == Some(0) {
            return Err("Review link must use a valid port".to_string());
        }
        if url.path() != "/" {
            return Err("Review link must point to the service root".to_string());
        }

        // Pin name-based loopback hosts to resolved loopback addresses so a
        // resolver answer cannot redirect credentials to another local process.
        let pinned = match url.host() {
            Some(Host::Domain(domain)) => {
                let domain = domain.to_string();
                let port = url.port().unwrap_or(80);
                use std::net::ToSocketAddrs;
                let addrs: Vec<std::net::SocketAddr> = (domain.as_str(), port)
                    .to_socket_addrs()
                    .map_err(|_| "Review link host could not be resolved".to_string())?
                    .collect();
                if addrs.is_empty() || !addrs.iter().all(|a| a.ip().is_loopback()) {
                    return Err("Review link must point to a loopback address".to_string());
                }
                Some((domain, addrs))
            }
            _ => None,
        };

        let mut token_raw = None;
        let mut session = None;
        let mut turn_id = None;
        let mut worktree = None;
        let mut source_raw = None;
        let mut base = None;
        let target: Option<String> = None; // URL target is ignored, like the browser.
        let mut seen = HashSet::new();
        for (key, value) in url.query_pairs() {
            let key_name = key.as_ref();
            let known = matches!(
                key_name,
                "token" | "session" | "turnId" | "worktree" | "source" | "base"
            );
            if !known {
                continue;
            }
            if !seen.insert(key_name.to_string()) {
                return Err("Review link repeats a parameter".to_string());
            }
            let value = value.into_owned();
            let value = if value.is_empty() { None } else { Some(value) };
            match key_name {
                "token" => token_raw = value,
                "session" => session = value,
                "turnId" => turn_id = value,
                "worktree" => worktree = value,
                "source" => source_raw = value,
                "base" => base = value,
                _ => {}
            }
        }

        let requested_source = match source_raw.as_deref() {
            None => None,
            Some("worktree") => Some(DiffSource::Worktree),
            Some("commit") => Some(DiffSource::Commit),
            Some("branch") => Some(DiffSource::Branch),
            Some("turn") => Some(DiffSource::Turn),
            Some(_) => return Err("Review link has an unknown diff source".to_string()),
        };
        let token = match token_raw {
            Some(value) => validate_secret(&value, "token")?,
            None => None,
        };

        let mut review_raw = None;
        if let Some(fragment) = url.fragment() {
            let mut seen_review = false;
            for (key, value) in url::form_urlencoded::parse(fragment.as_bytes()) {
                if key == "review" {
                    if seen_review {
                        return Err("Review link repeats a parameter".to_string());
                    }
                    seen_review = true;
                    let value = value.into_owned();
                    if !value.is_empty() {
                        review_raw = Some(value);
                    }
                }
            }
        }
        let is_pi = session.as_deref().is_some_and(|s| s.starts_with("pi:"));
        let review = if is_pi {
            match review_raw {
                Some(value) => validate_secret(&value, "review token")?,
                None => None,
            }
        } else {
            None
        };

        let mut origin = url;
        origin.set_query(None);
        origin.set_fragment(None);
        origin.set_path("/");

        let mut client_builder = Client::builder();
        if let Some((domain, addrs)) = &pinned {
            client_builder = client_builder.resolve_to_addrs(domain, addrs);
        }
        let client = client_builder
            .redirect(Policy::none())
            .no_proxy()
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            .build()
            .map_err(|_| "Could not initialize the review connection".to_string())?;

        Ok(Self {
            origin,
            client,
            token,
            review,
            session,
            worktree,
            requested_source,
            turn_id,
            base,
            target,
        })
    }

    /// List the repository's registered git worktrees (`GET /api/worktrees`).
    pub fn worktrees(&self) -> Result<WorktreesResponse, String> {
        decode(&self.get("/api/worktrees", None)?)
    }

    /// The review worktree selected by the link, if any.
    pub fn selected_worktree(&self) -> Option<&str> {
        self.worktree.as_deref()
    }

    /// A copy of this connection pointed at another review worktree.
    ///
    /// Mirrors the browser's worktree switch: authentication (token and Pi
    /// review token), the pinned loopback origin and the pinned session are
    /// carried over, the diff source resets to the worktree, and the turn, base
    /// and target selections are dropped. `self` is never mutated, so the
    /// previous review stays intact. An empty path switches back to the
    /// original worktree.
    pub fn with_worktree(&self, worktree: Option<&str>) -> Self {
        Self {
            origin: self.origin.clone(),
            client: self.client.clone(),
            token: self.token.clone(),
            review: self.review.clone(),
            session: self.session.clone(),
            worktree: worktree.filter(|path| !path.is_empty()).map(str::to_string),
            requested_source: Some(DiffSource::Worktree),
            turn_id: None,
            base: None,
            target: None,
        }
    }

    /// Load the bootstrap snapshot and the selected read-only diff.
    ///
    /// Pi-scoped links fail closed when the Pi session is not authorized, when
    /// an explicitly requested turn is missing or not ready, or when a Pi turn
    /// belongs to another session. A link that selects a linked worktree never
    /// loads agent turns: an explicitly requested turn is refused and turn
    /// selection is never automatic.
    pub fn load(&self) -> Result<(BootstrapResponse, DiffResponse), String> {
        let bootstrap: BootstrapResponse = decode(&self.get("/api/bootstrap", None)?)?;
        let selection = self.select(&bootstrap)?;
        let diff = self.load_diff(
            selection.source,
            selection.target.as_deref(),
            selection.base.as_deref(),
            selection.turn_id.as_deref(),
        )?;
        Ok((bootstrap, diff))
    }

    /// Search branches, tags and recent commits for the comparison picker.
    pub fn refs(&self, query: &str) -> Result<RefsResponse, String> {
        let mut serializer = url::form_urlencoded::Serializer::new(String::new());
        if !query.is_empty() {
            serializer.append_pair("q", query);
        }
        decode(&self.get("/api/refs", Some(serializer.finish()))?)
    }

    /// Load one explicitly chosen comparison (picker or turn timeline).
    /// The link's worktree selection is retained; the returned source must
    /// match the request.
    pub fn load_diff(
        &self,
        source: DiffSource,
        target: Option<&str>,
        base: Option<&str>,
        turn_id: Option<&str>,
    ) -> Result<DiffResponse, String> {
        if source == DiffSource::Turn && turn_id.is_none() {
            return Err("Choose a turn to view".to_string());
        }
        let selection = Selection {
            source,
            turn_id: turn_id.map(str::to_string),
            worktree: self.worktree.clone(),
            target: target.map(str::to_string),
            base: base.map(str::to_string),
        };
        let diff: DiffResponse = decode(&self.get("/api/diff", Some(selection.query()))?)?;
        if diff.source != source {
            return Err("Review service returned an unexpected comparison".to_string());
        }
        Ok(diff)
    }

    fn get(&self, path: &str, query: Option<String>) -> Result<Vec<u8>, String> {
        let mut url = self.origin.clone();
        url.set_path(path);
        url.set_query(query.as_deref());

        let mut request = self.client.get(url);
        if let Some(token) = &self.token {
            request = request.header("X-Diff-Tool-Token", token.as_str());
        }
        if self
            .session
            .as_deref()
            .is_some_and(|s| s.starts_with("pi:"))
            && let Some(review) = &self.review
        {
            request = request.header("X-Diff-Tool-Review", review.as_str());
        }
        let response = request.send().map_err(|error| {
            if error.is_timeout() {
                "Review service timed out".to_string()
            } else if error.is_redirect() {
                "Review service returned an unexpected redirect".to_string()
            } else {
                "Could not reach the review service".to_string()
            }
        })?;
        let status = response.status();
        let body = read_bounded(response)?;
        if !status.is_success() {
            return Err(self.http_error(status.as_u16(), &body));
        }
        Ok(body)
    }

    fn http_error(&self, status: u16, body: &[u8]) -> String {
        if (300..400).contains(&status) {
            return "Review service returned an unexpected redirect".to_string();
        }
        if let Ok(error) = serde_json::from_slice::<ErrorResponse>(body) {
            let message = self.redact(&error.error);
            if !message.is_empty() {
                return message;
            }
        }
        format!("Review service request failed (HTTP {status})")
    }

    fn redact(&self, message: &str) -> String {
        let mut text: String = message
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        for secret in [self.token.as_deref(), self.review.as_deref()]
            .into_iter()
            .flatten()
        {
            text = text.replace(secret, "[redacted]");
            let encoded: String = url::form_urlencoded::byte_serialize(secret.as_bytes()).collect();
            if encoded != secret {
                text = text.replace(&encoded, "[redacted]");
            }
        }
        // Service errors can echo the request URL; never surface the local origin.
        if let Some(host) = self.origin.host_str() {
            text = text.replace(host, "[redacted]");
        }
        // Drop any URL entirely: encoded secrets can hide inside one.
        let mut cleaned = String::with_capacity(text.len());
        let mut rest = text.as_str();
        while let Some(start) = ["http://", "https://"]
            .iter()
            .filter_map(|p| rest.find(p))
            .min()
        {
            cleaned.push_str(&rest[..start]);
            rest = &rest[start..];
            let end = rest.find(|c: char| c.is_whitespace()).unwrap_or(rest.len());
            cleaned.push_str("[url]");
            rest = &rest[end..];
        }
        cleaned.push_str(rest);
        let text = cleaned;
        text.chars().take(200).collect()
    }

    /// True when the link selects a linked worktree instead of the repository
    /// root. Mirrors `reviewTree` on the service: an explicit `worktree` value
    /// that differs from the repository path selects a linked tree, where agent
    /// turns are unavailable. Comparison is exact, like the browser's
    /// `tree.path === worktree` check.
    fn linked_worktree(&self, bootstrap: &BootstrapResponse) -> bool {
        self.worktree
            .as_deref()
            .is_some_and(|worktree| worktree != bootstrap.repo.path)
    }

    /// Sessions this connection may expose in the session control.
    ///
    /// Non-Pi sessions come from the bootstrap snapshot as-is. Pi sessions are
    /// fail-closed: only the session pinned by the review link can be exposed,
    /// matching `turn_accessible`. This keeps an unpinned connection (or one
    /// pinned to another Pi session) from surfacing an inaccessible Pi session.
    pub fn sessions<'a>(&self, bootstrap: &'a BootstrapResponse) -> Vec<&'a Session> {
        bootstrap
            .sessions
            .iter()
            .filter(|session| self.session_accessible(session, bootstrap))
            .collect()
    }

    fn session_accessible(&self, session: &Session, bootstrap: &BootstrapResponse) -> bool {
        if !session.id.starts_with("pi:") {
            return true;
        }
        self.session.as_deref() == Some(session.id.as_str())
            && bootstrap.sessions.iter().any(|s| s.id == session.id)
    }

    /// Default session selection for a loaded bootstrap, matching the browser
    /// (`client/src/App.tsx`): no permitted session selects local captures,
    /// one selects that session, several start unselected, a requested ready
    /// turn selects its session when accessible, and a pinned link session
    /// overrides the default (or falls back to local captures when unavailable).
    pub fn default_session(&self, bootstrap: &BootstrapResponse) -> SelectedSession {
        let permitted = self.sessions(bootstrap);
        let mut selected = match permitted.len() {
            0 => SelectedSession::Manual,
            1 => SelectedSession::Session(permitted[0].id.clone()),
            _ => SelectedSession::Unselected,
        };
        if let Some(requested_id) = &self.turn_id
            && let Some(turn) = bootstrap.turns.iter().find(|turn| {
                &turn.id == requested_id
                    && turn.status == TurnStatus::Ready
                    && self.turn_accessible(turn, bootstrap)
            })
        {
            if permitted
                .iter()
                .any(|session| session.id == turn.session_id)
            {
                selected = SelectedSession::Session(turn.session_id.clone());
            } else if turn.session_id != "local" {
                selected = SelectedSession::Unselected;
            }
        }
        if let Some(pinned) = &self.session {
            if permitted.iter().any(|session| &session.id == pinned) {
                selected = SelectedSession::Session(pinned.clone());
            } else {
                selected = SelectedSession::Manual;
            }
        }
        selected
    }

    /// Ready turns visible to the given selected session, mirroring the
    /// browser's turn dropdown (`None` = no session chosen). Only turns the
    /// service exposes and this connection may access are listed; a linked
    /// worktree lists no turns at all. Pi turns require the pinned session, so
    /// an unpinned connection never gains access to them.
    pub fn timeline<'a>(
        &self,
        bootstrap: &'a BootstrapResponse,
        session: Option<&str>,
    ) -> Vec<&'a Turn> {
        self.scoped_timeline(bootstrap, session, false)
    }

    /// Selected-session timeline including both ready and capturing turns.
    ///
    /// This applies the same exposure, linked-worktree and pinned-Pi rules as
    /// `timeline`, but keeps capturing turns so the UI can show capture status
    /// without iterating the raw bootstrap snapshot.
    pub fn session_timeline<'a>(
        &self,
        bootstrap: &'a BootstrapResponse,
        session: Option<&str>,
    ) -> Vec<&'a Turn> {
        self.scoped_timeline(bootstrap, session, true)
    }

    fn scoped_timeline<'a>(
        &self,
        bootstrap: &'a BootstrapResponse,
        session: Option<&str>,
        include_capturing: bool,
    ) -> Vec<&'a Turn> {
        if self.linked_worktree(bootstrap) {
            return Vec::new();
        }
        bootstrap
            .turns
            .iter()
            .filter(|turn| {
                let status_visible = turn.status == TurnStatus::Ready
                    || (include_capturing && turn.status == TurnStatus::Capturing);
                status_visible
                    && self.turn_accessible(turn, bootstrap)
                    && session.is_none_or(|id| turn.session_id == id || turn.session_id == "local")
            })
            .collect()
    }

    /// Ready turns for the pinned Pi session, including local captures.
    /// When the pinned session is not connected the browser falls back to the
    /// manual target, so only local captures are listed.
    pub fn pinned_timeline<'a>(&self, bootstrap: &'a BootstrapResponse) -> Vec<&'a Turn> {
        let pinned = self
            .session
            .as_deref()
            .filter(|session| session.starts_with("pi:"))
            .filter(|session| bootstrap.sessions.iter().any(|s| s.id == *session));
        self.timeline(bootstrap, pinned.or(Some("local")))
    }

    fn select(&self, bootstrap: &BootstrapResponse) -> Result<Selection, String> {
        let sessions = &bootstrap.sessions;
        if let Some(session) = &self.session
            && session.starts_with("pi:")
            && !sessions.iter().any(|s| &s.id == session)
        {
            return Err("This Pi session is unavailable; reopen the link from Pi".to_string());
        }

        if let Some(source) = self.requested_source
            && source != DiffSource::Turn
        {
            return Ok(Selection {
                source,
                turn_id: None,
                worktree: self.worktree.clone(),
                target: self.target.clone(),
                base: self.base.clone(),
            });
        }

        if self.linked_worktree(bootstrap)
            && (self.requested_source == Some(DiffSource::Turn) || self.turn_id.is_some())
        {
            return Err("Agent turns belong to the original worktree".to_string());
        }
        if self.linked_worktree(bootstrap) {
            return Ok(Selection {
                source: DiffSource::Worktree,
                turn_id: None,
                worktree: self.worktree.clone(),
                target: None,
                base: None,
            });
        }

        let requested_turn = match &self.turn_id {
            Some(id) => {
                let turn = bootstrap
                    .turns
                    .iter()
                    .find(|turn| &turn.id == id)
                    .ok_or_else(|| "The requested turn is unavailable".to_string())?;
                if turn.status != TurnStatus::Ready {
                    return Err("The requested turn is not ready".to_string());
                }
                if !self.turn_accessible(turn, bootstrap) {
                    return Err("The requested turn is unavailable".to_string());
                }
                Some(turn)
            }
            None => None,
        };

        let selected = self.default_session(bootstrap);

        let turn = match requested_turn {
            Some(turn) => Some(turn),
            None => auto_turn(bootstrap, &selected, self),
        };
        match turn {
            Some(turn) => Ok(Selection {
                source: DiffSource::Turn,
                turn_id: Some(turn.id.clone()),
                worktree: self.worktree.clone(),
                target: None,
                base: None,
            }),
            None if self.requested_source == Some(DiffSource::Turn) => {
                Err("No ready turn is available for this session".to_string())
            }
            None => Ok(Selection {
                source: DiffSource::Worktree,
                turn_id: None,
                worktree: self.worktree.clone(),
                target: None,
                base: None,
            }),
        }
    }

    fn turn_accessible(&self, turn: &Turn, bootstrap: &BootstrapResponse) -> bool {
        if !turn.session_id.starts_with("pi:") {
            return true;
        }
        self.session.as_deref() == Some(turn.session_id.as_str())
            && bootstrap.sessions.iter().any(|s| s.id == turn.session_id)
    }
}

/// Session scope used by the review timeline, matching the browser's three
/// states: a concrete session, manual/local captures, or no session chosen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectedSession {
    Session(String),
    Manual,
    Unselected,
}

impl SelectedSession {
    /// Argument to pass to `Connection::timeline` / `session_timeline`.
    /// Manual selection behaves like the local session; unselected lists every
    /// accessible turn, like the browser before a session is chosen.
    pub fn scope(&self) -> Option<&str> {
        match self {
            Self::Session(id) => Some(id),
            Self::Manual => Some("local"),
            Self::Unselected => None,
        }
    }
}

fn auto_turn<'a>(
    bootstrap: &'a BootstrapResponse,
    selected: &SelectedSession,
    connection: &Connection,
) -> Option<&'a Turn> {
    bootstrap.turns.iter().find(|turn| {
        if turn.status != TurnStatus::Ready || !connection.turn_accessible(turn, bootstrap) {
            return false;
        }
        if bootstrap.sessions.is_empty() {
            return true;
        }
        match selected {
            SelectedSession::Session(id) => turn.session_id == *id || turn.session_id == "local",
            SelectedSession::Manual => turn.session_id == "local",
            SelectedSession::Unselected => false,
        }
    })
}

struct Selection {
    source: DiffSource,
    turn_id: Option<String>,
    worktree: Option<String>,
    target: Option<String>,
    base: Option<String>,
}

impl Selection {
    fn query(&self) -> String {
        let mut serializer = url::form_urlencoded::Serializer::new(String::new());
        let source = match self.source {
            DiffSource::Worktree => "worktree",
            DiffSource::Commit => "commit",
            DiffSource::Branch => "branch",
            DiffSource::Turn => "turn",
        };
        serializer.append_pair("source", source);
        if let Some(worktree) = &self.worktree {
            serializer.append_pair("worktree", worktree);
        }
        if let Some(target) = &self.target {
            serializer.append_pair("target", target);
        }
        if let Some(base) = &self.base {
            serializer.append_pair("base", base);
        }
        if let Some(turn_id) = &self.turn_id {
            serializer.append_pair("turnId", turn_id);
        }
        serializer.finish()
    }
}

fn validate_secret(value: &str, label: &str) -> Result<Option<String>, String> {
    if value.is_empty() {
        return Ok(None);
    }
    let valid = value.bytes().all(|byte| (0x21..=0x7e).contains(&byte))
        && HeaderValue::from_str(value).is_ok();
    if !valid {
        return Err(format!("Review link contains an invalid {label}"));
    }
    Ok(Some(value.to_string()))
}

fn decode<T: DeserializeOwned>(body: &[u8]) -> Result<T, String> {
    serde_json::from_slice(body)
        .map_err(|_| "Review service returned an invalid response".to_string())
}

fn read_bounded(response: Response) -> Result<Vec<u8>, String> {
    if let Some(length) = response.content_length()
        && length > MAX_BODY_BYTES as u64
    {
        return Err("Review service response is too large".to_string());
    }
    let mut body = Vec::new();
    response
        .take(MAX_BODY_BYTES as u64 + 1)
        .read_to_end(&mut body)
        .map_err(|error| {
            if matches!(
                error.kind(),
                std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
            ) {
                "Review service timed out".to_string()
            } else {
                "Could not read the review response".to_string()
            }
        })?;
    if body.len() > MAX_BODY_BYTES {
        return Err("Review service response is too large".to_string());
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{DiffSummary, RepoInfo, Session};
    use std::collections::{HashMap, VecDeque};
    use std::io::Write;
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};
    use std::thread::{self, JoinHandle};
    use std::time::Instant;

    fn assert_send<T: Send>() {}

    trait ToJson {
        fn to_json(&self) -> String;
    }

    impl ToJson for BootstrapResponse {
        fn to_json(&self) -> String {
            serde_json::to_string(self).expect("bootstrap JSON")
        }
    }

    #[test]
    fn connection_is_send() {
        assert_send::<Connection>();
    }

    #[test]
    fn rejects_malformed_and_unsafe_links() {
        let malformed = [
            "",
            "   ",
            "127.0.0.1:3000",
            "not a link",
            "http://127.0.0.1:3000/\n?token=value",
            "ftp://127.0.0.1:3000/",
            "https://127.0.0.1:3000/",
            "file:///etc/passwd",
            "http://example.com:3000/",
            "http://192.168.1.20:3000/",
            "http://0.0.0.0:3000/",
            "http://[::ffff:127.0.0.1]:3000/",
            "http://127.0.0.1:99999/",
            "http://127.0.0.1:0/",
            "http://user@127.0.0.1:3000/",
            "http://user:pass@127.0.0.1:3000/",
            "http://@127.0.0.1:3000/",
            "http://127.0.0.1:3000/api/bootstrap",
            "http://127.0.0.1:3000/review?source=worktree",
            "http://127.0.0.1:3000/?token=a&token=b",
            "http://127.0.0.1:3000/?source=unknown",
            "http://127.0.0.1:3000/?token=bad%0Avalue",
            "http://127.0.0.1:3000/?session=pi:abc#review=a&review=b",
        ];
        for raw in malformed {
            assert!(
                Connection::parse(raw).is_err(),
                "expected rejection for {raw:?}"
            );
        }
    }

    #[test]
    fn accepts_loopback_links_with_ports_and_fragments() {
        let links = [
            "http://127.0.0.1:3000/?token=secret&source=worktree",
            "http://localhost:43123",
            "http://[::1]:3000/?session=pi:0123456789abcdef0123456789abcdef#review=abcd",
            "http://127.0.0.1/",
            "http://127.0.0.1:3000/?token=secret#ignored=value",
        ];
        for raw in links {
            assert!(
                Connection::parse(raw).is_ok(),
                "expected acceptance for {raw:?}"
            );
        }
    }

    #[test]
    fn forwards_headers_and_selection_without_leaking_secrets() {
        let server = FakeServer::start(vec![
            json_response(200, &bootstrap(vec![], vec![])),
            json_response(200, &diff(DiffSource::Worktree)),
        ]);
        let link = format!(
            "{}?token=super-secret-token&source=worktree&worktree=%2Ftmp%2Fwork%20tree&base=main&target=ignored",
            server.url
        );
        let connection = Connection::parse(&link).expect("valid link");
        let (_bootstrap, loaded) = connection.load().expect("load succeeds");
        assert_eq!(loaded.source, DiffSource::Worktree);
        let requests = server.finish();

        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].target, "/api/bootstrap");
        assert_eq!(
            requests[0].header("x-diff-tool-token"),
            Some("super-secret-token")
        );
        assert_eq!(requests[0].header("x-diff-tool-review"), None);
        assert!(!requests[0].target.contains("super-secret-token"));
        assert_eq!(
            requests[1].target,
            "/api/diff?source=worktree&worktree=%2Ftmp%2Fwork+tree&base=main"
        );
        assert_eq!(
            requests[1].header("x-diff-tool-token"),
            Some("super-secret-token")
        );
        assert!(!requests[1].target.contains("token="));
    }

    #[test]
    fn maps_pi_review_header_and_turn_selection() {
        let pi = "pi:0123456789abcdef0123456789abcdef";
        let turn = ready_turn("turn-1", pi);
        let server = FakeServer::start(vec![
            json_response(200, &bootstrap(vec![turn], vec![session(pi)])),
            json_response(200, &diff_for(DiffSource::Turn, "turn-1")),
        ]);
        let link = format!(
            "{}?token=user-token&session={pi}&source=turn&turnId=turn-1&base=ignored&target=ignored#review=abcdef0123456789",
            server.url
        );
        let connection = Connection::parse(&link).expect("valid Pi link");
        let (_, loaded) = connection.load().expect("Pi load succeeds");
        assert_eq!(loaded.source, DiffSource::Turn);
        let requests = server.finish();

        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].header("x-diff-tool-token"), Some("user-token"));
        assert_eq!(
            requests[0].header("x-diff-tool-review"),
            Some("abcdef0123456789")
        );
        assert_eq!(requests[1].target, "/api/diff?source=turn&turnId=turn-1");
        assert_eq!(
            requests[1].header("x-diff-tool-review"),
            Some("abcdef0123456789")
        );
    }

    #[test]
    fn denies_wrong_pi_session_without_requesting_diff() {
        let pi = "pi:0123456789abcdef0123456789abcdef";
        let other = "pi:ffffffffffffffffffffffffffffffff";
        let server = FakeServer::start(vec![json_response(200, &bootstrap(vec![], vec![]))]);
        // A connection closed before sending headers must not consume the bootstrap response.
        let address = server
            .url
            .trim_start_matches("http://")
            .trim_end_matches('/');
        drop(std::net::TcpStream::connect(address).unwrap());
        let link = format!(
            "{}?session={pi}&source=worktree#review=deadbeef",
            server.url
        );
        let connection = Connection::parse(&link).expect("link parses");
        assert_eq!(
            connection.load().unwrap_err(),
            "This Pi session is unavailable; reopen the link from Pi"
        );
        let requests = server.finish();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].target, "/api/bootstrap");

        let server = FakeServer::start(vec![json_response(
            200,
            &bootstrap(vec![ready_turn("foreign", other)], vec![session(other)]),
        )]);
        let link = format!(
            "{}?session={pi}&source=turn&turnId=foreign#review=deadbeef",
            server.url
        );
        let connection = Connection::parse(&link).expect("link parses");
        assert!(connection.load().is_err());
        let requests = server.finish();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].target, "/api/bootstrap");
    }

    #[test]
    fn denies_unready_or_unknown_turn_without_requesting_diff() {
        let mut pending = ready_turn("turn-1", "local");
        pending.status = TurnStatus::Capturing;
        let server = FakeServer::start(vec![json_response(200, &bootstrap(vec![pending], vec![]))]);
        let link = format!("{}?source=turn&turnId=turn-1", server.url);
        let connection = Connection::parse(&link).expect("link parses");
        assert!(connection.load().is_err());
        assert_eq!(server.finish().len(), 1);

        let server = FakeServer::start(vec![json_response(
            200,
            &bootstrap(vec![ready_turn("turn-1", "local")], vec![]),
        )]);
        let link = format!("{}?source=turn&turnId=missing", server.url);
        let connection = Connection::parse(&link).expect("link parses");
        assert!(connection.load().is_err());
        assert_eq!(server.finish().len(), 1);
    }

    #[test]
    fn auto_selects_latest_ready_turn_for_single_session() {
        let pi = "pi:0123456789abcdef0123456789abcdef";
        let server = FakeServer::start(vec![
            json_response(
                200,
                &bootstrap(
                    // Server orders turns newest-first; browser picks the first match.
                    vec![ready_turn("latest", pi), ready_turn("older", "local")],
                    vec![session(pi)],
                ),
            ),
            json_response(200, &diff_for(DiffSource::Turn, "latest")),
        ]);
        let link = format!("{}?session={pi}#review=abcdef", server.url);
        let connection = Connection::parse(&link).expect("link parses");
        let (_, loaded) = connection.load().expect("auto turn load");
        assert_eq!(loaded.source, DiffSource::Turn);
        let requests = server.finish();
        assert_eq!(requests[1].target, "/api/diff?source=turn&turnId=latest");
    }

    #[test]
    fn does_not_follow_redirects_and_bounds_responses() {
        let redirect = FakeResponse {
            status: 302,
            reason: "Found",
            body: String::new(),
            content_length: None,
            extra_headers: "Location: http://example.com/\r\n",
        };
        let server = FakeServer::start(vec![redirect]);
        let link = format!("{}?source=worktree", server.url);
        let connection = Connection::parse(&link).expect("link parses");
        let error = connection.load().expect_err("redirect rejected");
        assert!(!error.contains("example.com"));
        assert_eq!(server.finish().len(), 1);

        let oversized = FakeResponse {
            status: 200,
            reason: "OK",
            body: "{}".to_string(),
            content_length: Some(MAX_BODY_BYTES as u64 + 1),
            extra_headers: "",
        };
        let server = FakeServer::start(vec![oversized]);
        let link = format!("{}?source=worktree", server.url);
        let connection = Connection::parse(&link).expect("link parses");
        let error = connection.load().expect_err("oversized response rejected");
        assert!(error.contains("too large"));
        assert_eq!(server.finish().len(), 1);
    }

    #[test]
    fn loads_refs_and_parametrized_diffs() {
        use crate::wire::{RefKind, RefSuggestion};
        let refs = serde_json::to_string(&RefsResponse {
            refs: vec![RefSuggestion {
                name: "feature/x".to_string(),
                kind: RefKind::Branch,
                detail: Some("local branch".to_string()),
            }],
        })
        .unwrap();
        let server = FakeServer::start(vec![
            json_response(200, &refs),
            json_response(200, &diff(DiffSource::Commit)),
        ]);
        let connection = Connection::parse(&format!("{}?source=worktree", server.url)).unwrap();
        let found = connection.refs("feat").expect("refs load");
        assert_eq!(found.refs.len(), 1);
        assert_eq!(found.refs[0].name, "feature/x");
        assert_eq!(found.refs[0].kind, RefKind::Branch);
        let loaded = connection
            .load_diff(DiffSource::Commit, Some("abc1234"), None, None)
            .expect("commit diff loads");
        assert_eq!(loaded.source, DiffSource::Commit);
        let requests = server.finish();
        assert_eq!(requests[0].target, "/api/refs?q=feat");
        assert_eq!(requests[1].target, "/api/diff?source=commit&target=abc1234");
    }

    #[test]
    fn redacts_secrets_from_service_errors() {
        let server = FakeServer::start(vec![json_response(
            403,
            &serde_json::json!({ "error": "Rejected token super-secret-token for http://127.0.0.1/?token=super-secret-token" }).to_string(),
        )]);
        let link = format!("{}?token=super-secret-token&source=worktree", server.url);
        let connection = Connection::parse(&link).expect("link parses");
        let error = connection.load().expect_err("error returned");
        assert!(!error.contains("super-secret-token"));
        assert!(error.contains("[redacted]"));
        assert!(!error.contains("127.0.0.1"));
        assert_eq!(server.finish().len(), 1);
    }

    fn bootstrap_value(turns: Vec<Turn>, sessions: Vec<Session>) -> BootstrapResponse {
        BootstrapResponse {
            repo: RepoInfo {
                name: "repo".to_string(),
                path: "/tmp/repo".to_string(),
                branch: "main".to_string(),
                head: None,
            },
            turns,
            sessions,
            herdr_available: false,
        }
    }

    #[test]
    fn lists_worktrees_with_bounded_authenticated_get() {
        let body = serde_json::to_string(&WorktreesResponse {
            worktrees: vec![
                crate::wire::Worktree {
                    path: "/tmp/repo".to_string(),
                    name: "repo".to_string(),
                    branch: "main".to_string(),
                    current: true,
                    changes: Some(3),
                },
                crate::wire::Worktree {
                    path: "/tmp/linked".to_string(),
                    name: "linked".to_string(),
                    branch: "agent/task".to_string(),
                    current: false,
                    changes: None,
                },
            ],
        })
        .unwrap();
        let server = FakeServer::start(vec![json_response(200, &body)]);
        let connection = Connection::parse(&format!("{}?token=secret-token", server.url)).unwrap();
        let found = connection.worktrees().expect("worktrees load");
        assert_eq!(found.worktrees.len(), 2);
        assert_eq!(found.worktrees[0].branch, "main");
        assert_eq!(found.worktrees[0].changes, Some(3));
        assert_eq!(found.worktrees[1].changes, None);
        let requests = server.finish();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].target, "/api/worktrees");
        assert_eq!(
            requests[0].header("x-diff-tool-token"),
            Some("secret-token")
        );
    }

    #[test]
    fn switches_worktree_in_query_without_touching_the_original() {
        let server = FakeServer::start(vec![
            json_response(200, &bootstrap_value(vec![], vec![]).to_json()),
            json_response(200, &diff(DiffSource::Worktree)),
        ]);
        let link = format!(
            "{}?token=switch-token&source=turn&turnId=turn-1&worktree=%2Ftmp%2Frepo",
            server.url
        );
        let connection = Connection::parse(&link).expect("valid link");
        assert_eq!(connection.selected_worktree(), Some("/tmp/repo"));

        let switched = connection.with_worktree(Some("/tmp/work tree"));
        assert_eq!(switched.selected_worktree(), Some("/tmp/work tree"));
        assert_eq!(connection.selected_worktree(), Some("/tmp/repo"));
        let (_, loaded) = switched.load().expect("switched load");
        assert_eq!(loaded.source, DiffSource::Worktree);
        let requests = server.finish();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].target, "/api/bootstrap");
        assert_eq!(
            requests[0].header("x-diff-tool-token"),
            Some("switch-token")
        );
        assert_eq!(
            requests[1].target,
            "/api/diff?source=worktree&worktree=%2Ftmp%2Fwork+tree"
        );
        assert!(!requests[1].target.contains("turnId"));

        let back = switched.with_worktree(Some(""));
        assert_eq!(back.selected_worktree(), None);
    }

    #[test]
    fn rejects_turns_on_linked_worktrees_fail_closed() {
        let pi = "pi:0123456789abcdef0123456789abcdef";
        let bootstrap = bootstrap_value(vec![ready_turn("turn-1", pi)], vec![session(pi)]);

        // Explicit turn on a linked worktree is refused without a diff request.
        let server = FakeServer::start(vec![json_response(200, &bootstrap.to_json())]);
        let link = format!(
            "{}?session={pi}&source=turn&turnId=turn-1&worktree=%2Ftmp%2Flinked#review=abcdef0123456789",
            server.url
        );
        let connection = Connection::parse(&link).expect("link parses");
        let error = connection.load().expect_err("linked turn refused");
        assert!(error.contains("original worktree"));
        assert_eq!(server.finish().len(), 1);

        // Automatic selection on initial load falls back to the worktree diff.
        let server = FakeServer::start(vec![
            json_response(200, &bootstrap.to_json()),
            json_response(200, &diff(DiffSource::Worktree)),
        ]);
        let link = format!(
            "{}?session={pi}&worktree=%2Ftmp%2Flinked#review=abcdef0123456789",
            server.url
        );
        let connection = Connection::parse(&link).expect("link parses");
        let (_, loaded) = connection.load().expect("linked worktree load");
        assert_eq!(loaded.source, DiffSource::Worktree);
        let requests = server.finish();
        assert_eq!(requests.len(), 2);
        assert_eq!(
            requests[1].target,
            "/api/diff?source=worktree&worktree=%2Ftmp%2Flinked"
        );
        assert_eq!(connection.pinned_timeline(&bootstrap).len(), 0);

        // A worktree parameter equal to the repository path is not linked.
        let server = FakeServer::start(vec![
            json_response(200, &bootstrap.to_json()),
            json_response(200, &diff_for(DiffSource::Turn, "turn-1")),
        ]);
        let link = format!(
            "{}?session={pi}&source=turn&turnId=turn-1&worktree=%2Ftmp%2Frepo#review=abcdef0123456789",
            server.url
        );
        let connection = Connection::parse(&link).expect("link parses");
        let (_, loaded) = connection
            .load()
            .expect("original worktree turns stay allowed");
        assert_eq!(loaded.source, DiffSource::Turn);
        assert_eq!(server.finish().len(), 2);
    }

    #[test]
    fn scopes_timeline_to_the_selected_session() {
        let pi = "pi:0123456789abcdef0123456789abcdef";
        // The other session is a herdr session, whose turns stay accessible to
        // any connection, unlike Pi turns.
        let other = "herdr:ffffffffffffffffffffffffffffffff";
        let mut capturing = ready_turn("capturing", "local");
        capturing.status = TurnStatus::Capturing;
        let bootstrap = bootstrap_value(
            vec![
                ready_turn("pi-turn", pi),
                ready_turn("other-turn", other),
                ready_turn("local-turn", "local"),
                capturing,
            ],
            vec![session(pi), session(other)],
        );

        let unpinned = Connection::parse("http://127.0.0.1:3000/?source=worktree").unwrap();
        fn ids<'a>(turns: &[&'a Turn]) -> Vec<&'a str> {
            turns.iter().map(|turn| turn.id.as_str()).collect()
        }

        // Unpinned: Pi turns stay inaccessible; unselected lists all accessible
        // ready turns, like the browser dropdown before a session is chosen.
        assert_eq!(
            ids(&unpinned.timeline(&bootstrap, None)),
            vec!["other-turn", "local-turn"]
        );
        assert_eq!(
            ids(&unpinned.pinned_timeline(&bootstrap)),
            vec!["local-turn"]
        );

        let link = format!("http://127.0.0.1:3000/?session={pi}#review=abcdef0123456789");
        let pinned = Connection::parse(&link).unwrap();
        assert_eq!(
            ids(&pinned.timeline(&bootstrap, Some(pi))),
            vec!["pi-turn", "local-turn"]
        );
        assert_eq!(
            ids(&pinned.timeline(&bootstrap, Some(other))),
            vec!["other-turn", "local-turn"]
        );
        assert_eq!(
            ids(&pinned.timeline(&bootstrap, Some("local"))),
            vec!["local-turn"]
        );
        assert_eq!(
            ids(&pinned.pinned_timeline(&bootstrap)),
            vec!["pi-turn", "local-turn"]
        );

        // A pinned session that is no longer connected falls back to local only.
        let empty = bootstrap_value(
            vec![ready_turn("pi-turn", pi), ready_turn("other-turn", other)],
            vec![],
        );
        let none: Vec<&str> = Vec::new();
        assert_eq!(ids(&pinned.pinned_timeline(&empty)), none);
    }

    #[test]
    fn exposes_permitted_sessions_and_ready_capturing_timeline() {
        let pi = "pi:0123456789abcdef0123456789abcdef";
        let other_pi = "pi:ffffffffffffffffffffffffffffffff";
        let herdr = "herdr:abcdef0123456789abcdef0123456789";
        let mut capturing_local = ready_turn("local-capturing", "local");
        capturing_local.status = TurnStatus::Capturing;
        let mut capturing_herdr = ready_turn("herdr-capturing", herdr);
        capturing_herdr.status = TurnStatus::Capturing;
        let mut capturing_pi = ready_turn("pi-capturing", pi);
        capturing_pi.status = TurnStatus::Capturing;
        let bootstrap = bootstrap_value(
            vec![
                ready_turn("pi-turn", pi),
                ready_turn("other-pi-turn", other_pi),
                capturing_pi,
                ready_turn("herdr-turn", herdr),
                capturing_herdr,
                ready_turn("local-turn", "local"),
                capturing_local,
            ],
            vec![session(other_pi), session(pi), session(herdr)],
        );
        fn ids<'a>(turns: &[&'a Turn]) -> Vec<&'a str> {
            turns.iter().map(|turn| turn.id.as_str()).collect()
        }
        fn session_ids<'a>(sessions: &[&'a Session]) -> Vec<&'a str> {
            sessions.iter().map(|session| session.id.as_str()).collect()
        }

        let unpinned = Connection::parse("http://127.0.0.1:3000/?source=worktree").unwrap();
        assert_eq!(session_ids(&unpinned.sessions(&bootstrap)), vec![herdr]);
        assert_eq!(
            unpinned.default_session(&bootstrap),
            SelectedSession::Session(herdr.to_string())
        );
        assert_eq!(
            ids(&unpinned.timeline(&bootstrap, Some(herdr))),
            vec!["herdr-turn", "local-turn"]
        );
        assert_eq!(
            ids(&unpinned.session_timeline(&bootstrap, Some(herdr))),
            vec![
                "herdr-turn",
                "herdr-capturing",
                "local-turn",
                "local-capturing"
            ]
        );
        // Unselected lists every accessible session turn, never inaccessible Pi.
        assert_eq!(
            ids(&unpinned.session_timeline(&bootstrap, None)),
            vec![
                "herdr-turn",
                "herdr-capturing",
                "local-turn",
                "local-capturing"
            ]
        );

        let linked =
            Connection::parse("http://127.0.0.1:3000/?worktree=%2Ftmp%2Flinked&source=worktree")
                .unwrap();
        assert!(linked.timeline(&bootstrap, None).is_empty());
        assert!(linked.session_timeline(&bootstrap, Some(herdr)).is_empty());

        let pinned = Connection::parse(&format!(
            "http://127.0.0.1:3000/?session={pi}#review=abcdef0123456789"
        ))
        .unwrap();
        // Only the pinned Pi session and non-Pi sessions are exposed.
        assert_eq!(session_ids(&pinned.sessions(&bootstrap)), vec![pi, herdr]);
        assert_eq!(
            pinned.default_session(&bootstrap),
            SelectedSession::Session(pi.to_string())
        );
        assert_eq!(
            ids(&pinned.timeline(&bootstrap, Some(pi))),
            vec!["pi-turn", "local-turn"]
        );
        assert_eq!(
            ids(&pinned.session_timeline(&bootstrap, Some(pi))),
            vec!["pi-turn", "pi-capturing", "local-turn", "local-capturing"]
        );
        // Another Pi session's turns stay inaccessible even on a pinned link.
        assert_eq!(
            ids(&pinned.session_timeline(&bootstrap, Some(other_pi))),
            vec!["local-turn", "local-capturing"]
        );

        // A disconnected pinned session falls back to local captures only.
        let missing = bootstrap_value(
            vec![
                ready_turn("pi-turn", pi),
                ready_turn("herdr-turn", herdr),
                ready_turn("local-turn", "local"),
            ],
            vec![],
        );
        let selected = pinned.default_session(&missing);
        assert_eq!(selected, SelectedSession::Manual);
        assert_eq!(
            ids(&pinned.session_timeline(&missing, selected.scope())),
            vec!["local-turn"]
        );
    }

    #[test]
    fn defaults_session_like_the_browser() {
        let herdr = "herdr:abcdef0123456789abcdef0123456789";
        let second = "herdr:11111111111111111111111111111111";
        let bootstrap = bootstrap_value(
            vec![
                ready_turn("other-turn", second),
                ready_turn("requested-turn", herdr),
                ready_turn("local-turn", "local"),
            ],
            vec![session(herdr), session(second)],
        );
        let plain = Connection::parse("http://127.0.0.1:3000/?source=worktree").unwrap();
        assert_eq!(
            plain.default_session(&bootstrap),
            SelectedSession::Unselected
        );

        let empty = bootstrap_value(vec![], vec![]);
        assert_eq!(plain.default_session(&empty), SelectedSession::Manual);

        let single = bootstrap_value(vec![], vec![session(herdr)]);
        assert_eq!(
            plain.default_session(&single),
            SelectedSession::Session(herdr.to_string())
        );

        let requested =
            Connection::parse("http://127.0.0.1:3000/?source=worktree&turnId=requested-turn")
                .unwrap();
        assert_eq!(
            requested.default_session(&bootstrap),
            SelectedSession::Session(herdr.to_string())
        );

        let local_requested =
            Connection::parse("http://127.0.0.1:3000/?source=worktree&turnId=local-turn").unwrap();
        assert_eq!(
            local_requested.default_session(&bootstrap),
            SelectedSession::Unselected
        );
    }

    struct FakeResponse {
        status: u16,
        reason: &'static str,
        body: String,
        content_length: Option<u64>,
        extra_headers: &'static str,
    }

    fn json_response(status: u16, body: &str) -> FakeResponse {
        FakeResponse {
            status,
            reason: if status == 200 { "OK" } else { "Error" },
            body: body.to_string(),
            content_length: None,
            extra_headers: "",
        }
    }

    fn bootstrap(turns: Vec<Turn>, sessions: Vec<Session>) -> String {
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

    fn diff(source: DiffSource) -> String {
        diff_for(source, "")
    }

    fn diff_for(source: DiffSource, turn_id: &str) -> String {
        serde_json::to_string(&DiffResponse {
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

    fn session(id: &str) -> Session {
        Session {
            id: id.to_string(),
            name: Some("Pi".to_string()),
            status: Some("connected".to_string()),
            cwd: Some("/tmp/repo".to_string()),
        }
    }

    struct Recorded {
        target: String,
        headers: HashMap<String, String>,
    }

    impl Recorded {
        fn header(&self, name: &str) -> Option<&str> {
            self.headers.get(name).map(String::as_str)
        }
    }

    struct FakeServer {
        url: String,
        requests: Arc<Mutex<Vec<Recorded>>>,
        handle: JoinHandle<()>,
    }

    impl FakeServer {
        fn start(responses: Vec<FakeResponse>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").expect("fake listener");
            listener
                .set_nonblocking(true)
                .expect("nonblocking listener");
            let port = listener.local_addr().expect("listener address").port();
            let requests = Arc::new(Mutex::new(Vec::new()));
            let captured = Arc::clone(&requests);
            let handle = thread::spawn(move || {
                let mut queue: VecDeque<FakeResponse> = responses.into();
                let deadline = Instant::now() + Duration::from_secs(5);
                'accept: while !queue.is_empty() && Instant::now() < deadline {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            // BSD sockets can inherit nonblocking mode from the listener.
                            stream
                                .set_nonblocking(false)
                                .expect("blocking request reads");
                            stream
                                .set_read_timeout(Some(Duration::from_secs(2)))
                                .expect("read timeout");
                            let mut raw = Vec::new();
                            let mut chunk = [0u8; 4096];
                            loop {
                                let read = stream.read(&mut chunk).unwrap_or(0);
                                if read == 0 {
                                    continue 'accept;
                                }
                                raw.extend_from_slice(&chunk[..read]);
                                if raw.windows(4).any(|window| window == b"\r\n\r\n") {
                                    break;
                                }
                            }
                            let text = String::from_utf8_lossy(&raw);
                            let mut lines = text.split("\r\n");
                            let target = lines
                                .next()
                                .and_then(|line| line.split(' ').nth(1))
                                .unwrap_or("")
                                .to_string();
                            let mut headers = HashMap::new();
                            for line in lines {
                                if line.is_empty() {
                                    break;
                                }
                                if let Some((name, value)) = line.split_once(':') {
                                    headers.insert(
                                        name.trim().to_ascii_lowercase(),
                                        value.trim().to_string(),
                                    );
                                }
                            }
                            captured
                                .lock()
                                .expect("requests mutex")
                                .push(Recorded { target, headers });
                            let response = queue.pop_front().expect("queued response");
                            let length = response
                                .content_length
                                .unwrap_or(response.body.len() as u64);
                            let _ = write!(
                                stream,
                                "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{}Connection: close\r\n\r\n",
                                response.status, response.reason, length, response.extra_headers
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
            Self {
                url: format!("http://127.0.0.1:{port}/"),
                requests,
                handle,
            }
        }

        fn finish(self) -> Vec<Recorded> {
            self.handle.join().expect("fake server thread");
            let mut requests = self.requests.lock().expect("requests mutex");
            std::mem::take(&mut *requests)
        }
    }
}
