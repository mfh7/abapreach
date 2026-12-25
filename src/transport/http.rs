use super::write_guard;
use super::{Request, Response, SadtTransport, TransportError, is_csrf_required};
use reqwest::blocking::{Client, ClientBuilder};
use reqwest::{Certificate, Method, Url};
use std::collections::BTreeMap;
#[cfg(feature = "test-support")]
use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

const SESSION_HEADER: &str = "X-sap-adt-sessiontype";
const DISCOVERY_URI: &str = "/sap/bc/adt/discovery";
const LOGOFF_URI: &str = "/sap/public/bc/icf/logoff";
const CONTEXT_COOKIE: &str = "sap-contextid";
/// The most an interrupt handler waits for one logoff before the process exits.
const INTERRUPT_LOGOFF_TIMEOUT: Duration = Duration::from_secs(5);

/// What it takes to end one open stateful session from any thread.
struct OpenSession {
    id: u64,
    client: Client,
    url: Url,
    username: String,
    password: String,
}

impl OpenSession {
    fn logoff(&self, timeout: Option<Duration>) -> Result<u16, reqwest::Error> {
        let mut builder = self
            .client
            .get(self.url.clone())
            .basic_auth(&self.username, Some(&self.password));

        if let Some(timeout) = timeout {
            builder = builder.timeout(timeout);
        }

        builder.send().map(|response| response.status().as_u16())
    }
}

/// The sessions of real connections that sent a stateful reply and were not ended yet. The
/// interrupt handler ends them when it must leave at once; whoever removes an entry owns the
/// one logoff of that session.
static OPEN_SESSIONS: Mutex<Vec<OpenSession>> = Mutex::new(Vec::new());
static NEXT_SESSION: AtomicU64 = AtomicU64::new(1);

fn open_sessions() -> std::sync::MutexGuard<'static, Vec<OpenSession>> {
    OPEN_SESSIONS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Ends every session that is still open with a logoff, for a process that leaves at once
/// (Ctrl-C, SIGTERM, SIGHUP). Best effort: a failure is ignored and nothing is retried.
pub fn end_open_sessions() {
    let sessions: Vec<OpenSession> = open_sessions().drain(..).collect();

    for session in sessions {
        let _ = session.logoff(Some(INTERRUPT_LOGOFF_TIMEOUT));
    }
}

/// What answers instead of the network in a test.
#[cfg(feature = "test-support")]
type Responder = Box<dyn FnMut(&Request) -> Result<Response, TransportError>>;

pub struct HttpConfig {
    pub base_url: String,
    pub client: String,
    pub username: String,
    pub password: String,
    pub language: Option<String>,
    pub ca_file: Option<PathBuf>,
    pub insecure: bool,
    pub timeout: Duration,
}

pub struct HttpTransport {
    client: Client,
    base_url: Url,
    client_id: String,
    username: String,
    password: String,
    language: Option<String>,
    csrf_token: Option<String>,
    session_open: bool,
    /// The registry key of a real connection; `None` for a scripted one.
    session_id: Option<u64>,
    /// `None` until a stateful reply is seen; then whether any reply set the context cookie.
    stateful_supported: Option<bool>,
    /// The time limit of the request in flight, replacing the client's own for that request.
    request_limit: Option<Duration>,
    /// `Some(runner_prefix)` while the `write: off` guard is on.
    write_off: Option<String>,
    #[cfg(feature = "test-support")]
    responder: Option<Responder>,
    #[cfg(feature = "test-support")]
    recorded: Vec<Request>,
    /// Test-only: the limit each recorded request carried.
    #[cfg(feature = "test-support")]
    limits: Vec<Option<Duration>>,
}

impl HttpTransport {
    pub fn connect(config: HttpConfig) -> Result<Self, TransportError> {
        // The cookie store keeps every Set-Cookie value, so the stateful ADT session survives.
        // A redirect would re-send the request (with its lock handle) elsewhere: never follow.
        let mut builder = ClientBuilder::new()
            .cookie_store(true)
            .redirect(reqwest::redirect::Policy::none())
            .danger_accept_invalid_certs(config.insecure)
            // Strictly below the request timeout: when both fire together (a closed Windows
            // loopback port retries SYNs for ~2 s) the overall timeout wins and a connect that
            // sent nothing is misread as a lost reply. A connect-phase timeout is `is_connect()`.
            .connect_timeout(config.timeout.mul_f32(0.75))
            .timeout(config.timeout);

        if let Some(path) = config.ca_file {
            for certificate in Self::load_ca_file(&path)? {
                builder = builder.add_root_certificate(certificate);
            }
        }

        let client = builder
            .build()
            .map_err(|error| TransportError::PreSendConnectivity(error.to_string()))?;
        let base_url = Url::parse(&config.base_url)
            .map_err(|error| TransportError::PreSendConnectivity(error.to_string()))?;

        Ok(Self {
            client,
            base_url,
            client_id: config.client,
            username: config.username,
            password: config.password,
            language: config.language,
            csrf_token: None,
            session_open: false,
            session_id: Some(NEXT_SESSION.fetch_add(1, Ordering::Relaxed)),
            stateful_supported: None,
            request_limit: None,
            write_off: None,
            #[cfg(feature = "test-support")]
            responder: None,
            #[cfg(feature = "test-support")]
            recorded: Vec::new(),
            #[cfg(feature = "test-support")]
            limits: Vec::new(),
        })
    }

    /// The certificates of an `adt.ca_file`. A file without one would leave the OS store as the
    /// only root and fail later as an unknown issuer, so it is refused here with its own cause.
    fn load_ca_file(path: &Path) -> Result<Vec<Certificate>, TransportError> {
        let pem = fs::read(path).map_err(|error| {
            TransportError::PreSendConnectivity(format!(
                "cannot read CA file {}: {error}",
                path.display()
            ))
        })?;
        let certificates = Certificate::from_pem_bundle(&pem)
            .map_err(|error| TransportError::PreSendConnectivity(Self::causes(&error)))?;

        if certificates.is_empty() {
            return Err(TransportError::PreSendConnectivity(format!(
                "no certificate found in CA file {}",
                path.display()
            )));
        }

        Ok(certificates)
    }

    #[cfg(feature = "test-support")]
    pub fn for_test(replies: Vec<Result<Response, TransportError>>) -> Self {
        let mut replies = VecDeque::from(replies);

        Self::answering(Box::new(move |_| {
            replies.pop_front().unwrap_or_else(|| {
                Err(TransportError::PreSendConnectivity(
                    "no scripted HTTP reply".to_owned(),
                ))
            })
        }))
    }

    /// A transport whose replies come from `inner`, which sees each request as the caller built
    /// it (without the session headers) and the logoff of every session it ends.
    #[cfg(feature = "test-support")]
    pub fn wrapping(mut inner: impl SadtTransport + 'static) -> Self {
        Self::answering(Box::new(move |request| inner.request(request.clone())))
    }

    #[cfg(feature = "test-support")]
    fn answering(responder: Responder) -> Self {
        Self {
            client: ClientBuilder::new()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .expect("build test HTTP client"),
            base_url: Url::parse("https://example.com/").expect("parse test URL"),
            client_id: "100".to_owned(),
            username: "user".to_owned(),
            password: "password".to_owned(),
            language: None,
            csrf_token: None,
            session_open: false,
            session_id: None,
            stateful_supported: None,
            request_limit: None,
            write_off: None,
            responder: Some(responder),
            recorded: Vec::new(),
            limits: Vec::new(),
        }
    }

    /// Turns the `write: off` guard on with the connection's runner prefix. Never called means
    /// every request goes as before.
    pub fn set_write_off(&mut self, runner_prefix: &str) {
        self.write_off = Some(runner_prefix.to_owned());
    }

    #[cfg(feature = "test-support")]
    pub fn recorded(&self) -> &[Request] {
        &self.recorded
    }

    /// The time limit each recorded request carried, in order; `None` is the client's own.
    #[cfg(feature = "test-support")]
    pub fn limits(&self) -> &[Option<Duration>] {
        &self.limits
    }

    pub fn classify(status: u16, csrf_token: Option<&str>) -> TransportError {
        if status == 403 && is_csrf_required(csrf_token) {
            return TransportError::CsrfRequired;
        }

        TransportError::Http {
            status,
            message: "HTTP request failed".to_owned(),
        }
    }

    pub fn timeout_after_send() -> TransportError {
        TransportError::PostSendUncertain("HTTP timeout after request send".to_owned())
    }

    /// Only a failed connect or a request that could not be built proves nothing was sent. A GET
    /// has no side effect, so a reply that never arrived is a connectivity failure; a write that
    /// left without an answer may still have reached SAP.
    pub fn classify_send_error(method: &str, error: &reqwest::Error) -> TransportError {
        if error.is_connect() || error.is_builder() {
            // A refused certificate is only in the cause chain, never in reqwest's own text.
            return TransportError::PreSendConnectivity(Self::causes(error));
        }

        if Self::is_read_only(method) {
            return TransportError::NoResponse(Self::causes(error));
        }

        if error.is_timeout() {
            return Self::timeout_after_send();
        }

        TransportError::PostSendUncertain(error.to_string())
    }

    /// Reading the reply of a GET failed: the same lost reply, with nothing written.
    fn classify_read_error(method: &str, error: &reqwest::Error) -> TransportError {
        if Self::is_read_only(method) {
            return TransportError::NoResponse(Self::causes(error));
        }

        TransportError::PostSendUncertain(error.to_string())
    }

    fn is_read_only(method: &str) -> bool {
        method.eq_ignore_ascii_case("GET")
    }

    /// reqwest's own text names the URL; the cause behind it (closed connection, timeout) is
    /// what the user needs, and it reaches the message only through the source chain.
    fn causes(error: &reqwest::Error) -> String {
        let mut text = error.to_string();
        let mut next = std::error::Error::source(error);

        while let Some(cause) = next {
            text.push_str(": ");
            text.push_str(&cause.to_string());
            next = cause.source();
        }

        text
    }

    fn header<'a>(headers: &'a BTreeMap<String, String>, name: &str) -> Option<&'a str> {
        headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// Some servers (seen on a 740 release) never set the context cookie: they answer the LOCK
    /// and then reject the following PUT with `423 ExceptionResourceInvalidLockHandle`.
    fn has_context_cookie(headers: &BTreeMap<String, String>) -> bool {
        headers
            .iter()
            .filter(|(key, _)| key.eq_ignore_ascii_case("set-cookie"))
            .any(|(_, value)| value.to_ascii_lowercase().contains(CONTEXT_COOKIE))
    }

    fn request_url(&self, uri: &str) -> Result<Url, TransportError> {
        // Append the client and language as text: re-encoding the query would alter encoded
        // lock handles.
        let separator = if uri.contains('?') { '&' } else { '?' };
        let mut relative = format!(
            "{}{separator}sap-client={}",
            uri.trim_start_matches('/'),
            self.client_id
        );

        if let Some(language) = &self.language {
            relative.push_str("&sap-language=");
            relative.push_str(language);
        }

        self.base_url
            .join(&relative)
            .map_err(|error| TransportError::PreSendConnectivity(error.to_string()))
    }

    fn prepare(&self, request: &Request, stateful: bool) -> Request {
        let mut prepared = request.clone();
        let session = if stateful { "stateful" } else { "stateless" };
        prepared
            .headers
            .insert(SESSION_HEADER.to_owned(), session.to_owned());

        if let Some(token) = &self.csrf_token {
            prepared
                .headers
                .insert("x-csrf-token".to_owned(), token.clone());
        }

        // Real requests get their cookies from the client's cookie store.
        #[cfg(feature = "test-support")]
        if self.responder.is_some() {
            prepared
                .headers
                .insert("Cookie".to_owned(), "sid=test".to_owned());
        }

        prepared
    }

    fn send_once(&mut self, request: &Request, stateful: bool) -> Result<Response, TransportError> {
        let prepared = self.prepare(request, stateful);

        #[cfg(feature = "test-support")]
        let response = if let Some(responder) = self.responder.as_mut() {
            self.recorded.push(prepared);
            self.limits.push(self.request_limit);
            responder(request)
        } else {
            self.send_real(prepared)
        };

        #[cfg(not(feature = "test-support"))]
        let response = self.send_real(prepared);

        let response = response?;

        if stateful
            && !matches!(response.status, 401 | 403)
            && ((200..300).contains(&response.status)
                || Self::header(&response.headers, "set-cookie").is_some())
        {
            self.open_session();
        }

        // A cookie on any reply settles the capability; a later reply that leaves it out
        // never takes it back.
        if stateful {
            self.note_context_cookie(&response);
        }

        Ok(response)
    }

    fn open_session(&mut self) {
        if std::mem::replace(&mut self.session_open, true) {
            return;
        }

        if let (Some(id), Ok(url)) = (self.session_id, self.request_url(LOGOFF_URI)) {
            open_sessions().push(OpenSession {
                id,
                client: self.client.clone(),
                url,
                username: self.username.clone(),
                password: self.password.clone(),
            });
        }
    }

    /// Whether this transport still owns the logoff of its session: the interrupt handler may
    /// have taken it.
    fn owns_logoff(&self) -> bool {
        match self.session_id {
            Some(id) => {
                let mut sessions = open_sessions();
                let before = sessions.len();

                sessions.retain(|session| session.id != id);

                sessions.len() < before
            }
            None => true,
        }
    }

    /// Whether a lock can survive to the PUT. Sticky: one stateful reply that sets the context
    /// cookie is proof for the rest of the session, whatever status it carried. A reply without
    /// it only answers while nothing has been seen yet, so a server that never sets it is still
    /// found out before the LOCK.
    fn note_context_cookie(&mut self, response: &Response) {
        if Self::has_context_cookie(&response.headers) {
            self.stateful_supported = Some(true);
        } else if self.stateful_supported.is_none() && (200..300).contains(&response.status) {
            self.stateful_supported = Some(false);
        }
    }

    fn send_real(&self, prepared: Request) -> Result<Response, TransportError> {
        let method = Method::from_bytes(prepared.method.as_bytes()).map_err(|error| {
            TransportError::PreSendConnectivity(format!("invalid HTTP method: {error}"))
        })?;
        let mut builder = self
            .client
            .request(method, self.request_url(&prepared.uri)?)
            .basic_auth(&self.username, Some(&self.password))
            .body(prepared.body);

        // Only the total time changes: the connect timeout of the client stays as built.
        if let Some(limit) = self.request_limit {
            builder = builder.timeout(limit);
        }

        for (name, value) in &prepared.headers {
            builder = builder.header(name, value);
        }

        let response = builder
            .send()
            .map_err(|error| Self::classify_send_error(&prepared.method, &error))?;
        let status = response.status().as_u16();
        let mut headers = BTreeMap::new();
        // Every Set-Cookie arrives as its own header; joining them keeps the context cookie
        // visible after the map has only one entry per name.
        for (name, value) in response.headers() {
            let value = value.to_str().unwrap_or_default();
            headers
                .entry(name.as_str().to_owned())
                .and_modify(|existing: &mut String| {
                    existing.push_str("; ");
                    existing.push_str(value);
                })
                .or_insert_with(|| value.to_owned());
        }
        let body = response
            .bytes()
            .map_err(|error| Self::classify_read_error(&prepared.method, &error))?
            .to_vec();

        Ok(Response {
            status,
            headers,
            body,
        })
    }

    fn refresh_csrf(&mut self) -> Result<(), TransportError> {
        self.csrf_token = None;
        let mut fetch = Request::get(DISCOVERY_URI);
        fetch
            .headers
            .insert("x-csrf-token".to_owned(), "Fetch".to_owned());
        let response = self.send_once(&fetch, true)?;
        if let Some(error) = response.authorization_failure() {
            return Err(error);
        }
        let token = Self::header(&response.headers, "x-csrf-token")
            .filter(|value| !value.is_empty())
            .ok_or(TransportError::CsrfRequired)?;
        self.csrf_token = Some(token.to_owned());

        Ok(())
    }
}

impl SadtTransport for HttpTransport {
    fn request(&mut self, request: Request) -> Result<Response, TransportError> {
        if let Some(prefix) = &self.write_off {
            write_guard::check(&request, prefix)?;
        }

        let response = self.send_once(&request, true)?;

        if !Self::classify(
            response.status,
            Self::header(&response.headers, "x-csrf-token"),
        )
        .is_retryable_csrf()
        {
            return Ok(response);
        }

        self.refresh_csrf()?;
        let retry = self.send_once(&request, true)?;
        let error = Self::classify(retry.status, Self::header(&retry.headers, "x-csrf-token"));

        if error.is_retryable_csrf() {
            return Err(error);
        }

        Ok(retry)
    }

    fn supports_request_timeout(&self) -> bool {
        true
    }

    /// The limit applies to this request, its CSRF refetch and its single retry, and ends with it.
    fn request_within(
        &mut self,
        request: Request,
        limit: Duration,
    ) -> Result<Response, TransportError> {
        self.request_limit = Some(limit);

        let response = self.request(request);

        self.request_limit = None;

        response
    }

    /// Whether the server keeps the stateful session; `None` until a stateful reply arrives.
    fn stateful_supported(&self) -> Option<bool> {
        self.stateful_supported
    }

    /// Ends the stateful ADT session with one logoff request, which also releases its enqueue
    /// locks; the caller reports a failure.
    fn close(&mut self) -> Result<(), TransportError> {
        if !self.session_open {
            return Ok(());
        }

        // The session stays closed locally even when the request fails: no second attempt.
        self.session_open = false;
        self.csrf_token = None;

        if !self.owns_logoff() {
            return Ok(());
        }

        let response = self.send_once(&Request::get(LOGOFF_URI), false)?;

        if response.status >= 400 {
            return Err(Self::classify(response.status, None));
        }

        Ok(())
    }
}

/// A transport that goes away on any path that skipped `close` (an early return, a panic) still
/// ends its session.
impl Drop for HttpTransport {
    fn drop(&mut self) {
        let _ = self.close();
    }
}
