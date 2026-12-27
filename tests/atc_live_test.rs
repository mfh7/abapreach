//! Live probe of ATC reply shapes (issue 25, rows 2 to 8); ignored. Needs `ABAPREACH_LIVE_CONN`,
//! `ABAP_CONNECTIONS` and `ABAPREACH_LIVE_OUT` outside the repo, run with `--ignored --nocapture`.
use abapreach::config::{Config, ConfigPaths};
use abapreach::operation::deploy::CancelFlag;
use abapreach::transport::{Request, Response, SadtTransport};
use abapreach::{Factories, RealFactories};
use std::time::{Duration, Instant};
use std::{collections::BTreeMap, fs::OpenOptions, io::Write};
const G: &str = "/sap/bc/adt/atc";
const ACC: &str = "application/xml, application/vnd.sap.atc.customizing-v1+xml";
const AX: &str = "application/xml";
const XH: [(&str, &str); 2] = [("Accept", AX), ("Content-Type", AX)];
const NX: &str = "\n      <adtcore:objectReference adtcore:uri=\"/sap/bc/adt/oo/classes/{c}_nx\"/>";
const BODY: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<atc:run maximumVerdicts="{m}" xmlns:atc="http://www.sap.com/adt/atc">
  <objectSets xmlns:adtcore="http://www.sap.com/adt/core">
    <objectSet kind="inclusive"><adtcore:objectReferences>
      <adtcore:objectReference adtcore:uri="/sap/bc/adt/oo/classes/{c}"/>{n}
    </adtcore:objectReferences></objectSet>
  </objectSets>
</atc:run>
"#;
type Lim = Option<Duration>;
type Hdr<'a> = &'a [(&'a str, &'a str)];
fn tok(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}
fn atc_probe_guard(method: &str, uri: &str) -> bool {
    let r = uri.strip_prefix("/sap/bc/adt/atc/").unwrap_or("");
    let wl = |p: &str| r.strip_prefix(p).is_some_and(tok);
    match method {
        "GET" if r == "customizing" => true,
        "POST" => wl("worklists?checkVariant=") || wl("runs?worklistId="),
        "GET" => r
            .strip_prefix("worklists/")
            .and_then(|v| v.strip_suffix("?includeExemptedFindings=false"))
            .is_some_and(tok),
        _ => false,
    }
}
fn variant_of(xml: &str) -> String {
    let key = "name=\"systemCheckVariant\"";
    let tags: Vec<&str> = xml
        .split('<')
        .skip(1)
        .filter(|t| !t.starts_with(['/', '!', '?']))
        .filter_map(|t| t.split_once('>').map(|p| p.0))
        .filter(|t| t.contains(key))
        .collect();
    assert_eq!(tags.len(), 1, "row 2: variant");
    let r = tags[0].split_once("value=\"").map_or("", |p| p.1);
    let v = r.split('"').next().unwrap_or("");
    assert!(tok(v), "row 2: value");
    v.to_owned()
}
fn run_body(class: &str, max: &str, nx: bool) -> String {
    let c = class.to_ascii_lowercase();
    let n = NX.replace("{c}", &c).repeat(usize::from(nx));
    let b = BODY.replace("{m}", max).replace("{c}", &c);
    b.replace("{n}", &n)
}
struct Probe<'a>(&'a mut Box<dyn SadtTransport>, &'a std::path::Path, usize);
impl Probe<'_> {
    fn send(&mut self, row: &str, m: &str, u: &str, b: &str, h: Hdr<'_>, lim: Lim) -> Response {
        let mut q = Request::new(m, u, b.as_bytes().to_vec());
        for (k, v) in h {
            q.headers.insert((*k).to_owned(), (*v).to_owned());
        }
        assert!(atc_probe_guard(&q.method, &q.uri), "{row}: guard");
        let t0 = Instant::now();
        let done = match lim {
            Some(l) => self.0.request_within(q, l),
            None => self.0.request(q),
        };
        let secs = t0.elapsed().as_secs_f64();
        let r = done.unwrap_or_else(|_| panic!("{row}: transport"));
        let path = self.1.join(format!("req-{:02}.body", self.2));
        self.2 += 1;
        let f = OpenOptions::new().write(true).create_new(true).open(path);
        f.and_then(|mut f| f.write_all(&r.body))
            .unwrap_or_else(|_| panic!("{row}: save"));
        let (st, n) = (r.status, r.body.len());
        println!("{row} {m} {u} {st} {secs:.3}s {n} bytes");
        assert!(r.authorization_failure().is_none(), "{row}: {}", r.status);
        r
    }

    fn rows(&mut self, row: &str, v: &str, class: &str, max: &str, nx: bool) {
        let u = format!("{G}/worklists?checkVariant={v}");
        let w = self.send(row, "POST", &u, "", &[("Accept", "text/plain")], None);
        let id = std::str::from_utf8(&w.body).unwrap_or("").trim_ascii();
        assert!(w.status / 100 == 2 && tok(id), "{row}: bad list");
        let b = run_body(class, max, nx);
        let u = format!("{G}/runs?worklistId={id}");
        let _ = self.send(row, "POST", &u, &b, &XH, Some(Duration::from_secs(600)));
        let h = [("Accept", "application/atc.worklist.v1+xml")];
        let u = format!("{G}/worklists/{id}?includeExemptedFindings=false");
        let _ = self.send(row, "GET", &u, "", &h, None);
    }
}
#[test]
#[ignore = "live only: contacts a real SAP system"]
fn atc_probe_rows_2_to_8_over_adt_http() {
    let env: BTreeMap<String, String> = std::env::vars().collect();
    let out = env.get("ABAPREACH_LIVE_OUT").filter(|v| !v.is_empty());
    let out = out.expect("out");
    std::fs::create_dir_all(out).expect("out");
    let out = std::fs::canonicalize(out).expect("out");
    let root = std::fs::canonicalize(env!("CARGO_MANIFEST_DIR")).expect("root");
    assert!(!out.starts_with(&root), "output in repository");
    let cfg = Config::load(ConfigPaths::from_env(&env).expect("paths"), &env).expect("config");
    let conn = env.get("ABAPREACH_LIVE_CONN").expect("conn");
    let c = cfg.resolve(conn, &env).expect("conn");
    let class = match (c.system_id.as_str(), c.client.as_str()) {
        ("S4D", "100") => "YTEST_ABAPREACH_ATC",
        ("FED", "100") => "YTEST_ROOT_001",
        _ => panic!("unsupported target"),
    };
    let mut f = RealFactories::new(CancelFlag::new());
    let mut t = f.adt(&c).expect("adt transport");
    let mut p = Probe(&mut t, &out, 1);
    let u = format!("{G}/customizing");
    let r2 = p.send("row 2", "GET", &u, "", &[("Accept", ACC)], None);
    assert!(r2.status / 100 == 2, "row 2: {}", r2.status);
    let v = variant_of(std::str::from_utf8(&r2.body).expect("row 2: reply"));
    p.rows("row 3", &v, class, "10000", false);
    p.rows("row 6", &v, class, "10000", true);
    p.rows("row 7", &v, class, "1", false);
    let u = format!("{G}/worklists?checkVariant=YNOSUCH_VARIANT");
    let _ = p.send("row 8", "POST", &u, "", &[("Accept", "text/plain")], None);
    println!("stateful_supported: {:?}", p.0.stateful_supported());
}
#[test]
fn the_atc_probe_guard_refuses_every_other_request() {
    let w = |s: &str| format!("{G}/worklists?checkVariant={s}");
    let r = |s: &str| format!("{G}/runs?worklistId={s}");
    let q = |s: &str| format!("{G}/worklists/{s}?includeExemptedFindings=false");
    let ck = |m: &str, u: &str, ok: bool| assert_eq!(atc_probe_guard(m, u), ok, "{m} {u}");
    ck("GET", &format!("{G}/customizing"), true);
    ck("PUT", &format!("{G}/customizing"), false);
    let bad = "\
GET other;GET customizing?x=1;HEAD customizing;POST customizing;POST worklists;POST runs;POST worklists?x=1;\
POST runs?x=1;GET worklists/ID;GET worklists/ID/extra?includeExemptedFindings=false;\
GET worklists/ID/?includeExemptedFindings=false;GET worklists/ID?includeExemptedFindings=true;\
GET worklists/ID?includeExemptedFindings=";
    for line in bad.split(';') {
        let (m, u) = line.split_once(' ').unwrap();
        ck(m, &format!("{G}/{u}"), false);
    }
    for (m, u) in [("POST", w("DEFAULT")), ("POST", r("ID")), ("GET", q("ID"))] {
        ck(m, &u, true);
        let (base, query) = u.split_once('?').unwrap();
        ck("PUT", &u, false);
        ck(m, base, false);
        ck(m, &format!("{u}&x=1"), false);
        ck(m, &format!("{u}&{query}"), false);
    }
    for s in ["DEFAULT", "YNOSUCH_VARIANT", "PLAIN"] {
        ck("POST", &w(s), true);
        ck("POST", &r(s), true);
        ck("GET", &q(s), true);
    }
    for s in ["", "A/B", "A?B", "A%2FB", "A..B", "A B", "A&B", "PLAIN.1"] {
        for u in [w(s), r(s), q(s)] {
            assert!(!atc_probe_guard("POST", &u), "{u}");
            assert!(!atc_probe_guard("GET", &u), "{u}");
        }
    }
}
