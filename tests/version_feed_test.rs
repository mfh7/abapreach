//! The version feed parser: the date, the transport request and the content of an entry, the
//! legacy acceptance of `parse_versions`, and the one closed feed envelope.

use abapreach::adt::{VersionEntry, parse_version_feed, parse_versions};

const FACT1_FEED: &str = r#"<atom:feed xmlns:atom="http://www.w3.org/2005/Atom" xmlns:adtcore="http://www.sap.com/adt/core">
  <atom:title>Version List</atom:title>
  <atom:updated>2026-01-01T00:00:00Z</atom:updated>
  <atom:entry>
    <atom:author><atom:name>HR_ABAP</atom:name></atom:author>
    <atom:content type="text/plain" src="/sap/bc/adt/functions/groups/zfg_hrfiori/fmodules/zhrfm_get_approver_travel/source/main/versions/20251016104131/00013/content"/>
    <atom:id>00013</atom:id>
    <atom:link adtcore:name="HD1K915607" href="/sap/bc/adt/vit/wb/object_type/%20%20%20%20rq/object_name/HD1K915607" rel="http://www.sap.com/adt/relations/transport/request" type="application/vnd.sap.sapgui" title="AB5-HCM : [8000036408] FM Get Approver Travel for Remote"/>
    <atom:title>AB5-HCM : [8000036408] FM Get Approver Travel for Remote</atom:title>
    <atom:updated>2025-10-16T10:41:31Z</atom:updated>
  </atom:entry>
</atom:feed>"#;

const PRETTY_FEED: &str = r#"<feed>
  <entry>
    <id>
      7
    </id>
    <author>
      <name>
        ANNA
      </name>
    </author>
    <updated>
      2025-01-02T03:04:05Z
    </updated>
  </entry>
</feed>"#;

const CLASS_FEED: &str = r#"<feed><entry><author><name>DEV</name></author><id>00001</id><content src="/sap/bc/adt/oo/classes/zcl_x/source/main/versions/20250101000000/00001/content"/><updated>2025-01-01T00:00:00Z</updated></entry></feed>"#;

const HTML_FIXTURE: &str = "<html/>";
const TEXT_FIXTURE: &str = "not xml";
const STANDALONE_UNKNOWN: &str = "<entry><updated>&unknown;</updated></entry>";
const NESTED_UNKNOWN: &str = "<entry><id>1<updated>&unknown;</updated>2</id></entry>";

const DUPLICATE_TITLE_FEED: &str = r#"<feed><entry><author><name>A</name></author><id>1</id><link rel="http://www.sap.com/adt/relations/transport/request" name="HD1K1" title="first" title="second"/></entry></feed>"#;
const UNKNOWN_TITLE_FEED: &str = r#"<feed><entry><id>1</id><link rel="http://www.sap.com/adt/relations/transport/request" name="HD1K1" title="&unknown;"/></entry></feed>"#;
const TWO_REQUESTS_FEED: &str = r#"<feed><entry><id>1</id><link rel="http://www.sap.com/adt/relations/transport/request" name="HD1K1" title="a"/><link rel="http://www.sap.com/adt/relations/transport/request" name="HD1K2" title="b"/></entry></feed>"#;
const SPACED_REL_FEED: &str = r#"<feed><entry><id>1</id><link rel="http://www.sap.com/adt/relations/transport/request " name="A" title="a"/><link rel="http://www.sap.com/adt/relations/transport/request" name="B" title="b"/></entry></feed>"#;
const EMPTY_NAME_FEED: &str = r#"<feed><entry><id>1</id><link rel="http://www.sap.com/adt/relations/transport/request" name="" title="a"/><link rel="http://www.sap.com/adt/relations/transport/request" name="HD1K2" title="b"/></entry></feed>"#;
const BLANK_NAME_FEED: &str = r#"<feed><entry><id>1</id><link rel="http://www.sap.com/adt/relations/transport/request" name="  " title="a"/><link rel="http://www.sap.com/adt/relations/transport/request" name="HD1K2" title="b"/></entry></feed>"#;
const TWO_CONTENTS_FEED: &str = r#"<feed><entry><id>1</id><content src="  "/><content src="/second"/><content src="/third"/></entry></feed>"#;
const THREE_UPDATED_FEED: &str = r#"<feed><entry><id>1</id><updated>  </updated><updated>2025-10-16T10:41:31Z</updated><updated>2026-01-01T00:00:00Z</updated></entry></feed>"#;
const NESTED_UPDATED_ENTRY: &str = "<entry><updated>A<updated>B</updated>C</updated></entry>";
const UPDATED_WITH_ID_ENTRY: &str = "<entry><updated>A<id>X</id>B</updated></entry>";
const UNPREFIXED_LINK_FEED: &str = r#"<feed><entry><id>1</id><link name="HD1K1" rel="http://www.sap.com/adt/relations/transport/request" title="a"/></entry></feed>"#;
const XMLNS_NAME_FEED: &str = r#"<feed><entry><id>1</id><link xmlns:name="urn:x" rel="http://www.sap.com/adt/relations/transport/request" title="a"/></entry></feed>"#;
const FOREIGN_UPDATED_FEED: &str = r#"<feed><entry><id>1</id><x:updated xmlns:x="urn:other">2025-03-04T05:06:07Z</x:updated></entry></feed>"#;
const FOUR_F_FEED: &str = "<feed><entry><updated>A<entry><id>X</id><updated>B</updated></entry>C</updated></entry></feed>";
const FOUR_G_FEED: &str =
    r#"<feed><entry><id>X<content src="inside"/>Y</id><content src="outside"/></entry></feed>"#;

const EMPTY_ATOM_FEED: &str = r#"<atom:feed xmlns:atom="http://www.w3.org/2005/Atom"/>"#;
const DECLARED_FEED: &str = "<?xml version=\"1.0\"?>\n<feed/>\n";
const EMPTY_ENTRY_FEED: &str =
    r#"<atom:feed xmlns:atom="http://www.w3.org/2005/Atom"><atom:entry/></atom:feed>"#;
const EMPTY_FIXTURE: &str = "";
const UNCLOSED_FEED: &str = "<feed><entry>";
const NBSP_FEED: &str = "\u{a0}<feed/>";
const FOREIGN_FEED: &str = r#"<x:feed xmlns:x="urn:other"/>"#;
const DOCTYPE_AFTER_FEED: &str = "<feed/><!DOCTYPE feed>";
const ELEMENT_AFTER_FEED: &str = "<feed/><entry><id>1</id></entry>";
const LOGIN_FEED: &str = "login<feed/>";
const TRAILING_FEED: &str = "<feed/> trailing";
const CDATA_BEFORE_FEED: &str = "<![CDATA[x]]><feed/>";
const REFERENCE_BEFORE_FEED: &str = "&amp;<feed/>";
const LOGIN_HTML: &str = "login<html/>";
const HTML_TRAILING: &str = "<html/>x";

/// The legacy acceptance contract: each fixture keeps the `Ok` or `Err` class that
/// `parse_versions` must not change.
const LEGACY_CLASSES: &[(&str, bool)] = &[
    (FACT1_FEED, true),
    (PRETTY_FEED, true),
    (CLASS_FEED, true),
    (HTML_FIXTURE, true),
    (TEXT_FIXTURE, true),
    (STANDALONE_UNKNOWN, true),
    (NESTED_UNKNOWN, false),
    (DUPLICATE_TITLE_FEED, true),
    (UNKNOWN_TITLE_FEED, true),
    (TWO_REQUESTS_FEED, true),
    (SPACED_REL_FEED, true),
    (EMPTY_NAME_FEED, true),
    (BLANK_NAME_FEED, true),
    (TWO_CONTENTS_FEED, true),
    (THREE_UPDATED_FEED, true),
    (NESTED_UPDATED_ENTRY, true),
    (UPDATED_WITH_ID_ENTRY, true),
    (UNPREFIXED_LINK_FEED, true),
    (XMLNS_NAME_FEED, true),
    (FOREIGN_UPDATED_FEED, true),
    (FOUR_F_FEED, true),
    (FOUR_G_FEED, true),
    (EMPTY_ATOM_FEED, true),
    (DECLARED_FEED, true),
    (EMPTY_ENTRY_FEED, true),
    (EMPTY_FIXTURE, true),
    (UNCLOSED_FEED, true),
    (NBSP_FEED, true),
    (FOREIGN_FEED, true),
    (DOCTYPE_AFTER_FEED, true),
    (ELEMENT_AFTER_FEED, true),
    (LOGIN_FEED, true),
    (TRAILING_FEED, true),
    (CDATA_BEFORE_FEED, true),
    (REFERENCE_BEFORE_FEED, true),
    (LOGIN_HTML, true),
    (HTML_TRAILING, true),
];

fn entry_of(xml: &str) -> VersionEntry {
    let mut entries = parse_versions(xml).unwrap_or_else(|error| panic!("{xml}: {error}"));

    assert_eq!(entries.len(), 1, "{xml}");

    entries.pop().expect("one entry")
}

#[test]
fn an_entry_carries_the_date_the_request_and_the_content() {
    let entry = entry_of(FACT1_FEED);

    assert_eq!(entry.id, "00013");
    assert_eq!(entry.author, "HR_ABAP");
    assert_eq!(entry.updated, "2025-10-16T10:41:31Z");
    assert_eq!(entry.request, "HD1K915607");
    assert_eq!(
        entry.request_text,
        "AB5-HCM : [8000036408] FM Get Approver Travel for Remote"
    );
    assert_eq!(
        entry.content,
        "/sap/bc/adt/functions/groups/zfg_hrfiori/fmodules/zhrfm_get_approver_travel/source/main/versions/20251016104131/00013/content"
    );

    let entry = entry_of(PRETTY_FEED);

    assert_eq!(entry.id, "7");
    assert_eq!(entry.author, "ANNA");
    assert_eq!(entry.updated, "2025-01-02T03:04:05Z");

    let entry = entry_of(CLASS_FEED);

    assert_eq!(entry.id, "00001");
    assert_eq!(entry.updated, "2025-01-01T00:00:00Z");
    assert_eq!(entry.request, "");
    assert_eq!(entry.request_text, "");
    assert_eq!(
        entry.content,
        "/sap/bc/adt/oo/classes/zcl_x/source/main/versions/20250101000000/00001/content"
    );
}

#[test]
fn the_legacy_acceptance_is_kept() {
    assert_eq!(parse_versions(HTML_FIXTURE), Ok(Vec::new()));
    assert_eq!(parse_versions(TEXT_FIXTURE), Ok(Vec::new()));

    let entry = entry_of(STANDALONE_UNKNOWN);

    assert_eq!(entry.updated, "");

    assert!(parse_versions(NESTED_UNKNOWN).is_err());

    let entry = entry_of(DUPLICATE_TITLE_FEED);

    assert_eq!(entry.id, "1");
    assert_eq!(entry.author, "A");
    assert_eq!(entry.request, "HD1K1");
    assert_eq!(entry.request_text, "first");

    let entry = entry_of(UNKNOWN_TITLE_FEED);

    assert_eq!(entry.request, "HD1K1");
    assert_eq!(entry.request_text, "");

    let entry = entry_of(TWO_REQUESTS_FEED);

    assert_eq!(
        (entry.request.as_str(), entry.request_text.as_str()),
        ("HD1K1", "a")
    );

    let entry = entry_of(SPACED_REL_FEED);

    assert_eq!(
        (entry.request.as_str(), entry.request_text.as_str()),
        ("B", "b")
    );

    let entry = entry_of(EMPTY_NAME_FEED);

    assert_eq!(entry.request, "HD1K2");
    assert_eq!(entry.request_text, "b");

    let entry = entry_of(BLANK_NAME_FEED);

    assert_eq!(entry.request, "HD1K2");
    assert_eq!(entry.request_text, "b");

    let entry = entry_of(TWO_CONTENTS_FEED);

    assert_eq!(entry.content, "/second");

    let entry = entry_of(THREE_UPDATED_FEED);

    assert_eq!(entry.updated, "2025-10-16T10:41:31Z");

    let entry = entry_of(NESTED_UPDATED_ENTRY);

    assert_eq!(entry.updated, "ABC");

    let entry = entry_of(UPDATED_WITH_ID_ENTRY);

    assert_eq!((entry.updated.as_str(), entry.id.as_str()), ("AB", "X"));

    let entry = entry_of(UNPREFIXED_LINK_FEED);

    assert_eq!(entry.request, "HD1K1");

    let entry = entry_of(XMLNS_NAME_FEED);

    assert_eq!(entry.request, "");

    let entry = entry_of(FOREIGN_UPDATED_FEED);

    assert_eq!(entry.updated, "2025-03-04T05:06:07Z");

    let entries = parse_versions(FOUR_F_FEED).expect("the 4f example parses");

    assert_eq!(entries.len(), 1);
    assert_eq!(
        (entries[0].id.as_str(), entries[0].updated.as_str()),
        ("X", "B")
    );

    let entry = entry_of(FOUR_G_FEED);

    assert_eq!(
        (entry.id.as_str(), entry.content.as_str()),
        ("XY", "outside")
    );
}

#[test]
fn the_version_feed_requires_one_closed_feed_root() {
    assert_eq!(parse_version_feed(EMPTY_ATOM_FEED), Ok(Vec::new()));
    assert_eq!(parse_version_feed(DECLARED_FEED), Ok(Vec::new()));

    let entries = parse_version_feed(EMPTY_ENTRY_FEED).expect("the empty entry feed parses");

    assert_eq!(entries.len(), 1);
    assert!(entries[0].id.is_empty());
    assert!(entries[0].author.is_empty());

    for xml in [FOREIGN_FEED, DOCTYPE_AFTER_FEED] {
        assert_eq!(parse_version_feed(xml), Ok(Vec::new()), "{xml}");
    }

    for (xml, message) in [
        (EMPTY_FIXTURE, "not an Atom feed: no root element"),
        (HTML_FIXTURE, "not an Atom feed: root html"),
        (UNCLOSED_FEED, "not an Atom feed: the feed is not closed"),
        (NBSP_FEED, "not an Atom feed: text outside the feed"),
        (
            ELEMENT_AFTER_FEED,
            "not an Atom feed: an element follows the feed",
        ),
        (LOGIN_FEED, "not an Atom feed: text outside the feed"),
        (TRAILING_FEED, "not an Atom feed: text outside the feed"),
        (CDATA_BEFORE_FEED, "not an Atom feed: text outside the feed"),
        (
            REFERENCE_BEFORE_FEED,
            "not an Atom feed: text outside the feed",
        ),
        (LOGIN_HTML, "not an Atom feed: text outside the feed"),
        (HTML_TRAILING, "not an Atom feed: root html"),
    ] {
        assert_eq!(parse_version_feed(xml), Err(message.to_owned()), "{xml:?}");
    }
}

#[test]
fn parse_versions_accepts_what_main_accepts() {
    for &(xml, ok) in LEGACY_CLASSES {
        assert_eq!(parse_versions(xml).is_ok(), ok, "{xml:?}");
    }
}
