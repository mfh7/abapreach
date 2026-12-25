//! Renews the SAP session before its seventeenth request; only for commands that hold no lock and
//! write nothing.

use crate::operation::delete_adt::Opener;
use crate::transport::rfc::SystemInfo;
use crate::transport::{Request, Response, SadtTransport, TransportError};
use std::time::Duration;

/// Requests one session serves before renewal: two pools per request at most, 32 of 36.
pub const REQUESTS_PER_SESSION: usize = 16;

/// Holds the session in use; the typed RFC_READ_TABLE read is not forwarded.
pub struct RenewingSession<'a> {
    first: &'a mut dyn SadtTransport,
    open: &'a mut Opener<'a>,
    renewed: Option<Box<dyn SadtTransport>>,
    requests: usize,
    /// False after `close` or a failed open: no session is in use.
    in_use: bool,
    failure: Option<TransportError>,
    warnings: Vec<String>,
}
impl<'a> RenewingSession<'a> {
    pub fn new(first: &'a mut dyn SadtTransport, open: &'a mut Opener<'a>) -> Self {
        Self {
            first,
            open,
            renewed: None,
            requests: 0,
            in_use: true,
            failure: None,
            warnings: Vec::new(),
        }
    }
    /// `W:` lines of old sessions whose close failed.
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }
    /// The error of a failed session open, kept and returned by every later request.
    pub fn failed_open(&self) -> Option<&TransportError> {
        self.failure.as_ref()
    }
    fn live(&self) -> &dyn SadtTransport {
        self.renewed.as_deref().unwrap_or(&*self.first)
    }
    fn active<T>(&mut self, call: impl FnOnce(&mut dyn SadtTransport) -> T) -> T {
        match self.renewed.as_deref_mut() {
            Some(session) => call(session),
            None => call(&mut *self.first),
        }
    }
    fn unavailable(&self) -> Option<TransportError> {
        let closed = TransportError::Protocol("no session in use".into());
        (!self.in_use).then(|| self.failure.clone().unwrap_or(closed))
    }
    fn send(
        &mut self,
        request: Request,
        limit: Option<Duration>,
    ) -> Result<Response, TransportError> {
        if let Some(error) = self.unavailable() {
            return Err(error);
        }
        if self.requests >= REQUESTS_PER_SESSION && self.live().stateful_supported() != Some(false)
        {
            if let Err(error) = self.active(|session| session.close()) {
                self.warnings
                    .push(format!("W: session close failed: {error}"));
            }
            self.in_use = false;
            let opened = (self.open)().inspect_err(|error| self.failure = Some(error.clone()))?;
            self.renewed = Some(opened);
            self.requests = 0;
            self.in_use = true;
        }
        self.requests += 1;
        self.active(|session| match limit {
            Some(limit) => session.request_within(request, limit),
            None => session.request(request),
        })
    }
}
impl SadtTransport for RenewingSession<'_> {
    fn request(&mut self, request: Request) -> Result<Response, TransportError> {
        self.send(request, None)
    }
    fn close(&mut self) -> Result<(), TransportError> {
        if !self.in_use {
            return Ok(());
        }
        self.in_use = false;
        self.active(|session| session.close())
    }
    fn supports_request_timeout(&self) -> bool {
        self.live().supports_request_timeout()
    }
    fn request_within(
        &mut self,
        request: Request,
        limit: Duration,
    ) -> Result<Response, TransportError> {
        self.send(request, Some(limit))
    }
    fn stateful_supported(&self) -> Option<bool> {
        self.live().stateful_supported()
    }
    fn uses_single_byte_characters(&self) -> bool {
        self.live().uses_single_byte_characters()
    }
    fn system_info(&mut self) -> Result<SystemInfo, TransportError> {
        if let Some(error) = self.unavailable() {
            return Err(error);
        }
        self.active(|session| session.system_info())
    }
}
