//! HTTP client for the local Diff Tool service.
//!
//! `Connection` accepts a pasted loopback review link, keeps its credentials in
//! private memory, and issues bounded requests against the pinned loopback
//! origin without following redirects, using proxies, or retrying mutations.

use crate::wire::{
    BatchSendResponse, BootstrapResponse, CancelResponse, CreateNoteRequest, DeleteResponse,
    DeliveryPreviewResponse, DiffResponse, DiffSource, ErrorResponse, Note, NoteResponse,
    NotesResponse, RefsResponse, SendBatchRequest, SendNoteRequest, SendResponse, Session,
    StaleSendResponse, Turn, TurnStatus, UpdateNoteRequest, WorktreesResponse,
};
use reqwest::Method;
use reqwest::blocking::{Client, Response};
use reqwest::header::HeaderValue;
use reqwest::redirect::Policy;
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::collections::HashSet;
use std::fmt::Write as _;
use std::io::Read;
use std::time::{Duration, Instant};

/// Cumulative bootstrap and diff costs for one opt-in review measurement.
#[derive(Default, Clone, Copy)]
pub struct LoadTimings {
    pub service: Duration,
    pub transfer: Duration,
    pub decode: Duration,
    pub bytes: usize,
}
use url::{Host, Url};

/// Error message returned by [`Connection`] operations after secret and URL
/// redaction.
pub type ApiError = String;

/// Classify delivery by HTTP status and protocol fields, never by server prose.
#[derive(Debug)]
pub enum SendFailure {
    Denied,
    Stale(ApiError),
    Unconfirmed(ApiError),
}

impl SendFailure {
    fn message(self) -> ApiError {
        match self {
            Self::Denied => "Send denied (HTTP 403)".into(),
            Self::Stale(message) | Self::Unconfirmed(message) => message,
        }
    }
}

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
    pub expanded_context: bool,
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
            expanded_context: false,
            turn_id,
            base,
            target,
        })
    }

    /// Refresh captured turns without reselecting the initial source or recipient.
    pub fn refresh_turns(&self) -> Result<BootstrapResponse, String> {
        self.load_json("/api/bootstrap", None, None)
    }

    /// List the repository's registered git worktrees (`GET /api/worktrees`).
    pub fn worktrees(&self) -> Result<WorktreesResponse, String> {
        decode(&self.get("/api/worktrees", None)?)
    }

    /// The review worktree selected by the link, if any.
    pub fn selected_worktree(&self) -> Option<&str> {
        self.worktree.as_deref()
    }

    /// Token-bearing services may be SSH forwards, not local filesystems.
    pub fn has_service_token(&self) -> bool {
        self.token.is_some()
    }

    /// The session pinned in the review link, if any.
    pub fn pinned_session(&self) -> Option<&str> {
        self.session.as_deref()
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
            expanded_context: self.expanded_context,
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
        self.load_with_timings(None)
    }

    pub fn load_with_timings(
        &self,
        mut timings: Option<&mut LoadTimings>,
    ) -> Result<(BootstrapResponse, DiffResponse), String> {
        let bootstrap = self.load_json("/api/bootstrap", None, timings.as_deref_mut())?;
        let selection = self.select(&bootstrap)?;
        let diff = self
            .load_selection(selection, None, timings)?
            .ok_or_else(|| "Review service returned no comparison".to_string())?;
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
        self.read_diff(source, target, base, turn_id, None)?
            .ok_or_else(|| "Review service returned no comparison".to_string())
    }

    pub fn poll_worktree_diff(
        &self,
        base: Option<&str>,
        revision: &str,
    ) -> Result<Option<DiffResponse>, String> {
        self.read_diff(DiffSource::Worktree, None, base, None, Some(revision))
    }

    fn read_diff(
        &self,
        source: DiffSource,
        target: Option<&str>,
        base: Option<&str>,
        turn_id: Option<&str>,
        known_revision: Option<&str>,
    ) -> Result<Option<DiffResponse>, String> {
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
        self.load_selection(selection, known_revision, None)
    }

    fn load_selection(
        &self,
        selection: Selection,
        known_revision: Option<&str>,
        timings: Option<&mut LoadTimings>,
    ) -> Result<Option<DiffResponse>, String> {
        let mut query = selection.query();
        if self.expanded_context {
            query.push_str("&context=20");
        }
        if let Some(revision) = known_revision {
            query.push('&');
            query.push_str(
                &url::form_urlencoded::Serializer::new(String::new())
                    .append_pair("knownRevision", revision)
                    .finish(),
            );
        }
        let diff: Option<DiffResponse> = self.load_json("/api/diff", Some(query), timings)?;
        if diff
            .as_ref()
            .is_some_and(|diff| diff.source != selection.source)
        {
            return Err("Review service returned an unexpected comparison".to_string());
        }
        Ok(diff)
    }

    fn load_json<T: DeserializeOwned>(
        &self,
        path: &str,
        query: Option<String>,
        timings: Option<&mut LoadTimings>,
    ) -> Result<T, ApiError> {
        let start = timings.as_ref().map(|_| Instant::now());
        let response = self.request(Method::GET, path, query.as_deref(), None)?;
        let headers = start.map(|_| Instant::now());
        let body = self.checked_body(response, &[200])?;
        let received = start.map(|_| Instant::now());
        let result = decode(&body)?;
        if let (Some(t), Some(start), Some(headers), Some(received)) =
            (timings, start, headers, received)
        {
            t.service += headers - start;
            t.transfer += received - headers;
            t.decode += received.elapsed();
            t.bytes += body.len();
        }
        Ok(result)
    }

    /// List visible notes and drafts for one review (`GET /api/notes`).
    pub fn notes(&self, review_id: &str) -> Result<Vec<Note>, ApiError> {
        let mut serializer = url::form_urlencoded::Serializer::new(String::new());
        serializer.append_pair("reviewId", review_id);
        let response: NotesResponse = decode(&self.get("/api/notes", Some(serializer.finish()))?)?;
        Ok(response.notes)
    }

    /// Create an unsent draft note (`POST /api/notes`).
    pub fn create_note(&self, req: &CreateNoteRequest) -> Result<Note, ApiError> {
        let body = self.mutate(Method::POST, "/api/notes", Some(req), &[200, 201])?;
        let response: NoteResponse = decode(&body)?;
        Ok(response.note)
    }

    /// Update an unsent draft's body and/or mode (`PATCH /api/notes/<id>`).
    pub fn update_note(&self, id: &str, req: &UpdateNoteRequest) -> Result<Note, ApiError> {
        let path = note_path(id, "")?;
        let body = self.mutate(Method::PATCH, &path, Some(req), &[200])?;
        let response: NoteResponse = decode(&body)?;
        Ok(response.note)
    }

    /// Delete an unsent draft note (`DELETE /api/notes/<id>`).
    pub fn delete_note(&self, id: &str) -> Result<bool, ApiError> {
        let path = note_path(id, "")?;
        let body = self.mutate::<()>(Method::DELETE, &path, None, &[200])?;
        let response: DeleteResponse = decode(&body)?;
        Ok(response.deleted)
    }

    /// Preview delivery payload, note versions and destination without sending (`POST /api/notes/preview`).
    pub fn preview_delivery(&self, ids: &[String]) -> Result<DeliveryPreviewResponse, ApiError> {
        let req = SendBatchRequest {
            ids: ids.to_vec(),
            ..Default::default()
        };
        let body = self.mutate(Method::POST, "/api/notes/preview", Some(&req), &[200])?;
        decode(&body)
    }

    /// Send one note to its target agent session (`POST /api/notes/<id>/send`).
    pub fn send_note(&self, id: &str) -> Result<SendResponse, ApiError> {
        self.send_note_with_preview(id, &SendNoteRequest::default())
    }

    /// Send one note with optional stale-preview expectations (`POST /api/notes/<id>/send`).
    pub fn send_note_with_preview(
        &self,
        id: &str,
        req: &SendNoteRequest,
    ) -> Result<SendResponse, ApiError> {
        self.try_send_note(id, req).map_err(SendFailure::message)
    }

    pub fn try_send_note(
        &self,
        id: &str,
        req: &SendNoteRequest,
    ) -> Result<SendResponse, SendFailure> {
        let path = note_path(id, "/send").map_err(SendFailure::Unconfirmed)?;
        self.dispatch(&path, req)
    }

    /// Cancel a queued dispatch for a note (`POST /api/notes/<id>/cancel`).
    pub fn cancel_note(&self, id: &str) -> Result<Vec<Option<Note>>, ApiError> {
        let path = note_path(id, "/cancel")?;
        let empty = serde_json::json!({});
        let body = self.mutate(Method::POST, &path, Some(&empty), &[200])?;
        let response: CancelResponse = decode(&body)?;
        Ok(response.notes)
    }

    /// Send multiple notes together as one batch (`POST /api/notes/send-batch`).
    pub fn send_batch(&self, ids: &[String]) -> Result<BatchSendResponse, ApiError> {
        let req = SendBatchRequest {
            ids: ids.to_vec(),
            ..Default::default()
        };
        self.send_batch_with_preview(&req)
    }

    /// Send multiple notes together with optional stale-preview expectations (`POST /api/notes/send-batch`).
    pub fn send_batch_with_preview(
        &self,
        req: &SendBatchRequest,
    ) -> Result<BatchSendResponse, ApiError> {
        self.try_send_batch(req).map_err(SendFailure::message)
    }

    pub fn try_send_batch(&self, req: &SendBatchRequest) -> Result<BatchSendResponse, SendFailure> {
        self.dispatch("/api/notes/send-batch", req)
    }

    fn dispatch<T: DeserializeOwned>(
        &self,
        path: &str,
        req: &impl Serialize,
    ) -> Result<T, SendFailure> {
        let json = serde_json::to_vec(req)
            .map_err(|_| SendFailure::Unconfirmed("Could not encode the review request".into()))?;
        let response = self
            .request(Method::POST, path, None, Some(json))
            .map_err(SendFailure::Unconfirmed)?;
        let status = response.status().as_u16();
        if status == 403 {
            return Err(SendFailure::Denied);
        }
        let body = read_bounded(response).map_err(SendFailure::Unconfirmed)?;
        match status {
            200 => decode(&body).map_err(SendFailure::Unconfirmed),
            409 if serde_json::from_slice::<StaleSendResponse>(&body).is_ok_and(|s| s.stale) => {
                Err(SendFailure::Stale(self.http_error(status, &body)))
            }
            _ => Err(SendFailure::Unconfirmed(self.http_error(status, &body))),
        }
    }

    fn get(&self, path: &str, query: Option<String>) -> Result<Vec<u8>, ApiError> {
        self.send_request(Method::GET, path, query.as_deref(), None, &[200])
    }

    fn mutate<B: Serialize>(
        &self,
        method: Method,
        path: &str,
        body: Option<&B>,
        expected_statuses: &[u16],
    ) -> Result<Vec<u8>, ApiError> {
        let json_body = body
            .map(serde_json::to_vec)
            .transpose()
            .map_err(|_| "Could not encode the review request".to_string())?;
        self.send_request(method, path, None, json_body, expected_statuses)
    }

    fn send_request(
        &self,
        method: Method,
        path: &str,
        query: Option<&str>,
        json_body: Option<Vec<u8>>,
        expected_statuses: &[u16],
    ) -> Result<Vec<u8>, ApiError> {
        let response = self.request(method, path, query, json_body)?;
        self.checked_body(response, expected_statuses)
    }

    fn checked_body(
        &self,
        response: Response,
        expected_statuses: &[u16],
    ) -> Result<Vec<u8>, ApiError> {
        let status = response.status().as_u16();
        let body = read_bounded(response)?;
        if !expected_statuses.contains(&status) {
            return Err(self.http_error(status, &body));
        }
        Ok(body)
    }

    fn request(
        &self,
        method: Method,
        path: &str,
        query: Option<&str>,
        json_body: Option<Vec<u8>>,
    ) -> Result<Response, ApiError> {
        if !path.starts_with('/') || path.contains(['?', '#']) {
            return Err("Invalid request path".to_string());
        }
        let mut url = self.origin.clone();
        url.set_path(path);
        url.set_query(query);

        let is_mutation = !matches!(method, Method::GET | Method::HEAD | Method::OPTIONS);
        let mut request = self.client.request(method, url);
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
        if is_mutation {
            request = request.header("Origin", self.origin.origin().ascii_serialization());
        }
        if let Some(bytes) = json_body {
            request = request
                .header("Content-Type", "application/json")
                .body(bytes);
        }
        request.send().map_err(|error| {
            if error.is_timeout() {
                "Review service timed out".to_string()
            } else if error.is_redirect() {
                "Review service returned an unexpected redirect".to_string()
            } else {
                "Could not reach the review service".to_string()
            }
        })
    }

    fn http_error(&self, status: u16, body: &[u8]) -> String {
        if (300..400).contains(&status) {
            return "Review service returned an unexpected redirect".to_string();
        }
        if status == 409
            && let Ok(stale) = serde_json::from_slice::<StaleSendResponse>(body)
            && stale.stale
        {
            let message = self.redact(&stale.error);
            if message.is_empty() {
                return "Preview is stale; refresh preview before sending".to_string();
            }
            if message.to_ascii_lowercase().contains("stale") {
                return message;
            }
            return format!("Stale preview: {message}");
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

    pub fn initial_comparison(
        &self,
        bootstrap: &BootstrapResponse,
    ) -> (Option<String>, Option<String>) {
        self.select(bootstrap)
            .map(|selection| (selection.base, selection.turn_id))
            .unwrap_or_default()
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

fn encode_path_segment(segment: &str) -> String {
    let mut encoded = String::with_capacity(segment.len());
    for byte in segment.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            encoded.push(byte as char);
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

fn note_path(id: &str, suffix: &str) -> Result<String, ApiError> {
    if id.trim().is_empty() || id == "." || id == ".." || id.bytes().any(|b| b < 0x20 || b == 0x7f)
    {
        return Err("Invalid note ID".to_string());
    }
    Ok(format!("/api/notes/{}{}", encode_path_segment(id), suffix))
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
    fn worktree_poll_sends_revision_and_accepts_an_unchanged_response() {
        let server = FakeServer::start(vec![json_response(200, "null")]);
        let conn = Connection::parse(&server.url).unwrap();
        assert!(conn.poll_worktree_diff(None, "previous").unwrap().is_none());
        assert_eq!(
            server.finish()[0].target,
            "/api/diff?source=worktree&knownRevision=previous"
        );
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

    enum FakeReply {
        Response(FakeResponse),
        DropConnection,
    }

    impl From<FakeResponse> for FakeReply {
        fn from(response: FakeResponse) -> Self {
            Self::Response(response)
        }
    }

    fn json_response(status: u16, body: &str) -> FakeResponse {
        FakeResponse {
            status,
            reason: match status {
                200 => "OK",
                201 => "Created",
                _ => "Error",
            },
            body: body.to_string(),
            content_length: None,
            extra_headers: "",
        }
    }

    fn sample_anchor(worktree: Option<&str>) -> crate::wire::Anchor {
        let mut extra = std::collections::BTreeMap::new();
        if let Some(wt) = worktree {
            extra.insert(
                "worktree".to_string(),
                serde_json::Value::String(wt.to_string()),
            );
        }
        crate::wire::Anchor {
            path: "src/greeting.ts".to_string(),
            old_line: None,
            new_line: Some(2),
            end_old_line: None,
            end_new_line: None,
            side: Some(crate::wire::AnchorSide::New),
            revision: Some("rev-sha".to_string()),
            original_text: Some("  return `Hello, ${name.trim()}.`;".to_string()),
            extra,
        }
    }

    fn sample_note(
        id: &str,
        mode: crate::wire::NoteMode,
        body: &str,
        status: crate::wire::NoteStatus,
        session_id: Option<&str>,
        worktree: Option<&str>,
    ) -> crate::wire::Note {
        crate::wire::Note {
            id: id.to_string(),
            review_id: "review-1".to_string(),
            mode,
            body: body.to_string(),
            anchor: sample_anchor(worktree),
            session_id: session_id.map(str::to_string),
            status,
            answer: None,
            reply: None,
            created_at: "2026-01-01T00:00:00.000Z".to_string(),
            updated_at: "2026-01-01T00:00:00.000Z".to_string(),
        }
    }

    #[test]
    fn lists_notes_with_query_encoding_and_pi_review_header() {
        let pi = "pi:0123456789abcdef0123456789abcdef";
        let note = sample_note(
            "note-1",
            crate::wire::NoteMode::Change,
            "Trim name",
            crate::wire::NoteStatus::Draft,
            Some(pi),
            None,
        );
        let body = serde_json::to_string(&NotesResponse {
            notes: vec![note.clone()],
        })
        .unwrap();
        let server = FakeServer::start(vec![json_response(200, &body)]);
        let link = format!("{}?token=tok-1&session={pi}#review=rev-secret", server.url);
        let connection = Connection::parse(&link).expect("valid link");
        let notes = connection.notes("rev/1?a=b c").expect("notes load");
        assert_eq!(notes, vec![note]);
        let requests = server.finish();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].method, "GET");
        assert_eq!(requests[0].target, "/api/notes?reviewId=rev%2F1%3Fa%3Db+c");
        assert_eq!(requests[0].header("x-diff-tool-token"), Some("tok-1"));
        assert_eq!(requests[0].header("x-diff-tool-review"), Some("rev-secret"));
    }

    #[test]
    fn creates_note_and_preserves_unknown_anchor_fields_and_worktree() {
        let mut anchor = sample_anchor(Some("/tmp/linked-wt"));
        anchor
            .extra
            .insert("column".to_string(), serde_json::json!(4));
        anchor
            .extra
            .insert("customTag".to_string(), serde_json::json!("ctx"));

        let mut expected_note = sample_note(
            "note-created",
            crate::wire::NoteMode::Change,
            "Keep worktree",
            crate::wire::NoteStatus::Draft,
            None,
            Some("/tmp/linked-wt"),
        );
        expected_note.anchor = anchor.clone();

        let resp_body = serde_json::to_string(&NoteResponse {
            note: expected_note.clone(),
        })
        .unwrap();
        let server = FakeServer::start(vec![json_response(201, &resp_body)]);
        let connection =
            Connection::parse(&format!("{}?token=create-tok", server.url)).expect("link");
        let req = CreateNoteRequest {
            review_id: "review-1".to_string(),
            mode: crate::wire::NoteMode::Change,
            body: "Keep worktree".to_string(),
            anchor,
            session_id: None,
        };
        let created = connection.create_note(&req).expect("create_note succeeds");
        assert_eq!(created, expected_note);
        assert_eq!(
            created
                .anchor
                .extra
                .get("worktree")
                .and_then(|v| v.as_str()),
            Some("/tmp/linked-wt")
        );
        assert_eq!(
            created.anchor.extra.get("column").and_then(|v| v.as_u64()),
            Some(4)
        );

        let expected_origin = server.url.trim_end_matches('/').to_string();
        let requests = server.finish();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].method, "POST");
        assert_eq!(requests[0].target, "/api/notes");
        assert_eq!(requests[0].header("content-type"), Some("application/json"));
        assert_eq!(requests[0].header("origin"), Some(expected_origin.as_str()));
        let sent_json: serde_json::Value = requests[0].json_body();
        assert!(sent_json.get("sessionId").is_none());
        assert_eq!(sent_json["anchor"]["worktree"], "/tmp/linked-wt");
        assert_eq!(sent_json["anchor"]["column"], 4);
        assert_eq!(sent_json["anchor"]["customTag"], "ctx");
    }

    #[test]
    fn updates_note_patch_body_and_mode() {
        let updated_body_only = sample_note(
            "note-1",
            crate::wire::NoteMode::Change,
            "Updated body",
            crate::wire::NoteStatus::Draft,
            None,
            None,
        );
        let updated_both = sample_note(
            "note-1",
            crate::wire::NoteMode::Ask,
            "Now a question?",
            crate::wire::NoteStatus::Draft,
            None,
            None,
        );
        let server = FakeServer::start(vec![
            json_response(
                200,
                &serde_json::to_string(&NoteResponse {
                    note: updated_body_only.clone(),
                })
                .unwrap(),
            ),
            json_response(
                200,
                &serde_json::to_string(&NoteResponse {
                    note: updated_both.clone(),
                })
                .unwrap(),
            ),
        ]);
        let connection = Connection::parse(&format!("{}?token=tok", server.url)).unwrap();

        let first = connection
            .update_note(
                "note-1",
                &UpdateNoteRequest {
                    body: Some("Updated body".to_string()),
                    mode: None,
                },
            )
            .expect("partial patch");
        assert_eq!(first, updated_body_only);

        let second = connection
            .update_note(
                "note-1",
                &UpdateNoteRequest {
                    body: Some("Now a question?".to_string()),
                    mode: Some(crate::wire::NoteMode::Ask),
                },
            )
            .expect("full patch");
        assert_eq!(second, updated_both);

        let requests = server.finish();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].method, "PATCH");
        assert_eq!(requests[0].target, "/api/notes/note-1");
        let first_json = requests[0].json_body();
        assert_eq!(first_json["body"], "Updated body");
        assert!(first_json.get("mode").is_none());

        assert_eq!(requests[1].method, "PATCH");
        let second_json = requests[1].json_body();
        assert_eq!(second_json["body"], "Now a question?");
        assert_eq!(second_json["mode"], "ask");
    }

    #[test]
    fn deletes_note_with_percent_encoded_special_id_and_rejects_invalid_ids() {
        let deleted_body = serde_json::to_string(&DeleteResponse { deleted: true }).unwrap();
        let server = FakeServer::start(vec![
            json_response(200, &deleted_body),
            json_response(200, &deleted_body),
        ]);
        let connection = Connection::parse(&format!("{}?token=tok", server.url)).unwrap();

        assert!(
            connection
                .delete_note("a/b%c?d#e f")
                .expect("special chars encoded")
        );
        assert!(
            connection
                .delete_note("../escape")
                .expect("traversal slashes encoded")
        );

        let requests = server.finish();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].method, "DELETE");
        assert_eq!(requests[0].target, "/api/notes/a%2Fb%25c%3Fd%23e%20f");
        assert_eq!(requests[0].header("content-type"), None);
        assert!(requests[0].body.is_empty());
        assert_eq!(requests[1].target, "/api/notes/..%2Fescape");

        // Empty or dot-segment IDs must fail locally without opening a connection.
        let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
        listener.set_nonblocking(true).expect("nonblocking");
        let port = listener.local_addr().unwrap().port();
        let isolated = Connection::parse(&format!("http://127.0.0.1:{port}/")).unwrap();
        for bad_id in ["", "   ", ".", "..", "bad\nid", "bad\0id"] {
            assert!(isolated.delete_note(bad_id).is_err(), "delete {bad_id:?}");
            assert!(
                isolated
                    .update_note(bad_id, &UpdateNoteRequest::default())
                    .is_err(),
                "update {bad_id:?}"
            );
            assert!(isolated.send_note(bad_id).is_err(), "send {bad_id:?}");
            assert!(
                isolated
                    .send_note_with_preview(bad_id, &SendNoteRequest::default())
                    .is_err(),
                "send_with_preview {bad_id:?}"
            );
            assert!(isolated.cancel_note(bad_id).is_err(), "cancel {bad_id:?}");
        }
        assert!(matches!(
            listener.accept(),
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock
        ));
    }

    #[test]
    fn redacts_secrets_and_urls_on_403_and_404_mutations() {
        let pi = "pi:0123456789abcdef0123456789abcdef";
        let server = FakeServer::start(vec![
            json_response(
                403,
                &serde_json::json!({
                    "error": "Forbidden token mut-secret review mut-review at http://127.0.0.1:9999/api/notes"
                })
                .to_string(),
            ),
            json_response(
                404,
                &serde_json::json!({ "error": "Unsent draft not found" }).to_string(),
            ),
        ]);
        let link = format!(
            "{}?token=mut-secret&session={pi}#review=mut-review",
            server.url
        );
        let connection = Connection::parse(&link).unwrap();

        let err_403 = connection
            .create_note(&CreateNoteRequest {
                review_id: "rev-1".to_string(),
                mode: crate::wire::NoteMode::Change,
                body: "Fix".to_string(),
                anchor: sample_anchor(None),
                session_id: Some(pi.to_string()),
            })
            .expect_err("403 returns error");
        assert!(!err_403.contains("mut-secret"));
        assert!(!err_403.contains("mut-review"));
        assert!(!err_403.contains("127.0.0.1"));
        assert!(err_403.contains("[redacted]"));
        assert!(err_403.contains("[url]"));

        let err_404 = connection
            .delete_note("missing-id")
            .expect_err("404 returns error");
        assert_eq!(err_404, "Unsent draft not found");
        assert_eq!(server.finish().len(), 2);
    }

    #[test]
    fn rejects_malformed_json_payload_on_notes_and_mutations() {
        let server = FakeServer::start(vec![
            json_response(200, "{not-valid-json"),
            json_response(201, "{\"note\": null}"),
        ]);
        let connection = Connection::parse(&server.url).unwrap();
        let list_err = connection.notes("rev-1").expect_err("malformed list");
        assert_eq!(list_err, "Review service returned an invalid response");
        let create_err = connection
            .create_note(&CreateNoteRequest {
                review_id: "rev-1".to_string(),
                mode: crate::wire::NoteMode::Ask,
                body: "Why?".to_string(),
                anchor: sample_anchor(None),
                session_id: None,
            })
            .expect_err("malformed note");
        assert_eq!(create_err, "Review service returned an invalid response");
        assert_eq!(server.finish().len(), 2);
    }

    #[test]
    fn dropped_connection_on_mutation_errors_without_retry() {
        let server = FakeServer::start_replies(vec![
            FakeReply::DropConnection,
            FakeReply::DropConnection,
            FakeReply::DropConnection,
        ]);
        let connection = Connection::parse(&format!("{}?token=tok", server.url)).unwrap();

        assert!(
            connection
                .create_note(&CreateNoteRequest {
                    review_id: "rev-1".to_string(),
                    mode: crate::wire::NoteMode::Change,
                    body: "No retry".to_string(),
                    anchor: sample_anchor(None),
                    session_id: None,
                })
                .is_err()
        );
        assert!(
            connection
                .update_note(
                    "note-1",
                    &UpdateNoteRequest {
                        body: Some("No retry".to_string()),
                        mode: None,
                    }
                )
                .is_err()
        );
        assert!(connection.delete_note("note-1").is_err());

        // Each mutation must hit the server at most once (no automatic retries).
        let requests = server.finish();
        assert_eq!(requests.len(), 3);
        assert_eq!(requests[0].method, "POST");
        assert_eq!(requests[1].method, "PATCH");
        assert_eq!(requests[2].method, "DELETE");
    }

    #[test]
    fn send_cancel_and_send_batch_handle_delivery_and_errors() {
        let sent_note = sample_note(
            "n1",
            crate::wire::NoteMode::Ask,
            "Why?",
            crate::wire::NoteStatus::Draft,
            None,
            None,
        );
        let send_resp = SendResponse {
            note: sent_note.clone(),
            payload: "Diff Tool review feedback.".to_string(),
            delivered: false,
            error: Some("Choose one agent session to send to".to_string()),
        };
        let cancel_resp = CancelResponse {
            notes: vec![Some(sent_note.clone()), None],
        };
        let batch_resp = BatchSendResponse {
            notes: vec![sent_note],
            payload: "Batch payload".to_string(),
            delivered: true,
            error: None,
        };
        let server = FakeServer::start(vec![
            json_response(200, &serde_json::to_string(&send_resp).unwrap()),
            json_response(200, &serde_json::to_string(&cancel_resp).unwrap()),
            json_response(200, &serde_json::to_string(&batch_resp).unwrap()),
        ]);
        let connection = Connection::parse(&format!("{}?token=tok", server.url)).unwrap();

        let sent = connection.send_note("n1").expect("send_note");
        assert!(!sent.delivered);
        assert_eq!(
            sent.error.as_deref(),
            Some("Choose one agent session to send to")
        );

        let cancelled = connection.cancel_note("n1").expect("cancel_note");
        assert_eq!(cancelled.len(), 2);
        assert!(cancelled[0].is_some());
        assert!(cancelled[1].is_none());

        let batched = connection
            .send_batch(&["n1".to_string(), "n2".to_string()])
            .expect("send_batch");
        assert!(batched.delivered);
        assert!(batched.error.is_none());

        let requests = server.finish();
        assert_eq!(requests.len(), 3);
        assert_eq!(requests[0].method, "POST");
        assert_eq!(requests[0].target, "/api/notes/n1/send");
        assert_eq!(requests[0].json_body(), serde_json::json!({}));
        assert_eq!(requests[1].method, "POST");
        assert_eq!(requests[1].target, "/api/notes/n1/cancel");
        assert_eq!(requests[1].json_body(), serde_json::json!({}));
        assert_eq!(requests[2].method, "POST");
        assert_eq!(requests[2].target, "/api/notes/send-batch");
        assert_eq!(
            requests[2].json_body(),
            serde_json::json!({ "ids": ["n1", "n2"] })
        );
    }

    #[test]
    fn preview_delivery_handles_herdr_pi_copy_and_mixed_sessions() {
        use crate::wire::DeliveryDestination;

        let pi = "pi:0123456789abcdef0123456789abcdef";
        let herdr_note = sample_note(
            "n-herdr",
            crate::wire::NoteMode::Ask,
            "Herdr?",
            crate::wire::NoteStatus::Draft,
            Some("herdr:1"),
            None,
        );
        let pi_note = sample_note(
            "n-pi",
            crate::wire::NoteMode::Change,
            "Pi fix",
            crate::wire::NoteStatus::Draft,
            Some(pi),
            None,
        );
        let copy_note = sample_note(
            "n-copy",
            crate::wire::NoteMode::Ask,
            "Copy?",
            crate::wire::NoteStatus::Draft,
            None,
            None,
        );

        let herdr_preview = DeliveryPreviewResponse {
            notes: vec![herdr_note.clone()],
            versions: std::collections::BTreeMap::from([(
                "n-herdr".to_string(),
                "ver-herdr".to_string(),
            )]),
            payload: "Herdr payload".to_string(),
            session_id: Some("herdr:1".to_string()),
            destination: DeliveryDestination::Herdr,
            can_send: true,
            error: None,
        };
        let pi_preview = DeliveryPreviewResponse {
            notes: vec![pi_note.clone()],
            versions: std::collections::BTreeMap::from([(
                "n-pi".to_string(),
                "ver-pi".to_string(),
            )]),
            payload: "Pi payload".to_string(),
            session_id: Some(pi.to_string()),
            destination: DeliveryDestination::Pi,
            can_send: true,
            error: None,
        };
        let copy_preview = DeliveryPreviewResponse {
            notes: vec![copy_note.clone()],
            versions: std::collections::BTreeMap::from([(
                "n-copy".to_string(),
                "ver-copy".to_string(),
            )]),
            payload: "Copy payload".to_string(),
            session_id: None,
            destination: DeliveryDestination::Copy,
            can_send: false,
            error: Some("Choose one agent session to send to".to_string()),
        };
        let mixed_preview = DeliveryPreviewResponse {
            notes: vec![herdr_note, copy_note],
            versions: std::collections::BTreeMap::from([
                ("n-herdr".to_string(), "ver-herdr".to_string()),
                ("n-copy".to_string(), "ver-copy".to_string()),
            ]),
            payload: "Mixed payload".to_string(),
            session_id: None,
            destination: DeliveryDestination::Copy,
            can_send: false,
            error: Some("Choose one agent session to send to".to_string()),
        };

        let server = FakeServer::start(vec![
            json_response(200, &serde_json::to_string(&herdr_preview).unwrap()),
            json_response(200, &serde_json::to_string(&pi_preview).unwrap()),
            json_response(200, &serde_json::to_string(&copy_preview).unwrap()),
            json_response(200, &serde_json::to_string(&mixed_preview).unwrap()),
        ]);
        let link = format!("{}?token=tok&session={pi}#review=rev-tok", server.url);
        let connection = Connection::parse(&link).unwrap();

        let got_herdr = connection
            .preview_delivery(&["n-herdr".to_string()])
            .expect("herdr preview");
        assert_eq!(got_herdr.destination, DeliveryDestination::Herdr);
        assert_eq!(got_herdr.session_id.as_deref(), Some("herdr:1"));
        assert!(got_herdr.can_send);
        assert_eq!(got_herdr.error, None);
        assert_eq!(
            got_herdr.versions.get("n-herdr").map(String::as_str),
            Some("ver-herdr")
        );

        let got_pi = connection
            .preview_delivery(&["n-pi".to_string()])
            .expect("pi preview");
        assert_eq!(got_pi.destination, DeliveryDestination::Pi);
        assert_eq!(got_pi.session_id.as_deref(), Some(pi));
        assert!(got_pi.can_send);

        let got_copy = connection
            .preview_delivery(&["n-copy".to_string()])
            .expect("copy preview");
        assert_eq!(got_copy.destination, DeliveryDestination::Copy);
        assert_eq!(got_copy.session_id, None);
        assert!(!got_copy.can_send);
        assert_eq!(
            got_copy.error.as_deref(),
            Some("Choose one agent session to send to")
        );

        let got_mixed = connection
            .preview_delivery(&["n-herdr".to_string(), "n-copy".to_string()])
            .expect("mixed preview");
        assert_eq!(got_mixed.destination, DeliveryDestination::Copy);
        assert_eq!(got_mixed.session_id, None);
        assert!(!got_mixed.can_send);

        let requests = server.finish();
        assert_eq!(requests.len(), 4);
        for (req, expected_ids) in requests.iter().zip([
            serde_json::json!({ "ids": ["n-herdr"] }),
            serde_json::json!({ "ids": ["n-pi"] }),
            serde_json::json!({ "ids": ["n-copy"] }),
            serde_json::json!({ "ids": ["n-herdr", "n-copy"] }),
        ]) {
            assert_eq!(req.method, "POST");
            assert_eq!(req.target, "/api/notes/preview");
            assert_eq!(req.header("x-diff-tool-token"), Some("tok"));
            assert_eq!(req.header("x-diff-tool-review"), Some("rev-tok"));
            assert_eq!(req.json_body(), expected_ids);
        }
    }

    #[test]
    fn send_note_with_preview_handles_matching_and_409_stale() {
        let note = sample_note(
            "n1",
            crate::wire::NoteMode::Change,
            "Fix it",
            crate::wire::NoteStatus::Sent,
            Some("herdr:1"),
            None,
        );
        let preview = DeliveryPreviewResponse {
            notes: vec![note.clone()],
            versions: std::collections::BTreeMap::from([("n1".to_string(), "v1".to_string())]),
            payload: "Expected payload".to_string(),
            session_id: Some("herdr:1".to_string()),
            destination: crate::wire::DeliveryDestination::Herdr,
            can_send: true,
            error: None,
        };
        let send_resp = SendResponse {
            note,
            payload: "Expected payload".to_string(),
            delivered: true,
            error: None,
        };
        let stale_body = serde_json::json!({
            "error": "Preview is stale; refresh preview before sending",
            "stale": true
        })
        .to_string();
        let custom_stale_body = serde_json::json!({
            "error": "Version mismatch for token tok-secret",
            "stale": true
        })
        .to_string();

        let server = FakeServer::start(vec![
            json_response(200, &serde_json::to_string(&send_resp).unwrap()),
            FakeResponse {
                status: 409,
                reason: "Conflict",
                body: stale_body,
                content_length: None,
                extra_headers: "",
            },
            FakeResponse {
                status: 409,
                reason: "Conflict",
                body: custom_stale_body,
                content_length: None,
                extra_headers: "",
            },
        ]);
        let connection = Connection::parse(&format!("{}?token=tok-secret", server.url)).unwrap();
        let guard = SendNoteRequest::from_preview(&preview, "n1");

        let ok = connection
            .send_note_with_preview("n1", &guard)
            .expect("matching preview sends");
        assert!(ok.delivered);
        assert_eq!(ok.payload, "Expected payload");

        let stale_err = connection
            .send_note_with_preview("n1", &guard)
            .expect_err("409 returns stale error");
        assert_eq!(
            stale_err,
            "Preview is stale; refresh preview before sending"
        );

        let custom_err = connection
            .send_note_with_preview("n1", &guard)
            .expect_err("409 custom stale error");
        assert!(custom_err.starts_with("Stale preview: "));
        assert!(!custom_err.contains("tok-secret"));
        assert!(custom_err.contains("[redacted]"));

        let requests = server.finish();
        assert_eq!(requests.len(), 3);
        assert_eq!(requests[0].target, "/api/notes/n1/send");
        assert_eq!(
            requests[0].json_body(),
            serde_json::json!({
                "expectedVersion": "v1",
                "expectedSessionId": "herdr:1",
                "expectedPayload": "Expected payload"
            })
        );
    }

    #[test]
    fn send_batch_with_preview_handles_matching_409_stale_and_null_session_id() {
        let n1 = sample_note(
            "n1",
            crate::wire::NoteMode::Ask,
            "One?",
            crate::wire::NoteStatus::Sent,
            Some("herdr:1"),
            None,
        );
        let n2 = sample_note(
            "n2",
            crate::wire::NoteMode::Change,
            "Two",
            crate::wire::NoteStatus::Sent,
            Some("herdr:1"),
            None,
        );
        let preview = DeliveryPreviewResponse {
            notes: vec![n1.clone(), n2.clone()],
            versions: std::collections::BTreeMap::from([
                ("n1".to_string(), "v1".to_string()),
                ("n2".to_string(), "v2".to_string()),
            ]),
            payload: "Batch payload".to_string(),
            session_id: Some("herdr:1".to_string()),
            destination: crate::wire::DeliveryDestination::Herdr,
            can_send: true,
            error: None,
        };
        let batch_resp = BatchSendResponse {
            notes: vec![n1, n2],
            payload: "Batch payload".to_string(),
            delivered: true,
            error: None,
        };
        let stale_body = serde_json::json!({
            "error": "Preview is stale; refresh preview before sending",
            "stale": true
        })
        .to_string();

        let server = FakeServer::start(vec![
            json_response(200, &serde_json::to_string(&batch_resp).unwrap()),
            FakeResponse {
                status: 409,
                reason: "Conflict",
                body: stale_body.clone(),
                content_length: None,
                extra_headers: "",
            },
            FakeResponse {
                status: 409,
                reason: "Conflict",
                body: stale_body,
                content_length: None,
                extra_headers: "",
            },
        ]);
        let connection = Connection::parse(&format!("{}?token=tok", server.url)).unwrap();

        let matching_req =
            SendBatchRequest::from_preview(vec!["n1".to_string(), "n2".to_string()], &preview);
        let sent = connection
            .send_batch_with_preview(&matching_req)
            .expect("matching batch send");
        assert!(sent.delivered);
        assert_eq!(sent.notes.len(), 2);

        let stale_err = connection
            .send_batch_with_preview(&matching_req)
            .expect_err("409 batch stale");
        assert_eq!(
            stale_err,
            "Preview is stale; refresh preview before sending"
        );

        let copy_req = SendBatchRequest {
            ids: vec!["n1".to_string()],
            expected_versions: None,
            expected_session_id: Some(None),
            expected_payload: None,
        };
        let copy_err = connection
            .send_batch_with_preview(&copy_req)
            .expect_err("409 null session stale");
        assert_eq!(copy_err, "Preview is stale; refresh preview before sending");

        let requests = server.finish();
        assert_eq!(requests.len(), 3);
        assert_eq!(requests[0].target, "/api/notes/send-batch");
        assert_eq!(
            requests[0].json_body(),
            serde_json::json!({
                "ids": ["n1", "n2"],
                "expectedVersions": { "n1": "v1", "n2": "v2" },
                "expectedSessionId": "herdr:1",
                "expectedPayload": "Batch payload"
            })
        );
        // `Some(None)` must serialize as explicit `"expectedSessionId": null`.
        assert_eq!(
            requests[2].json_body(),
            serde_json::json!({
                "ids": ["n1"],
                "expectedSessionId": null
            })
        );
        assert!(requests[2].json_body().get("expectedVersions").is_none());
        assert!(requests[2].json_body().get("expectedPayload").is_none());
    }

    #[test]
    fn replays_draft_contract_fixtures_over_http() {
        let fixtures = [
            include_str!("../../scripts/gpui/contracts/drafts/anchor-fields.json"),
            include_str!("../../scripts/gpui/contracts/drafts/create-ask.json"),
            include_str!("../../scripts/gpui/contracts/drafts/create-list.json"),
            include_str!("../../scripts/gpui/contracts/drafts/edit-delete.json"),
            include_str!("../../scripts/gpui/contracts/drafts/session-scoped.json"),
        ];
        for raw in fixtures {
            let doc: serde_json::Value = serde_json::from_str(raw).expect("fixture json");
            let steps = doc["steps"].as_array().expect("steps");
            let mut responses = Vec::new();
            let mut note_steps = Vec::new();
            for step in steps {
                let path = step["request"]["path"].as_str().unwrap();
                if path == "/api/pi/connect" {
                    continue;
                }
                if step["name"] == "rejected-edit-unknown-mode" {
                    assert!(
                        serde_json::from_value::<UpdateNoteRequest>(
                            step["request"]["body"].clone()
                        )
                        .is_err()
                    );
                    continue;
                }
                let status = step["response"]["status"].as_u64().unwrap() as u16;
                let body = serde_json::to_string(&step["response"]["body"]).unwrap();
                responses.push(json_response(status, &body));
                note_steps.push(step);
            }
            let server = FakeServer::start(responses);
            let connection = Connection::parse(&format!("{}?token=$TOKEN", server.url)).unwrap();
            for step in &note_steps {
                let method = step["request"]["method"].as_str().unwrap();
                let path = step["request"]["path"].as_str().unwrap();
                let expected_status = step["response"]["status"].as_u64().unwrap() as u16;
                match method {
                    "GET" => {
                        let notes = connection.notes("$DIFF_ID").expect("contract list");
                        let expected: NotesResponse =
                            serde_json::from_value(step["response"]["body"].clone()).unwrap();
                        assert_eq!(notes, expected.notes);
                    }
                    "POST" => {
                        let req: CreateNoteRequest =
                            serde_json::from_value(step["request"]["body"].clone()).unwrap();
                        let note = connection.create_note(&req).expect("contract create");
                        let expected: NoteResponse =
                            serde_json::from_value(step["response"]["body"].clone()).unwrap();
                        assert_eq!(note, expected.note);
                    }
                    "PATCH" => {
                        let id = path.trim_start_matches("/api/notes/");
                        let req: UpdateNoteRequest =
                            serde_json::from_value(step["request"]["body"].clone()).unwrap();
                        let res = connection.update_note(id, &req);
                        if expected_status == 200 {
                            let expected: NoteResponse =
                                serde_json::from_value(step["response"]["body"].clone()).unwrap();
                            assert_eq!(res.expect("contract patch"), expected.note);
                        } else {
                            let expected: ErrorResponse =
                                serde_json::from_value(step["response"]["body"].clone()).unwrap();
                            assert_eq!(res.expect_err("contract patch error"), expected.error);
                        }
                    }
                    "DELETE" => {
                        let id = path.trim_start_matches("/api/notes/");
                        let res = connection.delete_note(id);
                        if expected_status == 200 {
                            let expected: DeleteResponse =
                                serde_json::from_value(step["response"]["body"].clone()).unwrap();
                            assert_eq!(res.expect("contract delete"), expected.deleted);
                        } else {
                            let expected: ErrorResponse =
                                serde_json::from_value(step["response"]["body"].clone()).unwrap();
                            assert_eq!(res.expect_err("contract delete error"), expected.error);
                        }
                    }
                    other => panic!("unexpected method {other}"),
                }
            }
            assert_eq!(server.finish().len(), note_steps.len());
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
        method: String,
        target: String,
        headers: HashMap<String, String>,
        body: Vec<u8>,
    }

    impl Recorded {
        fn header(&self, name: &str) -> Option<&str> {
            self.headers.get(name).map(String::as_str)
        }

        fn json_body(&self) -> serde_json::Value {
            serde_json::from_slice(&self.body).expect("recorded JSON body")
        }
    }

    struct FakeServer {
        url: String,
        requests: Arc<Mutex<Vec<Recorded>>>,
        handle: JoinHandle<()>,
    }

    impl FakeServer {
        fn start(responses: Vec<FakeResponse>) -> Self {
            Self::start_replies(responses.into_iter().map(FakeReply::from).collect())
        }

        fn start_replies(replies: Vec<FakeReply>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").expect("fake listener");
            listener
                .set_nonblocking(true)
                .expect("nonblocking listener");
            let port = listener.local_addr().expect("listener address").port();
            let requests = Arc::new(Mutex::new(Vec::new()));
            let captured = Arc::clone(&requests);
            let handle = thread::spawn(move || {
                let mut queue: VecDeque<FakeReply> = replies.into();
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
                            let header_end;
                            loop {
                                let read = stream.read(&mut chunk).unwrap_or(0);
                                if read == 0 {
                                    continue 'accept;
                                }
                                raw.extend_from_slice(&chunk[..read]);
                                if let Some(pos) =
                                    raw.windows(4).position(|window| window == b"\r\n\r\n")
                                {
                                    header_end = pos + 4;
                                    break;
                                }
                            }
                            let text = String::from_utf8_lossy(&raw[..header_end]);
                            let mut lines = text.split("\r\n");
                            let request_line = lines.next().unwrap_or("");
                            let mut parts = request_line.split(' ');
                            let method = parts.next().unwrap_or("").to_string();
                            let target = parts.next().unwrap_or("").to_string();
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
                            let content_len = headers
                                .get("content-length")
                                .and_then(|v| v.parse::<usize>().ok())
                                .unwrap_or(0);
                            while raw.len() < header_end + content_len {
                                let read = stream.read(&mut chunk).unwrap_or(0);
                                if read == 0 {
                                    break;
                                }
                                raw.extend_from_slice(&chunk[..read]);
                            }
                            let body =
                                raw[header_end..(header_end + content_len).min(raw.len())].to_vec();
                            captured.lock().expect("requests mutex").push(Recorded {
                                method,
                                target,
                                headers,
                                body,
                            });
                            match queue.pop_front().expect("queued reply") {
                                FakeReply::Response(response) => {
                                    let length = response
                                        .content_length
                                        .unwrap_or(response.body.len() as u64);
                                    let _ = write!(
                                        stream,
                                        "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{}Connection: close\r\n\r\n",
                                        response.status,
                                        response.reason,
                                        length,
                                        response.extra_headers
                                    );
                                    let _ = stream.write_all(response.body.as_bytes());
                                    let _ = stream.flush();
                                }
                                FakeReply::DropConnection => {
                                    drop(stream);
                                }
                            }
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
