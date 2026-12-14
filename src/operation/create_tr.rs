//! The create POST of a transport request (`create TR`, issue #23, design note D v3): the two
//! request shapes and the checks that run before any request is built.

use crate::transport::Request;
use quick_xml::escape::escape;

/// The create collection of a workbench request (measured on 7.58).
pub const PATH_WORKBENCH: &str = "/sap/bc/adt/cts/transports";
pub const TYPE_WORKBENCH: &str =
    "application/vnd.sap.as+xml; charset=UTF-8; dataname=com.sap.ADT.CreateCorrectionRequest";
pub const ACCEPT_WORKBENCH: &str = "text/plain";
/// The organizer collection a customizing request goes to (unmeasured, design note D v3).
pub const PATH_CUSTOMIZING: &str = "/sap/bc/adt/cts/transportrequests";
pub const TYPE_CUSTOMIZING: &str = "text/plain";
pub const ACCEPT_CUSTOMIZING: &str = "application/vnd.sap.adt.transportorganizer.v1+xml";

/// `AS4TEXT` of `E07T` is 60 characters.
const TEXT_MAX: usize = 60;
const USER_MAX: usize = 12;
const PACKAGE_MAX: usize = 30;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RequestType {
    Workbench,
    Customizing,
}

impl RequestType {
    /// `TRFUNCTION` of `E070`.
    pub fn function(self) -> &'static str {
        match self {
            Self::Workbench => "K",
            Self::Customizing => "W",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Workbench => "workbench",
            Self::Customizing => "customizing",
        }
    }
}

#[derive(Clone, Debug)]
pub struct CreateInput {
    pub kind: RequestType,
    pub text: String,
    /// `DEVCLASS` of a workbench request; absent, the body names no package.
    pub package: Option<String>,
    /// The logon user, owner of the request.
    pub user: String,
    /// `YYYYMMDD`: the earliest `AS4DATE` the before and after reads look at.
    pub since: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Verdict {
    /// The one new request that matches.
    Created(String),
    /// A complete refusal and no new request.
    Rejected(String),
    /// Not provable: every matching number is listed, none is chosen.
    Unknown {
        reason: String,
        numbers: Vec<String>,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Outcome {
    pub verdict: Verdict,
    /// What the reply carried, for the evidence of the rc matrix.
    pub reply: String,
}

fn name(value: &str, longest: usize) -> Option<String> {
    let value = value.to_ascii_uppercase();
    let plain =
        |byte: u8| byte.is_ascii_uppercase() || byte.is_ascii_digit() || b"_/".contains(&byte);

    (!value.is_empty() && value.len() <= longest && value.bytes().all(plain)).then_some(value)
}

/// A control character, or one of the two non-characters XML 1.0 forbids (`U+FFFE`, `U+FFFF`); a
/// Rust `str` holds no surrogate. The user and the package are ASCII by `name`, so they cannot
/// carry either.
fn not_xml_text(c: char) -> bool {
    c.is_control() || matches!(c, '\u{FFFE}' | '\u{FFFF}')
}

/// The checks that run before any request: `Err` is a STOP and nothing was sent.
fn checked(input: &CreateInput) -> Result<(String, Option<String>), String> {
    let text = input.text.as_str();

    if text.trim().is_empty() || text.chars().count() > TEXT_MAX || text.chars().any(not_xml_text) {
        return Err(format!(
            "the description must be 1 to {TEXT_MAX} characters without control characters or U+FFFE and U+FFFF"
        ));
    }

    let user = name(&input.user, USER_MAX).ok_or_else(|| {
        format!(
            "the logon user {:?} cannot be used in a request",
            input.user
        )
    })?;
    let package = match (&input.package, input.kind) {
        (Some(_), RequestType::Customizing) => {
            return Err("--package applies to a workbench request only".to_owned());
        }
        (Some(package), _) => Some(
            name(package, PACKAGE_MAX).ok_or_else(|| format!("invalid --package: {package}"))?,
        ),
        (None, _) => None,
    };

    if input.since.len() != 8 || !input.since.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(format!("the date {:?} is not YYYYMMDD", input.since));
    }

    Ok((user, package))
}

fn post(input: &CreateInput, user: &str, package: Option<&str>) -> Request {
    let text = escape(input.text.as_str());
    let (path, content_type, accept, body) = match input.kind {
        RequestType::Workbench => (
            PATH_WORKBENCH,
            TYPE_WORKBENCH,
            ACCEPT_WORKBENCH,
            format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
                 <asx:abap xmlns:asx=\"http://www.sap.com/abapxml\" version=\"1.0\">\
                 <asx:values><DATA>{}<REQUEST_TEXT>{text}</REQUEST_TEXT><REF></REF>\
                 <OPERATION>I</OPERATION></DATA></asx:values></asx:abap>",
                package.map_or_else(String::new, |package| format!(
                    "<DEVCLASS>{package}</DEVCLASS>"
                ))
            ),
        ),
        RequestType::Customizing => (
            PATH_CUSTOMIZING,
            TYPE_CUSTOMIZING,
            ACCEPT_CUSTOMIZING,
            format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
                 <tm:root xmlns:tm=\"http://www.sap.com/cts/adt/tm\" tm:useraction=\"newrequest\">\
                 <tm:request tm:desc=\"{text}\" tm:type=\"W\" tm:cts_project=\"\">\
                 <tm:task tm:owner=\"{user}\"/></tm:request></tm:root>"
            ),
        ),
    };
    let mut request = Request::post(path, body.into_bytes());

    request
        .headers
        .insert("Content-Type".to_owned(), content_type.to_owned());
    request
        .headers
        .insert("Accept".to_owned(), accept.to_owned());

    request
}

/// No request is sent.
pub fn create_request(input: &CreateInput) -> Result<Request, String> {
    let (user, package) = checked(input)?;

    Ok(post(input, &user, package.as_deref()))
}
