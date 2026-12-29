//! The `MSAG` runner payload: every text reaches the document unchanged, only base64 lines
//! reach the class source, and a broken value stops before a connection.

use abapreach::operation::payload::{MsagMessage, MsagRequest, encode_msag};
use abapreach::operation::runner_template::{
    CORE_ONLY, NAME_PLACEHOLDER, generate, payload_literal, template_lines,
};

const NONCE: &str = "0123456789ABCDEF0123456789ABCDEF";
const RUNNER: &str = "YCL_ABAPREACH_RUN_AB12CD34";

fn base64_decode(text: &str) -> Vec<u8> {
    let value = |c: u8| -> u32 {
        match c {
            b'A'..=b'Z' => u32::from(c - b'A'),
            b'a'..=b'z' => u32::from(c - b'a') + 26,
            b'0'..=b'9' => u32::from(c - b'0') + 52,
            b'+' => 62,
            b'/' => 63,
            _ => panic!("byte {c} outside the base64 alphabet"),
        }
    };
    let bytes = text.as_bytes();
    assert_eq!(bytes.len() % 4, 0, "padded base64 has a multiple of 4");
    let mut out = Vec::new();

    for quad in bytes.chunks(4) {
        let pad = quad.iter().filter(|&&c| c == b'=').count();
        let mut acc = 0u32;
        for &c in &quad[..4 - pad] {
            acc = (acc << 6) | value(c);
        }
        acc <<= 6 * pad as u32;
        let triple = [(acc >> 16) as u8, (acc >> 8) as u8, acc as u8];
        out.extend_from_slice(&triple[..3 - pad]);
    }

    out
}

fn document(lines: &[String]) -> Vec<String> {
    String::from_utf8(base64_decode(&lines.concat()))
        .expect("document is UTF-8")
        .lines()
        .map(str::to_owned)
        .collect()
}

fn request<'a>(messages: &'a [MsagMessage<'a>]) -> MsagRequest<'a> {
    MsagRequest {
        nonce: NONCE,
        user: "DEVUSER",
        expires: "20261120103045",
        name: "ZMSG",
        language: "E",
        package: "ZPKG",
        tr: Some("ZREQ"),
        messages,
    }
}

#[test]
fn the_msag_payload_carries_every_text_unchanged_and_no_text_reaches_a_code_line() {
    let text = "It's `a` {b} | c & d = e ä";
    let messages = [
        MsagMessage {
            number: "001",
            text,
        },
        MsagMessage {
            number: "002",
            text: "Second",
        },
    ];
    let lines = encode_msag(&request(&messages)).expect("encoded");

    assert!(lines.iter().all(|line| {
        !line.is_empty()
            && line.len() <= 200
            && line
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
    }));
    assert_eq!(
        document(&lines),
        [
            "FORMAT=1",
            &format!("NONCE={NONCE}"),
            "MODE=MSAG",
            "USER=DEVUSER",
            "EXPIRES=20261120103045",
            "NAME=ZMSG",
            "LANG=E",
            "PACKAGE=ZPKG",
            "TR=ZREQ",
            &format!("MSG=001={text}"),
            "MSG=002=Second",
        ]
    );

    let source = generate(&CORE_ONLY, RUNNER, &lines).expect("generated");
    let mut literals = Vec::new();
    let mut code = Vec::new();

    for line in source.lines() {
        match payload_literal(line) {
            Some(literal) => literals.push(literal.to_owned()),
            None => code.push(line.replace(RUNNER, NAME_PLACEHOLDER)),
        }
    }

    assert_eq!(literals, lines);
    assert_eq!(code, template_lines(&CORE_ONLY));
    assert!(code.iter().all(|line| !line.contains(text)));
    assert!(code.iter().all(|line| !line.contains("Second")));
}

#[test]
fn the_msag_payload_refuses_a_bad_name_number_text_user_or_expiry() {
    let good = [MsagMessage {
        number: "001",
        text: "First",
    }];
    assert!(encode_msag(&request(&good)).is_ok());

    let name_at = format!("Y{}", "A".repeat(19));
    let name_over = format!("Y{}", "A".repeat(20));
    let mut changed = request(&good);
    changed.name = "";
    assert!(encode_msag(&changed).is_err());
    changed.name = "SMSG";
    assert!(encode_msag(&changed).is_err());
    changed.name = &name_over;
    assert!(encode_msag(&changed).is_err());
    changed.name = &name_at;
    assert!(encode_msag(&changed).is_ok());

    let mut changed = request(&good);
    changed.language = "e";
    assert_eq!(
        encode_msag(&changed).unwrap_err(),
        "master language must be 1 to 1 characters of A-Z 0-9: \"e\""
    );
    changed.language = "E";
    assert!(encode_msag(&changed).is_ok());

    let none: [MsagMessage; 0] = [];
    let short = [MsagMessage {
        number: "01",
        text: "First",
    }];
    let repeated = [
        MsagMessage {
            number: "001",
            text: "First",
        },
        MsagMessage {
            number: "001",
            text: "Other",
        },
    ];
    for bad in [&none[..], &short[..], &repeated[..]] {
        assert!(encode_msag(&request(bad)).is_err());
    }

    let empty = [MsagMessage {
        number: "001",
        text: "",
    }];
    let newline = [MsagMessage {
        number: "001",
        text: "line\nbreak",
    }];
    let control = [MsagMessage {
        number: "001",
        text: "bell\u{7}",
    }];
    let at_73 = "a".repeat(73);
    let over_73 = "a".repeat(74);
    let astral_over = "😀".repeat(37);
    let edge = [MsagMessage {
        number: "001",
        text: &at_73,
    }];
    assert!(encode_msag(&request(&edge)).is_ok());
    for bad in [&empty[..], &newline[..], &control[..]] {
        assert!(encode_msag(&request(bad)).is_err());
    }
    for text in [&over_73, &astral_over] {
        let messages = [MsagMessage {
            number: "001",
            text,
        }];
        assert!(encode_msag(&request(&messages)).is_err());
    }

    let user_over = "A".repeat(13);
    let mut changed = request(&good);
    changed.user = "A_B#C$D&E@F";
    assert!(encode_msag(&changed).is_ok());
    for user in ["", "DEV USER", user_over.as_str()] {
        changed.user = user;
        assert!(encode_msag(&changed).is_err(), "{user:?}");
    }

    let mut changed = request(&good);
    for expires in ["", "2026112010304", "2026112010304x"] {
        changed.expires = expires;
        assert!(encode_msag(&changed).is_err(), "{expires:?}");
    }
}
