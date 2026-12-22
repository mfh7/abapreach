//! Converts an SE37 include-format function module source (`FUNCTION <name>.` followed by a `*"`
//! header block) into the ADT spelling a checkrun accepts. Every line keeps its index, so a
//! message row is still the file's own row.

const HEADER: &str = "*\"";
const PRAGMA: &str = "##ADT_PARAMETER_UNTYPED";
const SECTIONS: [&str; 6] = [
    "IMPORTING",
    "EXPORTING",
    "CHANGING",
    "TABLES",
    "EXCEPTIONS",
    "RAISING",
];

/// The ADT spelling of `lines`, or `lines` unchanged when they do not hold the include header
/// shape; `check_deploy_source` then refuses the remaining `*"` line with its own text.
pub(crate) fn adt_spelling(lines: &[String]) -> Vec<String> {
    let Some(first) = lines.iter().position(|l| l.starts_with(HEADER)) else {
        return lines.to_vec();
    };
    let end = first
        + lines[first..]
            .iter()
            .take_while(|l| l.starts_with(HEADER))
            .count();
    let mut k = first;
    while k > 0 && lines[k - 1].trim().is_empty() {
        k -= 1;
    }
    let Some((prefix, comment, cr)) = k.checked_sub(1).and_then(|i| function_line(&lines[i]))
    else {
        return lines.to_vec();
    };
    let mut bodies: Vec<String> = lines[first..end].iter().map(|l| header_body(l)).collect();
    let entries = entries(&bodies);
    for (section, rows) in &entries {
        rewrite_entry(&mut bodies, section, rows);
    }
    let mut out = lines.to_vec();
    if let Some(&last) = entries.last().and_then(|(_, rows)| rows.last()) {
        let line = bodies[last].trim_end().trim_end_matches('.').to_owned();
        bodies[last] = format!(
            "{line}.{}",
            comment.map_or(String::new(), |c| format!(" {c}"))
        );
        out[k - 1] = format!("{prefix}{}", if cr { "\r" } else { "" });
    }
    for (offset, body) in bodies.into_iter().enumerate() {
        let cr = lines[first + offset].ends_with('\r');
        out[first + offset] = if cr { format!("{body}\r") } else { body };
    }
    out
}

/// One header line without its `*"`; the title and rule lines become empty.
fn header_body(line: &str) -> String {
    let body = line.strip_suffix('\r').unwrap_or(line);
    if body.starts_with("*\"*\"") || body.starts_with("*\"-") {
        return String::new();
    }
    body.strip_prefix(HEADER).unwrap_or(body).to_owned()
}

/// The `FUNCTION <name>` prefix, its trailing comment and whether the line ends with CR.
fn function_line(line: &str) -> Option<(String, Option<String>, bool)> {
    let (body, cr) = (
        line.strip_suffix('\r').unwrap_or(line),
        line.ends_with('\r'),
    );
    let (code, comment) = body.split_once('"').map_or((body, None), |(code, rest)| {
        (code, Some(format!("\"{rest}")))
    });
    let prefix = code.trim_end().strip_suffix('.')?.trim_end();
    let words: Vec<&str> = prefix.split_whitespace().collect();
    (words.len() == 2 && words[0].eq_ignore_ascii_case("FUNCTION"))
        .then(|| (prefix.to_owned(), comment, cr))
}

/// The entries as (section, its line indexes); a line deeper than the first entry of its section
/// continues the entry above it.
fn entries(bodies: &[String]) -> Vec<(&'static str, Vec<usize>)> {
    let mut entries: Vec<(&'static str, Vec<usize>)> = Vec::new();
    let (mut section, mut base) = (None, None);
    for (index, body) in bodies.iter().enumerate() {
        let trimmed = body.trim();
        if trimmed.is_empty() {
            continue;
        }
        let indent = body.len() - body.trim_start().len();
        if base.is_some_and(|base| indent > base) {
            entries.last_mut().expect("an entry").1.push(index);
            continue;
        }
        if let Some(word) = SECTIONS
            .iter()
            .copied()
            .find(|w| trimmed.eq_ignore_ascii_case(w))
        {
            (section, base) = (Some(word), None);
            continue;
        }
        let Some(current) = section else { continue };
        base = base.or(Some(indent));
        entries.push((current, vec![index]));
    }
    entries
}

/// Rewrites one entry to ADT spelling; each word keeps the line and the gaps around it, so text
/// added at the name stays on the name line and text added at the end on the last line.
fn rewrite_entry(bodies: &mut [String], section: &str, rows: &[usize]) {
    let mut words = split_entry(bodies, rows);
    let parameter = matches!(section, "IMPORTING" | "EXPORTING" | "CHANGING");
    let tables = section == "TABLES";
    let mut untyped = false;
    if (parameter || tables) && !words.is_empty() {
        let mut name = words[0].2.clone();
        if let Some(inner) = reference_name(&name) {
            name = inner.to_owned();
        }
        let typed = words.get(1).is_some_and(|w| {
            w.2.eq_ignore_ascii_case("TYPE")
                || w.2.eq_ignore_ascii_case("LIKE")
                || (tables && w.2.eq_ignore_ascii_case("STRUCTURE"))
        });
        if tables
            && words
                .get(1)
                .is_some_and(|w| w.2.eq_ignore_ascii_case("STRUCTURE"))
        {
            words[1].2 = "LIKE".to_owned();
        }
        if words
            .get(1)
            .is_some_and(|w| w.2.eq_ignore_ascii_case("LIKE"))
            && words.len() > 4
            && words[3].2.eq_ignore_ascii_case("STRUCTURE")
        {
            words.drain(3..=4);
        }
        if !typed {
            untyped = true;
            name.push_str(if parameter {
                " TYPE any"
            } else {
                " TYPE STANDARD TABLE"
            });
        }
        words[0].2 = name;
    }
    if untyped && let Some(last) = words.last_mut() {
        last.2.push_str(&format!(" {PRAGMA}"));
    }
    for &row in rows {
        let trail = bodies[row][bodies[row].trim_end().len()..].to_owned();
        let line: String = words
            .iter()
            .filter(|word| word.0 == row)
            .map(|(_, gap, text)| format!("{gap}{text}"))
            .collect();
        bodies[row] = format!("{line}{trail}");
    }
}

/// Splits the entry lines into (line, whitespace before, word); a quoted literal keeps its
/// spaces in one word.
fn split_entry(bodies: &[String], rows: &[usize]) -> Vec<(usize, String, String)> {
    let mut words = Vec::new();
    for &line in rows {
        let (mut gap, mut text, mut quote) = (String::new(), String::new(), None::<char>);
        for character in bodies[line].chars() {
            if quote.is_none() && character.is_whitespace() {
                if !text.is_empty() {
                    words.push((line, std::mem::take(&mut gap), std::mem::take(&mut text)));
                }
                gap.push(character);
            } else {
                match quote {
                    Some(open) if character == open => quote = None,
                    None if matches!(character, '\'' | '`' | '|') => quote = Some(character),
                    _ => {}
                }
                text.push(character);
            }
        }
        if !text.is_empty() {
            words.push((line, gap, text));
        }
    }
    words
}

fn reference_name(text: &str) -> Option<&str> {
    let head = text.get(..10)?;
    let inner = text.strip_suffix(')')?.get(10..)?;
    (head.eq_ignore_ascii_case("REFERENCE(") && !inner.is_empty()).then_some(inner)
}
