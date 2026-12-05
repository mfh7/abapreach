//! The opt-in `RUNNER_TRACE` lines of a runner cycle: how long every request, session open, session
//! close and retry pause of the cycle took, and how many requests met a transport error or a
//! non-2xx reply. The lines carry counts and times only: no payload, no header, no user, no lock
//! handle and no class source ever reaches them.
//!
//! The trace counts logical requests through [`SadtTransport`]: a CSRF token fetch and the logoff
//! that `HttpTransport` runs inside a request are wire requests, not rows of this log.

use crate::backend::BackendKind;
use crate::operation::runner::{PostTransport, RunnerEnd};
use crate::transport::rfc::SystemInfo;
use crate::transport::{Request, Response, SadtTransport, TableCall, TableRows, TransportError};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// The env var that turns the trace on for a cycle. Only the exact value `1` turns it on; unset or
/// any other value leaves it off.
pub const TRACE_ENV: &str = "ABAPREACH_RUNNER_TRACE";

/// The prefix of the one summary line of a cycle.
const SUMMARY_PREFIX: &str = "RUNNER_TRACE: ";

/// The prefix of each per-request-key line of a cycle.
const STEP_PREFIX: &str = "RUNNER_TRACE_STEP: ";

/// The stand-in for a generated runner name in a request key.
const NAME_MASK: &str = "<N>";

/// The query parameters a request key keeps. Every other parameter, such as `lockHandle` and
/// `corrNr`, is dropped.
const KEPT_PARAMETERS: [&str; 2] = ["_action", "version"];

/// Whether a cycle with this setting traces: the field wins, and `None` reads [`TRACE_ENV`] once.
pub fn wanted(trace: Option<bool>) -> bool {
    match trace {
        Some(traced) => traced,
        None => enabled(std::env::var(TRACE_ENV).ok().as_deref()),
    }
}

/// Only the exact value `1` turns the trace on; unset, empty or any other value leaves it off.
fn enabled(value: Option<&str>) -> bool {
    value == Some("1")
}

/// The times and counts of one traced cycle, shared by the wrapped sessions of the cycle.
#[derive(Clone, Debug, Default)]
pub struct TraceLog {
    state: Rc<RefCell<TraceState>>,
}

#[derive(Debug, Default)]
struct TraceState {
    /// Every runner name the cycle generated, in the order it generated them.
    names: Vec<String>,
    /// Every request of the cycle, in the order it was sent.
    requests: Vec<Step>,
    failed: u64,
    non2xx: u64,
    opens: u64,
    open_ms: u64,
    closes: u64,
    close_ms: u64,
    pauses: u64,
    pause_ms: u64,
}

/// One logical request of the cycle, as it went in and as it came back.
#[derive(Debug)]
struct Step {
    method: String,
    uri: String,
    failed: bool,
    non2xx: bool,
    ms: u64,
}

/// The rows of one distinct request key, in first-seen order.
struct StepRow {
    key: String,
    count: u64,
    failed: u64,
    non2xx: u64,
    ms: u64,
}

impl TraceLog {
    pub fn new() -> Self {
        Self::default()
    }

    /// Wraps a session so every request and its close are timed and counted.
    pub fn wrap(&self, inner: Box<dyn SadtTransport>) -> Box<dyn SadtTransport> {
        Box::new(Traced {
            log: self.clone(),
            inner,
        })
    }

    /// Records a runner name the cycle generated. A request key masks every one of them and the
    /// summary reports the last one.
    pub fn name(&self, name: &str) {
        self.state.borrow_mut().names.push(name.to_owned());
    }

    /// Records one opener call: a session that failed to open is an open too.
    pub fn opened(&self, elapsed: Duration) {
        let mut state = self.state.borrow_mut();
        state.opens += 1;
        state.open_ms += millis(elapsed);
    }

    /// Records the pause before a retry.
    pub fn paused(&self, elapsed: Duration) {
        let mut state = self.state.borrow_mut();
        state.pauses += 1;
        state.pause_ms += millis(elapsed);
    }

    fn sent(
        &self,
        method: &str,
        uri: &str,
        result: &Result<Response, TransportError>,
        elapsed: Duration,
    ) {
        let mut state = self.state.borrow_mut();
        let failed = result.is_err();
        let non2xx = matches!(result, Ok(response) if !is_success(response.status));

        state.failed += u64::from(failed);
        state.non2xx += u64::from(non2xx);
        state.requests.push(Step {
            method: method.to_owned(),
            uri: uri.to_owned(),
            failed,
            non2xx,
            ms: millis(elapsed),
        });
    }

    fn closed(&self, elapsed: Duration) {
        let mut state = self.state.borrow_mut();
        state.closes += 1;
        state.close_ms += millis(elapsed);
    }

    /// The one summary line of the cycle, built after the last close so every count is final.
    pub fn summary(
        &self,
        backend: BackendKind,
        post: PostTransport,
        end: &RunnerEnd,
        cycle: Duration,
    ) -> String {
        let state = self.state.borrow();
        let requests = state.requests.len();
        let request_ms: u64 = state.requests.iter().map(|step| step.ms).sum();

        format!(
            "{SUMMARY_PREFIX}name={} backend={} post={} end={} cycle_ms={} opens={} open_ms={} \
             closes={} close_ms={} requests={requests} failed={} non2xx={} request_ms={request_ms} \
             pauses={} pause_ms={}",
            state.names.last().map_or("-", String::as_str),
            backend_token(backend),
            post.token(),
            end_token(end),
            millis(cycle),
            state.opens,
            state.open_ms,
            state.closes,
            state.close_ms,
            state.failed,
            state.non2xx,
            state.pauses,
            state.pause_ms,
        )
    }

    /// One line per distinct request key, in the order the keys first appeared.
    pub fn step_lines(&self) -> Vec<String> {
        let state = self.state.borrow();
        let mut rows: Vec<StepRow> = Vec::new();

        for step in &state.requests {
            let key = step_key(&step.method, &step.uri, &state.names);

            match rows.iter_mut().find(|row| row.key == key) {
                Some(row) => {
                    row.count += 1;
                    row.failed += u64::from(step.failed);
                    row.non2xx += u64::from(step.non2xx);
                    row.ms += step.ms;
                }
                None => rows.push(StepRow {
                    key,
                    count: 1,
                    failed: u64::from(step.failed),
                    non2xx: u64::from(step.non2xx),
                    ms: step.ms,
                }),
            }
        }

        rows.iter()
            .map(|row| {
                format!(
                    "{STEP_PREFIX}{} count={} failed={} non2xx={} ms={}",
                    row.key, row.count, row.failed, row.non2xx, row.ms
                )
            })
            .collect()
    }
}

/// The key of one request: its method and its path, every generated runner name masked, and of the
/// query only `_action` and `version`, so a lock and an unlock stay apart and no lock handle is
/// kept.
fn step_key(method: &str, uri: &str, names: &[String]) -> String {
    let (path, query) = uri.split_once('?').unwrap_or((uri, ""));
    let path = names
        .iter()
        .fold(path.to_owned(), |path, name| mask(&path, name));
    let kept: Vec<&str> = query
        .split('&')
        .filter(|parameter| {
            KEPT_PARAMETERS.contains(&parameter.split_once('=').map_or("", |(key, _)| key))
        })
        .collect();
    let query = if kept.is_empty() {
        String::new()
    } else {
        format!("?{}", kept.join("&"))
    };

    format!("{method} {path}{query}")
}

/// Replaces every occurrence of `name`, in any letter case, with [`NAME_MASK`].
fn mask(text: &str, name: &str) -> String {
    let needle = name.to_ascii_lowercase();

    if needle.is_empty() {
        return text.to_owned();
    }

    let haystack = text.to_ascii_lowercase();
    let mut masked = String::with_capacity(text.len());
    let mut from = 0;

    while let Some(found) = haystack[from..].find(&needle) {
        let start = from + found;

        masked.push_str(&text[from..start]);
        masked.push_str(NAME_MASK);

        from = start + needle.len();
    }

    masked.push_str(&text[from..]);

    masked
}

/// Whether a reply status is the 2xx band. A non-2xx reply is often the expected answer (a class
/// proof answers 404 for a class that is gone), so the trace reports it and never calls it a
/// failure.
fn is_success(status: u16) -> bool {
    (200..=299).contains(&status)
}

fn millis(elapsed: Duration) -> u64 {
    u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
}

fn backend_token(backend: BackendKind) -> &'static str {
    match backend {
        BackendKind::AdtHttp => "adt-http",
        BackendKind::RfcSadt => "rfc-sadt",
    }
}

fn end_token(end: &RunnerEnd) -> &'static str {
    match end {
        RunnerEnd::Posted(_) => "posted",
        RunnerEnd::PostUncertain(_) => "post-uncertain",
        RunnerEnd::Rejected(_) => "rejected",
        RunnerEnd::Stop(_) => "stop",
        RunnerEnd::Interrupted => "interrupted",
        RunnerEnd::NotStarted(_) => "not-started",
    }
}

/// A session of a traced cycle: it times and counts what the inner session does and changes
/// nothing else, so every one of the eight trait methods must forward.
struct Traced {
    log: TraceLog,
    inner: Box<dyn SadtTransport>,
}

impl SadtTransport for Traced {
    fn request(&mut self, request: Request) -> Result<Response, TransportError> {
        let (method, uri) = (request.method.clone(), request.uri.clone());
        let started = Instant::now();
        let result = self.inner.request(request);

        self.log.sent(&method, &uri, &result, started.elapsed());

        result
    }

    fn close(&mut self) -> Result<(), TransportError> {
        let started = Instant::now();
        let result = self.inner.close();

        self.log.closed(started.elapsed());

        result
    }

    fn supports_request_timeout(&self) -> bool {
        self.inner.supports_request_timeout()
    }

    fn request_within(
        &mut self,
        request: Request,
        limit: Duration,
    ) -> Result<Response, TransportError> {
        let (method, uri) = (request.method.clone(), request.uri.clone());
        let started = Instant::now();
        let result = self.inner.request_within(request, limit);

        self.log.sent(&method, &uri, &result, started.elapsed());

        result
    }

    fn stateful_supported(&self) -> Option<bool> {
        self.inner.stateful_supported()
    }

    fn uses_single_byte_characters(&self) -> bool {
        self.inner.uses_single_byte_characters()
    }

    fn read_table_function(&mut self, call: &TableCall) -> Result<TableRows, TransportError> {
        self.inner.read_table_function(call)
    }

    fn system_info(&mut self) -> Result<SystemInfo, TransportError> {
        self.inner.system_info()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_summary_names_the_last_generated_name() {
        let log = TraceLog::new();
        let line = |log: &TraceLog| {
            log.summary(
                BackendKind::AdtHttp,
                PostTransport::Http,
                &RunnerEnd::Interrupted,
                Duration::ZERO,
            )
        };

        let empty = line(&log);

        assert!(
            empty.starts_with(&format!("{SUMMARY_PREFIX}name=- ")),
            "{empty}"
        );

        log.name("YTEST_ABAPREACH_RUN_AB12CD34");
        log.name("YTEST_ABAPREACH_RUN_CD34EF56");

        let last = line(&log);

        assert!(
            last.contains(" name=YTEST_ABAPREACH_RUN_CD34EF56 "),
            "{last}"
        );
    }

    #[test]
    fn only_the_exact_env_value_one_turns_the_trace_on() {
        assert!(enabled(Some("1")));
        assert!(!enabled(None));
        assert!(!enabled(Some("")));
        assert!(!enabled(Some("true")));
        assert!(!enabled(Some("yes")));
        assert!(!enabled(Some("1 ")));
    }

    #[test]
    fn the_step_key_masks_the_name_and_keeps_only_action_and_version() {
        let names = vec!["YCL_ABAPREACH_RUN_AB12CD34".to_owned()];
        let class = "/sap/bc/adt/oo/classes/ycl_abapreach_run_ab12cd34";
        let masked = "/sap/bc/adt/oo/classes/<N>";

        assert_eq!(
            step_key(
                "PUT",
                &format!("{class}/source/main?lockHandle=X&corrNr=Y"),
                &names
            ),
            format!("PUT {masked}/source/main")
        );
        assert_eq!(
            step_key(
                "POST",
                &format!("{class}?_action=LOCK&accessMode=MODIFY"),
                &names
            ),
            format!("POST {masked}?_action=LOCK")
        );
        assert_eq!(
            step_key(
                "GET",
                &format!("{class}/source/main?version=inactive"),
                &names
            ),
            format!("GET {masked}/source/main?version=inactive")
        );
        // The classrun path carries the name in upper case, and only the name changes.
        assert_eq!(
            step_key(
                "POST",
                "/sap/bc/adt/oo/classrun/YCL_ABAPREACH_RUN_AB12CD34",
                &names
            ),
            "POST /sap/bc/adt/oo/classrun/<N>"
        );
        assert_eq!(
            step_key("GET", "/sap/bc/adt/discovery", &names),
            "GET /sap/bc/adt/discovery"
        );
        assert_eq!(
            step_key(
                "POST",
                "/sap/bc/adt/datapreview/ddic?rowNumber=1&ddicEntityName=T000",
                &names
            ),
            "POST /sap/bc/adt/datapreview/ddic"
        );
    }

    struct Stub;

    impl SadtTransport for Stub {
        fn request(&mut self, request: Request) -> Result<Response, TransportError> {
            Ok(Response::text(299, &request.uri))
        }

        fn close(&mut self) -> Result<(), TransportError> {
            Ok(())
        }

        fn supports_request_timeout(&self) -> bool {
            true
        }

        fn request_within(
            &mut self,
            request: Request,
            limit: Duration,
        ) -> Result<Response, TransportError> {
            Ok(Response::text(201, format!("{} {limit:?}", request.uri)))
        }

        fn stateful_supported(&self) -> Option<bool> {
            Some(true)
        }

        fn uses_single_byte_characters(&self) -> bool {
            true
        }

        fn read_table_function(&mut self, call: &TableCall) -> Result<TableRows, TransportError> {
            Ok(TableRows {
                columns: vec!["TABLE".to_owned()],
                rows: vec![vec![call.table().to_owned()]],
            })
        }

        fn system_info(&mut self) -> Result<SystemInfo, TransportError> {
            Ok(SystemInfo {
                instance: "instance_SID_00".to_owned(),
                host: "host".to_owned(),
                system_id: "SID".to_owned(),
                release: "750".to_owned(),
                kernel: "753".to_owned(),
                database: "HDB".to_owned(),
                invoke_time: Some(Duration::from_millis(1)),
            })
        }
    }

    #[test]
    fn the_traced_transport_forwards_every_trait_method() {
        let log = TraceLog::new();
        let mut traced = log.wrap(Box::new(Stub));

        assert_eq!(traced.request(Request::get("/one")).unwrap().status, 299);
        assert_eq!(
            traced
                .request_within(Request::get("/two"), Duration::from_secs(7))
                .unwrap()
                .status,
            201
        );
        assert!(traced.supports_request_timeout());
        assert_eq!(traced.stateful_supported(), Some(true));
        assert!(traced.uses_single_byte_characters());
        assert_eq!(traced.system_info().unwrap().system_id, "SID");

        let call = TableCall::for_test("T000", &["MANDT"], &[], 1).unwrap();

        assert_eq!(
            traced.read_table_function(&call).unwrap().rows,
            vec![vec!["T000".to_owned()]]
        );

        assert!(traced.close().is_ok());

        let state = log.state.borrow();

        assert_eq!(state.requests.len(), 2);
        assert_eq!(state.requests[0].uri, "/one");
        assert_eq!(state.requests[1].uri, "/two");
        assert_eq!(state.closes, 1);
        assert_eq!(state.failed, 0);
        assert_eq!(state.non2xx, 0);
    }
}
