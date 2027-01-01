//! Neutral test data guard: fails when a tracked file holds a non-neutral transport number,
//! a bracketed ten-digit number, a feed user outside the allowlist, or a transport title
//! outside the allowlist.

use std::ffi::OsStr;
use std::fmt;
use std::fs;
use std::path::Path;
use std::process::Command;

const RULE_TRANSPORT_NUMBER: &str = "transport number";
const RULE_BRACKETED_NUMBER: &str = "bracketed ten-digit number";
const RULE_FEED_USER: &str = "feed user";
const RULE_TRANSPORT_TITLE: &str = "transport title";

const ALLOWED_USERS: &[&str] = &[
    "DEVUSER",
    "DEV USER",
    "TESTUSER",
    "OTHER",
    "OTHERUSER",
    "OWNER",
    "user",
    "DEV",
    "A",
    "ANNA",
    "SAP",
    "SAP SE",
    "***",
    "",
];

const ALLOWED_TITLES: &[&str] = &[
    "First sample change",
    "Second sample change",
    "first",
    "second",
    "a",
    "b",
    "&unknown;",
];

const ENTRY_CLOSINGS: [&[u8]; 2] = [b"</entry>", b"</atom:entry>"];

// Limits: this guard cannot recognise private object names, and rule 3 sees users only in
// feed elements and the three attributes.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Finding {
    file: String,
    line: usize,
    rule: &'static str,
}

impl fmt::Display for Finding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}: {}", self.file, self.line, self.rule)
    }
}

fn find_from(haystack: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    if from > haystack.len() || needle.is_empty() {
        return None;
    }
    haystack[from..]
        .windows(needle.len())
        .position(|window| window == needle)
        .map(|position| from + position)
}

fn find_all<'a>(bytes: &'a [u8], needle: &'a [u8]) -> impl Iterator<Item = usize> + 'a {
    let mut from = 0;
    std::iter::from_fn(move || {
        let at = find_from(bytes, from, needle)?;
        from = at + needle.len();
        Some(at)
    })
}

fn rfind(bytes: &[u8], needle: &[u8]) -> Option<usize> {
    bytes
        .windows(needle.len())
        .rposition(|window| window == needle)
}

fn line_of(bytes: &[u8], offset: usize) -> usize {
    1 + bytes[..offset]
        .iter()
        .filter(|&&byte| byte == b'\n')
        .count()
}

fn push_finding(
    findings: &mut Vec<Finding>,
    file: &str,
    bytes: &[u8],
    offset: usize,
    rule: &'static str,
) {
    findings.push(Finding {
        file: file.to_owned(),
        line: line_of(bytes, offset),
        rule,
    });
}

fn normalize_user(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len());
    let mut pending_space = false;
    let mut i = 0;
    while i < raw.len() {
        let escaped_whitespace =
            raw[i] == b'\\' && i + 1 < raw.len() && matches!(raw[i + 1], b'n' | b't' | b'r');
        if escaped_whitespace || raw[i].is_ascii_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            i += if escaped_whitespace { 2 } else { 1 };
        } else {
            if pending_space {
                out.push(b' ');
                pending_space = false;
            }
            out.push(raw[i]);
            i += 1;
        }
    }
    if out.starts_with(b"<![CDATA[") && out.ends_with(b"]]>") {
        return normalize_user(&out[9..out.len() - 3]);
    }
    out
}

fn user_allowed(value: &[u8]) -> bool {
    if ALLOWED_USERS
        .iter()
        .any(|allowed| value == allowed.as_bytes())
    {
        return true;
    }
    let Some(inner) = value
        .strip_prefix(b"{")
        .and_then(|inner| inner.strip_suffix(b"}"))
    else {
        return false;
    };
    !inner.contains(&b'{') && !inner.contains(&b'}')
}

fn title_allowed(value: &[u8]) -> bool {
    ALLOWED_TITLES
        .iter()
        .any(|allowed| value == allowed.as_bytes())
}

/// Checks the text between an opening and the nearest `close`; no `close` is a finding.
fn check_value(
    (file, bytes): (&str, &[u8]),
    (at, start): (usize, usize),
    close: &[u8],
    rule: &'static str,
    allowed: impl Fn(&[u8]) -> bool,
    findings: &mut Vec<Finding>,
) {
    let value = find_from(bytes, start, close).map(|end| &bytes[start..end]);
    if !value.is_some_and(allowed) {
        push_finding(findings, file, bytes, at, rule);
    }
}

/// The opening quote of an attribute value that starts at `at`, and where the value starts.
fn opening_quote(bytes: &[u8], at: usize) -> Option<(&[u8], usize)> {
    let length = usize::from(bytes.get(at) == Some(&b'\\')) + 1;
    let quote = bytes.get(at..at + length)?;
    matches!(quote[length - 1], b'"' | b'\'').then_some((quote, at + length))
}

/// Skips real white space and the written forms `\n`, `\t` and `\r`.
fn skip_space(bytes: &[u8], mut at: usize) -> usize {
    loop {
        match bytes.get(at..) {
            Some([b'\\', b'n' | b't' | b'r', ..]) => at += 2,
            Some([byte, ..]) if byte.is_ascii_whitespace() => at += 1,
            _ => return at,
        }
    }
}

fn check_transport_numbers(file: &str, bytes: &[u8], findings: &mut Vec<Finding>) {
    let mut i = 0;
    while i + 10 <= bytes.len() {
        let starts_token = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
        let ends_token = i + 10 == bytes.len() || !bytes[i + 10].is_ascii_alphanumeric();
        let candidate = bytes[i].is_ascii_alphabetic()
            && bytes[i + 1].is_ascii_alphanumeric()
            && bytes[i + 2].is_ascii_alphanumeric()
            && (bytes[i + 3] == b'K' || bytes[i + 3] == b'k')
            && bytes[i + 4..i + 10]
                .iter()
                .all(|byte| byte.is_ascii_digit())
            && starts_token
            && ends_token;
        if candidate {
            let digits = bytes[i + 4..i + 10]
                .iter()
                .fold(0u32, |number, byte| number * 10 + u32::from(byte - b'0'));
            if !(1..=999).contains(&digits) && !(900_000..=900_999).contains(&digits) {
                push_finding(findings, file, bytes, i, RULE_TRANSPORT_NUMBER);
            }
            i += 10;
        } else {
            i += 1;
        }
    }
}

fn check_bracketed_numbers(file: &str, bytes: &[u8], findings: &mut Vec<Finding>) {
    let mut i = 0;
    while i + 12 <= bytes.len() {
        let candidate = bytes[i] == b'['
            && bytes[i + 11] == b']'
            && bytes[i + 1..i + 11]
                .iter()
                .all(|byte| byte.is_ascii_digit());
        if candidate {
            push_finding(findings, file, bytes, i, RULE_BRACKETED_NUMBER);
            i += 12;
        } else {
            i += 1;
        }
    }
}

fn check_feed_users(file: &str, bytes: &[u8], findings: &mut Vec<Finding>) {
    let user = |value: &[u8]| user_allowed(&normalize_user(value));
    let mut check = |span: (usize, usize), close: &[u8]| {
        check_value((file, bytes), span, close, RULE_FEED_USER, user, findings);
    };
    let atom = concat!("<atom:", "name>");
    let atom_close = concat!("</atom:", "name>");
    for at in find_all(bytes, atom.as_bytes()) {
        check((at, at + atom.len()), atom_close.as_bytes());
    }
    let author = concat!("<auth", "or>");
    let name_open = concat!("<na", "me>");
    let name_close = concat!("</", "name>");
    for at in find_all(bytes, author.as_bytes()) {
        let name = skip_space(bytes, at + author.len());
        if bytes[name..].starts_with(name_open.as_bytes()) {
            check((name, name + name_open.len()), name_close.as_bytes());
        }
    }
    for attribute in [
        concat!("responsible", "="),
        concat!("changedBy", "="),
        concat!("createdBy", "="),
    ] {
        for at in find_all(bytes, attribute.as_bytes()) {
            if let Some((quote, start)) = opening_quote(bytes, at + attribute.len()) {
                check((at, start), quote);
            }
        }
    }
}

fn entry_openings(bytes: &[u8]) -> impl Iterator<Item = (usize, usize)> + '_ {
    [concat!("<en", "try"), concat!("<atom:", "entry")]
        .into_iter()
        .flat_map(move |open| {
            let open = open.as_bytes();
            find_all(bytes, open).filter_map(move |start| {
                let after = start + open.len();
                let delimiter = *bytes.get(after)?;
                if delimiter != b'>' && !delimiter.is_ascii_whitespace() {
                    return None;
                }
                let tag_end = find_from(bytes, after, b">")?;
                (bytes[tag_end - 1] != b'/').then_some((start, tag_end + 1))
            })
        })
}

fn enclosing_entry(bytes: &[u8], at: usize) -> Option<(usize, usize)> {
    let before = &bytes[..at];
    let open = entry_openings(before).max_by_key(|&(start, _)| start)?;
    let closed = ENTRY_CLOSINGS
        .iter()
        .any(|close| find_from(before, open.0, close).is_some());
    (!closed).then_some(open)
}

fn check_transport_titles(file: &str, bytes: &[u8], findings: &mut Vec<Finding>) {
    let relation = concat!("relations/", "transport/request");
    let title_attr = concat!("title", "=");
    let rule = RULE_TRANSPORT_TITLE;
    let check = |span: (usize, usize), close: &[u8], findings: &mut Vec<Finding>| {
        check_value((file, bytes), span, close, rule, title_allowed, findings);
    };
    for at in find_all(bytes, relation.as_bytes()) {
        let start = rfind(&bytes[..at], b"<").unwrap_or(at);
        let end = find_from(bytes, at, b">").unwrap_or(bytes.len());
        for offset in find_all(&bytes[start..end], title_attr.as_bytes()) {
            let title = start + offset;
            if let Some((quote, value)) = opening_quote(bytes, title + title_attr.len()) {
                check((title, value), quote, findings);
            }
        }
        let Some((_, content)) = enclosing_entry(bytes, at) else {
            continue;
        };
        let close = ENTRY_CLOSINGS
            .iter()
            .filter_map(|close| find_from(bytes, at, close))
            .min();
        let Some(close) = close else {
            push_finding(findings, file, bytes, at, rule);
            continue;
        };
        for (open, close_tag) in [
            (concat!("<ti", "tle"), concat!("</title", ">")),
            (concat!("<atom:", "title"), concat!("</atom:", "title>")),
        ] {
            let open = open.as_bytes();
            for offset in find_all(&bytes[content..close], open) {
                let title = content + offset;
                let after = title + open.len();
                let valid = bytes
                    .get(after)
                    .is_some_and(|b| matches!(b, b'>' | b'/') || b.is_ascii_whitespace());
                if !valid {
                    continue;
                }
                let value_start = find_from(&bytes[..close], after, b">")
                    .map_or(bytes.len(), |tag_end| tag_end + 1);
                check((title, value_start), close_tag.as_bytes(), findings);
            }
        }
    }
}

fn scan_bytes(file: &str, bytes: &[u8]) -> Vec<Finding> {
    let mut findings = Vec::new();
    check_transport_numbers(file, bytes, &mut findings);
    check_bracketed_numbers(file, bytes, &mut findings);
    check_feed_users(file, bytes, &mut findings);
    check_transport_titles(file, bytes, &mut findings);
    findings
}

fn list_files(
    program: &OsStr,
    directory: &Path,
    extra_args: &[&OsStr],
) -> Result<Vec<String>, String> {
    let mut command = Command::new(program);
    command.current_dir(directory);
    for argument in extra_args {
        command.arg(argument);
    }
    command.args(["ls-files", "-z"]);
    let output = command
        .output()
        .map_err(|error| format!("cannot start git: {error}"))?;
    if !output.status.success() {
        return Err(format!("git ls-files failed: {}", output.status));
    }
    let files: Vec<String> = output
        .stdout
        .split(|&byte| byte == 0)
        .filter(|entry| !entry.is_empty())
        .map(|entry| String::from_utf8_lossy(entry).into_owned())
        .collect();
    if files.is_empty() {
        return Err("git ls-files returned no files".to_owned());
    }
    Ok(files)
}

fn scan_tracked_tree() -> Result<Vec<Finding>, String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let files = list_files(OsStr::new("git"), root, &[])?;
    let mut findings = Vec::new();
    for file in files {
        let bytes =
            fs::read(root.join(&file)).map_err(|error| format!("cannot read {file}: {error}"))?;
        findings.extend(scan_bytes(&file, &bytes));
    }
    findings.extend(scan_bytes(
        "tests/neutral_data_test.rs",
        include_bytes!("neutral_data_test.rs"),
    ));
    Ok(findings)
}

#[test]
fn the_tracked_tree_holds_only_neutral_data() {
    let findings = scan_tracked_tree().expect("the tracked file list must be readable");
    let shown: Vec<String> = findings.iter().map(ToString::to_string).collect();
    assert!(findings.is_empty(), "{}", shown.join("\n"));
}

fn feed_user(user: &str) -> String {
    format!("<atom:{0}>{user}</atom:{0}>", "name")
}

fn transport_link(title: &str) -> String {
    format!(
        "<atom:link rel=\"relations/{}\" title=\"{title}\"/>",
        "transport/request"
    )
}

fn transport_entry(title: &str) -> String {
    let link = transport_link(title);
    format!("<atom:entry>{link}<atom:title>{title}</atom:title></atom:entry>")
}

#[test]
fn each_rule_finds_its_bad_sample() {
    let number = concat!("ZX9", "K123456");
    let bracketed = concat!("[1234", "567890]");
    let (user, title) = ("MALLORY", "PRIVATE");
    let lines = format!("<{}>\n  <name>{user}</name>", "author");
    let written = format!("\n<{}>\\n  <name>{user}</name>", "author");
    let bad_title = format!("\n{}", transport_entry(title));
    let bad_samples = [
        (RULE_TRANSPORT_NUMBER, number, format!("\n{number}")),
        (RULE_BRACKETED_NUMBER, bracketed, format!("\n{bracketed}")),
        (RULE_FEED_USER, user, format!("\n{}", feed_user(user))),
        (RULE_FEED_USER, user, lines),
        (RULE_FEED_USER, user, written),
        (RULE_TRANSPORT_TITLE, title, bad_title),
    ];
    for (rule, value, sample) in bad_samples {
        let findings = scan_bytes("sample.txt", sample.as_bytes());
        assert!(!findings.is_empty(), "no finding for {rule}");
        assert!(findings.iter().all(|finding| finding.rule == rule));
        assert!(findings.iter().all(|finding| finding.line == 2), "bad line");
        let expected = if rule == RULE_TRANSPORT_TITLE { 2 } else { 1 };
        assert_eq!(findings.len(), expected, "wrong finding count for {rule}");
        for finding in findings {
            let shown = finding.to_string();
            assert!(!shown.contains(value), "finding leaked a value");
            assert!(shown.starts_with("sample.txt:2: "), "bad text");
            assert!(shown.ends_with(rule), "finding lacks its rule");
        }
    }
}

#[test]
fn each_rule_passes_its_neutral_sample() {
    let closed_entry = "<entry><title>PRIVATE</title></entry>";
    let neutral_samples = [
        "HD1K900001".to_owned(),
        "[123456789]".to_owned(),
        feed_user("DEVUSER"),
        transport_entry("First sample change"),
        format!("{closed_entry}{}", transport_link("a")),
    ];
    for sample in neutral_samples {
        let findings = scan_bytes("sample.txt", sample.as_bytes());
        assert!(findings.is_empty(), "{findings:?}");
    }
}

#[test]
fn both_edges_of_both_transport_ranges() {
    let cases = [
        ("000000", true),
        ("000001", false),
        ("000999", false),
        ("001000", true),
        ("899999", true),
        ("900000", false),
        ("900999", false),
        ("901000", true),
    ];
    for (digits, must_find) in cases {
        let sample = format!("neutral HD1K{digits}");
        let findings = scan_bytes("sample.txt", sample.as_bytes());
        assert_eq!(findings.len(), usize::from(must_find), "bad range edge");
        if must_find {
            assert_eq!(findings[0].rule, RULE_TRANSPORT_NUMBER);
            assert_eq!(findings[0].line, 1);
        }
    }
}

#[test]
fn a_missing_git_a_failed_command_and_an_empty_list_are_errors() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let missing_program = list_files(OsStr::new("anjir-no-such-git-program"), root, &[]);
    assert!(missing_program.is_err(), "missing program must be an error");
    let temp = tempfile::tempdir().expect("temp dir");
    let missing_dir = temp.path().join("no-such-git-dir");
    let git_dir_args = [OsStr::new("--git-dir"), missing_dir.as_os_str()];
    let failed = list_files(OsStr::new("git"), root, &git_dir_args);
    assert!(failed.is_err(), "a failed git command must be an error");
    let empty = tempfile::tempdir().expect("temp dir");
    let init = Command::new("git")
        .current_dir(empty.path())
        .args(["init", "-q"])
        .output()
        .expect("git init");
    assert!(init.status.success(), "git init failed");
    let empty_list = list_files(OsStr::new("git"), empty.path(), &[]);
    assert!(empty_list.is_err(), "an empty file list must be an error");
}

#[test]
fn earlier_text_never_hides_a_bad_user_or_title() {
    let prefixes = [
        "fn f() -> Option<&'static str> {}\n",
        "let a = \"a < b\";\n",
        concat!("let a = \"<", "--text anjir2\";\n"),
    ];
    let samples = [
        (RULE_FEED_USER, feed_user("MALLORY")),
        (RULE_TRANSPORT_TITLE, transport_link("PRIVATE")),
    ];
    for prefix in prefixes {
        for (rule, sample) in &samples {
            let findings = scan_bytes("sample.txt", format!("{prefix}{sample}").as_bytes());
            assert_eq!(findings.len(), 1, "{prefix}");
            assert_eq!((findings[0].line, findings[0].rule), (2, *rule), "{prefix}");
        }
    }
}

#[test]
fn a_value_without_an_end_is_a_finding() {
    let entry = transport_entry("a").replace("</atom:entry>", "");
    let link = transport_link("a").replace("\"/>", "");
    let samples = [
        (RULE_FEED_USER, feed_user("DEVUSER").replace("</", "")),
        (RULE_FEED_USER, format!("<{}><name>DEVUSER", "author")),
        (RULE_FEED_USER, format!("{}=\"DEVUSER", "responsible")),
        (RULE_TRANSPORT_TITLE, link),
        (RULE_TRANSPORT_TITLE, entry),
    ];
    for (rule, sample) in samples {
        let findings = scan_bytes("sample.txt", sample.as_bytes());
        assert_eq!(findings.len(), 1, "{rule}");
        assert_eq!(findings[0].rule, rule);
    }
}
