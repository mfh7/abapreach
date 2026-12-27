//! The generic function-module call in both character sizes, against a fake RFC
//! library built per test: UTF-16 like the NW RFC SDK, and single-byte like the SAP GUI 8.00 for
//! Windows library. The fake keeps real handles (function, structure, table, row), so a call on
//! the wrong kind of handle fails as it does in the SDK.

use abapreach::transport::TransportError;
use abapreach::transport::rfc::{
    AbapType, Cell, CellKind, ColumnRead, Direction, DynamicRfcApi, Env, FieldType, FunctionApi,
    FunctionCall, FunctionInfo, FunctionResult, MAX_CALL_ROWS, MAX_TYPED_STRING, ParameterType,
    RfcApi, RfcEndpointRequest, RfcLibrary, RfcSymbols, TableRead, TableWrite, TypedCall,
    TypedFunction, TypedParameter, TypedValue,
};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const FAKE_BASE: &str = r#"
use std::collections::HashMap;
use std::os::raw::{c_int, c_uint, c_void};
use std::sync::atomic::{AtomicU32, Ordering};

static CREATES: AtomicU32 = AtomicU32::new(0);
static DESTROYS: AtomicU32 = AtomicU32::new(0);
static SETS: AtomicU32 = AtomicU32::new(0);
static SET_STRINGS: AtomicU32 = AtomicU32::new(0);
static SET_BYTES: AtomicU32 = AtomicU32::new(0);
static SET_XSTRINGS: AtomicU32 = AtomicU32::new(0);
static INVOKES: AtomicU32 = AtomicU32::new(0);
static FAIL_CREATE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static BODY: std::sync::Mutex<Vec<u8>> = std::sync::Mutex::new(Vec::new());
// Which stage of RFC_SYSTEM_INFO fails: 1 invoke, 2 get structure, 3 get chars of RFCSAPRL,
// 4 get chars of RFCHOST. 0 none.
static SYSINFO_FAIL: AtomicU32 = AtomicU32::new(0);
static CHARS_GETS: AtomicU32 = AtomicU32::new(0);
static STRING_GETS: AtomicU32 = AtomicU32::new(0);
static STRING_LENGTHS: AtomicU32 = AtomicU32::new(0);
static STRUCTURE_GETS: AtomicU32 = AtomicU32::new(0);

#[no_mangle] pub extern "C" fn fake_creates() -> u32 { CREATES.load(Ordering::SeqCst) }
#[no_mangle] pub extern "C" fn fake_destroys() -> u32 { DESTROYS.load(Ordering::SeqCst) }
#[no_mangle] pub extern "C" fn fake_sets() -> u32 { SETS.load(Ordering::SeqCst) }
#[no_mangle] pub extern "C" fn fake_set_strings() -> u32 { SET_STRINGS.load(Ordering::SeqCst) }
#[no_mangle] pub extern "C" fn fake_set_bytes() -> u32 { SET_BYTES.load(Ordering::SeqCst) }
#[no_mangle] pub extern "C" fn fake_set_xstrings() -> u32 { SET_XSTRINGS.load(Ordering::SeqCst) }
#[no_mangle] pub extern "C" fn fake_invokes() -> u32 { INVOKES.load(Ordering::SeqCst) }
#[no_mangle] pub extern "C" fn fake_fail_next_create() -> u32 { FAIL_CREATE.store(true, Ordering::SeqCst); 0 }
#[no_mangle] pub extern "C" fn fake_sysinfo_fail(stage: u32) -> u32 { SYSINFO_FAIL.store(stage, Ordering::SeqCst); 0 }
#[no_mangle] pub extern "C" fn fake_chars_gets() -> u32 { CHARS_GETS.load(Ordering::SeqCst) }
#[no_mangle] pub extern "C" fn fake_string_gets() -> u32 { STRING_GETS.load(Ordering::SeqCst) }
#[no_mangle] pub extern "C" fn fake_string_lengths() -> u32 { STRING_LENGTHS.load(Ordering::SeqCst) }
#[no_mangle] pub extern "C" fn fake_structure_gets() -> u32 { STRUCTURE_GETS.load(Ordering::SeqCst) }

const FN_YFM: usize = 0x10;
const FN_SADT: usize = 0x20;
const FN_NULL_CREATE: usize = 0x30;
const FN_ABAP_EXC: usize = 0x40;
const FN_HUGE: usize = 0x50;
const FN_NULL_ROW: usize = 0x60;
const FN_READ_TABLE: usize = 0x70;
const FN_SYSINFO: usize = 0x80;
const FN_TYPED: usize = 0x90;
const FN_TYPED_MANY: usize = 0xa0;
const FN_SCALARS: usize = 0xb0;
const FN_COMPOSITE: usize = 0xc0;
const FN_REFUSED: usize = 0xd0;
const FN_LIMITS: usize = 0xe0;
const FN_INPUTS: usize = 0xf0;
const FN_INVOKE_FAIL: usize = 0x110;

/// The typed functions the fake serves: scalar outputs, composite outputs, refused descriptions,
/// over-limit outputs, typed inputs and one whose invoke fails.
fn typed_function(function: usize) -> bool {
    matches!(
        function,
        FN_SCALARS | FN_COMPOSITE | FN_REFUSED | FN_LIMITS | FN_INPUTS | FN_INVOKE_FAIL
    )
}

unsafe fn read(pointer: *const c_void) -> String {
    if WIDE {
        let units = pointer as *const u16;
        let mut text = Vec::new();
        while *units.add(text.len()) != 0 {
            text.push(*units.add(text.len()));
        }
        String::from_utf16_lossy(&text)
    } else {
        std::ffi::CStr::from_ptr(pointer as *const _).to_string_lossy().into_owned()
    }
}

unsafe fn chars_of(pointer: *const c_void, length: usize) -> String {
    if WIDE {
        String::from_utf16_lossy(std::slice::from_raw_parts(pointer as *const u16, length))
    } else {
        String::from_utf8_lossy(std::slice::from_raw_parts(pointer as *const u8, length)).into_owned()
    }
}

unsafe fn write_at(buffer: *mut c_void, text: &str, terminate: bool) {
    if WIDE {
        let units = buffer as *mut u16;
        let mut count = 0;
        for unit in text.encode_utf16() {
            *units.add(count) = unit;
            count += 1;
        }
        if terminate { *units.add(count) = 0; }
    } else {
        let bytes = buffer as *mut u8;
        for (index, byte) in text.bytes().enumerate() {
            *bytes.add(index) = byte;
        }
        if terminate { *bytes.add(text.len()) = 0; }
    }
}

unsafe fn write(buffer: *mut c_void, text: &str) { write_at(buffer, text, true) }

unsafe fn fail_key(info: *mut c_void, code: c_int, key: &str, message: &str) -> c_int {
    *(info as *mut c_int) = code;
    write((info as *mut u8).add(8) as *mut c_void, key);
    let offset = if WIDE { 264 } else { 136 };
    write((info as *mut u8).add(offset) as *mut c_void, message);
    code
}

unsafe fn fail(info: *mut c_void, code: c_int, message: &str) -> c_int {
    fail_key(info, code, "", message)
}

enum Value { Text(String), Int(i32), Bytes(Vec<u8>) }

struct Node {
    kind: u8, // 0 function, 1 structure, 2 table, 3 row
    function: usize,
    fields: HashMap<String, Value>,
    children: HashMap<String, *mut Node>,
    rows: Vec<*mut Node>,
    cursor: usize,
    huge: bool,
    null_row: bool,
    fail_read: bool,
}

fn node(kind: u8, function: usize) -> *mut c_void {
    Box::into_raw(Box::new(Node {
        kind, function, fields: HashMap::new(), children: HashMap::new(), rows: Vec::new(),
        cursor: 0, huge: false, null_row: false, fail_read: false,
    })) as *mut c_void
}

unsafe fn at<'a>(handle: *mut c_void) -> &'a mut Node { &mut *(handle as *mut Node) }

fn strict(function: usize) -> bool { function != FN_SADT }

fn text_is(node: &Node, name: &str, expected: &str) -> bool {
    matches!(node.fields.get(name), Some(Value::Text(text)) if text == expected)
}

fn int_is(node: &Node, name: &str, expected: i32) -> bool {
    matches!(node.fields.get(name), Some(Value::Int(value)) if *value == expected)
}

fn bytes_is(node: &Node, name: &str, expected: &[u8]) -> bool {
    matches!(node.fields.get(name), Some(Value::Bytes(bytes)) if bytes.as_slice() == expected)
}

#[no_mangle]
pub unsafe extern "C" fn RfcGetVersion(a: *mut c_uint, b: *mut c_uint, c: *mut c_uint) -> *const c_void {
    *a = 7;
    *b = 53;
    *c = 1524;
    if WIDE {
        static TEXT: [u16; 4] = [55, 53, 51, 0];
        TEXT.as_ptr() as *const c_void
    } else {
        b"753\0".as_ptr() as *const c_void
    }
}

#[no_mangle]
pub unsafe extern "C" fn RfcSetTraceDir(_: *const c_void, _: *mut c_void) -> c_int { 0 }

#[no_mangle]
pub unsafe extern "C" fn RfcOpenConnection(_: *const c_void, _: c_uint, _: *mut c_void) -> *mut c_void {
    1 as *mut c_void
}

#[no_mangle]
pub unsafe extern "C" fn RfcPing(_: *mut c_void, _: *mut c_void) -> c_int { 0 }

#[no_mangle]
pub unsafe extern "C" fn RfcGetFunctionDesc(_: *mut c_void, name: *const c_void, info: *mut c_void) -> *mut c_void {
    match read(name).as_str() {
        "YTEST_FAKE_FUNCTION" => FN_YFM as *mut c_void,
        "SADT_REST_RFC_ENDPOINT" => FN_SADT as *mut c_void,
        "NULL_CREATE" => FN_NULL_CREATE as *mut c_void,
        "ABAP_EXC" => FN_ABAP_EXC as *mut c_void,
        "HUGE_TABLE" => FN_HUGE as *mut c_void,
        "NULL_ROW" => FN_NULL_ROW as *mut c_void,
        "RFC_READ_TABLE" => FN_READ_TABLE as *mut c_void,
        "RFC_SYSTEM_INFO" => FN_SYSINFO as *mut c_void,
        "YTEST_TYPED_FUNCTION" => FN_TYPED as *mut c_void,
        "YTEST_TYPED_MANY" => FN_TYPED_MANY as *mut c_void,
        "YTEST_SCALARS" => FN_SCALARS as *mut c_void,
        "YTEST_COMPOSITE" => FN_COMPOSITE as *mut c_void,
        "YTEST_REFUSED" => FN_REFUSED as *mut c_void,
        "YTEST_LIMITS" => FN_LIMITS as *mut c_void,
        "YTEST_INPUTS" => FN_INPUTS as *mut c_void,
        "YTEST_INVOKE_FAIL" => FN_INVOKE_FAIL as *mut c_void,
        "MISSING_FM" => { fail_key(info, 5, "FU_NOT_FOUND", "function module not found"); std::ptr::null_mut() }
        _ => { fail(info, 20, "bad function"); std::ptr::null_mut() }
    }
}

#[no_mangle]
pub unsafe extern "C" fn RfcCreateFunction(descriptor: *mut c_void, info: *mut c_void) -> *mut c_void {
    CREATES.fetch_add(1, Ordering::SeqCst);
    if descriptor as usize == FN_NULL_CREATE || FAIL_CREATE.swap(false, Ordering::SeqCst) {
        fail(info, 3, "cannot create");
        return std::ptr::null_mut();
    }
    node(0, descriptor as usize)
}

#[no_mangle]
pub unsafe extern "C" fn RfcGetStructure(container: *mut c_void, name: *const c_void, out: *mut *mut c_void, info: *mut c_void) -> c_int {
    let parent = at(container);
    let name = read(name);
    if parent.function == FN_SYSINFO {
        // Only the exporting structure of the function itself, and it exists once invoked.
        STRUCTURE_GETS.fetch_add(1, Ordering::SeqCst);
        if parent.kind != 0 || name != "RFCSI_EXPORT" || SYSINFO_FAIL.load(Ordering::SeqCst) == 2 {
            return fail(info, 20, "bad structure");
        }
        match parent.children.get("RFCSI_EXPORT") {
            Some(child) => { *out = *child as *mut c_void; return 0; }
            None => return fail(info, 20, "structure read before the invoke"),
        }
    }
    if typed_function(parent.function) {
        if parent.kind != 0 { return fail(info, 20, "bad structure"); }
        let function = parent.function;
        let child = *parent.children.entry(name).or_insert_with(|| node(1, function) as *mut Node);
        *out = child as *mut c_void;
        return 0;
    }
    if parent.kind > 1 || strict(parent.function) {
        return fail(info, 20, "bad structure");
    }
    let function = parent.function;
    let child = *parent.children.entry(name).or_insert_with(|| node(1, function) as *mut Node);
    *out = child as *mut c_void;
    0
}

#[no_mangle]
pub unsafe extern "C" fn RfcGetTable(container: *mut c_void, name: *const c_void, out: *mut *mut c_void, info: *mut c_void) -> c_int {
    let parent = at(container);
    let name = read(name);
    if typed_function(parent.function) {
        if parent.kind != 0 { return fail(info, 20, "bad table"); }
        let function = parent.function;
        let child = *parent.children.entry(name).or_insert_with(|| node(2, function) as *mut Node);
        *out = child as *mut c_void;
        return 0;
    }
    let allowed = if parent.function == FN_READ_TABLE {
        parent.kind == 0 && matches!(name.as_str(), "FIELDS" | "OPTIONS" | "DATA")
    } else if strict(parent.function) {
        parent.kind == 0 && matches!(name.as_str(), "IT_SOURCE" | "ET_SOURCE" | "ET_MESSAGES")
    } else {
        parent.kind == 1 && name == "HEADER_FIELDS"
    };
    if !allowed {
        return fail(info, 20, "bad table");
    }
    let function = parent.function;
    let child = *parent.children.entry(name).or_insert_with(|| node(2, function) as *mut Node);
    *out = child as *mut c_void;
    0
}

#[no_mangle]
pub unsafe extern "C" fn RfcAppendNewRow(table: *mut c_void, info: *mut c_void) -> *mut c_void {
    let table = at(table);
    if table.kind != 2 {
        fail(info, 20, "not a table");
        return std::ptr::null_mut();
    }
    let row = node(3, table.function) as *mut Node;
    table.rows.push(row);
    row as *mut c_void
}

#[no_mangle]
pub unsafe extern "C" fn RfcSetString(container: *mut c_void, name: *const c_void, value: *const c_void, length: c_uint, info: *mut c_void) -> c_int {
    let (name, value) = (read(name), read(value));
    if length as usize != value.encode_utf16().count() { return fail(info, 20, "bad length"); }
    let target = at(container);
    if typed_function(target.function) {
        SET_STRINGS.fetch_add(1, Ordering::SeqCst);
        if !matches!(target.kind, 0 | 1 | 3) { return fail(info, 20, "wrong type"); }
        if matches!(name.as_str(), "IV_INT1" | "IV_INT2" | "IV_INT4" | "I1" | "I2" | "I4" | "QTY") {
            let Ok(number) = value.parse::<i32>() else {
                return fail_key(info, 22, "CONVERSION_FAILURE", &format!("{name} of type RFCTYPE_CHAR value={value} cannot be converted to type RFCTYPE_INT"));
            };
            target.fields.insert(name, Value::Int(number));
        } else if matches!(name.as_str(), "IV_INT8" | "IV_PACKED" | "IV_FLOAT" | "IV_DEC16" | "IV_DEC34" | "IV_STRING"
            | "I8" | "PACK" | "FLT" | "D16" | "D34" | "STR" | "NAME" | "AMOUNT") {
            target.fields.insert(name, Value::Text(value));
        } else {
            return fail(info, 20, "wrong type");
        }
        return 0;
    }
    match (name.as_str(), value.as_str()) {
        ("METHOD", "GET") | ("URI", "/sap/bc/adt/discovery") | ("VERSION", "HTTP/1.1") | ("NAME", "Accept") | ("VALUE", "text/plain") => 0,
        _ => fail(info, 20, "bad field"),
    }
}

#[no_mangle]
pub unsafe extern "C" fn RfcSetXString(container: *mut c_void, name: *const c_void, value: *const c_void, length: c_uint, info: *mut c_void) -> c_int {
    let bytes = std::slice::from_raw_parts(value as *const u8, length as usize).to_vec();
    let target = at(container);
    if typed_function(target.function) {
        SET_XSTRINGS.fetch_add(1, Ordering::SeqCst);
        let name = read(name);
        let allowed = match target.kind {
            0 => name == "IV_XSTRING",
            1 | 3 => matches!(name.as_str(), "XSTR" | "BLOB"),
            _ => false,
        };
        if !allowed { return fail(info, 20, "wrong type"); }
        target.fields.insert(name, Value::Bytes(bytes));
        return 0;
    }
    *BODY.lock().unwrap() = bytes;
    0
}

#[no_mangle]
pub unsafe extern "C" fn RfcGetStringLength(container: *mut c_void, name: *const c_void, length: *mut c_uint, info: *mut c_void) -> c_int {
    let owner = at(container);
    if owner.function == FN_SYSINFO {
        // The RFCSI_EXPORT fields are CHAR: the SDK refuses a string read of one with code 20.
        STRING_LENGTHS.fetch_add(1, Ordering::SeqCst);
        return fail(info, 20, "Field not of type STRING or XSTRING");
    }
    let name = read(name);
    if typed_function(owner.function) {
        STRING_LENGTHS.fetch_add(1, Ordering::SeqCst);
        if owner.function == FN_LIMITS && matches!(name.as_str(), "EV_STRING" | "EV_XSTRING") { *length = 1_048_577; return 0; }
        return match owner.fields.get(&name) {
            Some(Value::Text(text)) => { *length = text.chars().count() as c_uint; 0 }
            Some(Value::Bytes(bytes)) => { *length = bytes.len() as c_uint; 0 }
            _ => fail(info, 20, "bad length name"),
        };
    }
    match name.as_str() {
        "STATUS_CODE" => { *length = 3; 0 }
        "MESSAGE_BODY" => { *length = BODY.lock().unwrap().len().max(2) as c_uint; 0 }
        _ => fail(info, 20, "bad length name"),
    }
}

#[no_mangle]
pub unsafe extern "C" fn RfcGetString(container: *mut c_void, name: *const c_void, buffer: *mut c_void, size: c_uint, written: *mut c_uint, info: *mut c_void) -> c_int {
    let owner = at(container);
    if owner.function == FN_SYSINFO {
        STRING_GETS.fetch_add(1, Ordering::SeqCst);
        return fail(info, 20, "Field not of type STRING or XSTRING");
    }
    let name = read(name);
    if typed_function(owner.function) {
        STRING_GETS.fetch_add(1, Ordering::SeqCst);
        let Some(Value::Text(text)) = owner.fields.get(&name) else { return fail(info, 20, "bad get string"); };
        if text.chars().count() >= size as usize { return fail(info, 13, "buffer too small"); }
        write_at(buffer, text, false); *written = text.chars().count() as c_uint; return 0;
    }
    if name != "STATUS_CODE" || size < 4 { return fail(info, 20, "bad get string"); }
    write(buffer, "200");
    *written = 3;
    0
}

#[no_mangle]
pub unsafe extern "C" fn RfcGetXString(container: *mut c_void, name: *const c_void, buffer: *mut c_void, size: c_uint, written: *mut c_uint, info: *mut c_void) -> c_int {
    let owner = at(container);
    if typed_function(owner.function) {
        let Some(Value::Bytes(bytes)) = owner.fields.get(&read(name)) else { return fail(info, 20, "bad get xstring"); };
        if bytes.len() > size as usize { return fail(info, 13, "bad get xstring size"); }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), buffer as *mut u8, bytes.len()); *written = bytes.len() as c_uint; return 0;
    }
    let kept = BODY.lock().unwrap().clone();
    let bytes = if kept.is_empty() { b"ok".to_vec() } else { kept };
    if (size as usize) < bytes.len() { return fail(info, 20, "bad get xstring size"); }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), buffer as *mut u8, bytes.len());
    *written = bytes.len() as c_uint;
    0
}

#[no_mangle]
pub unsafe extern "C" fn RfcInvoke(_: *mut c_void, function: *mut c_void, info: *mut c_void) -> c_int {
    INVOKES.fetch_add(1, Ordering::SeqCst);
    let function = at(function);
    match function.function {
        FN_ABAP_EXC => fail_key(info, 5, "ZCX_EXC_KEY", "fake abap exception"),
        FN_SYSINFO => {
            if SYSINFO_FAIL.load(Ordering::SeqCst) == 1 {
                return fail_key(info, 5, "SYSINFO_INVOKE", "system info invoke failed");
            }
            // Fields are blank-padded to the width of RFCSI_EXPORT, as the function module fills them.
            let export = node(1, FN_SYSINFO) as *mut Node;
            for (name, value, width) in [
                ("RFCDEST", "apphost_HD1_00", 32usize),
                ("RFCHOST", "apphost", 8),
                ("RFCSYSID", "HD1", 8),
                ("RFCSAPRL", "750", 4),
                ("RFCKERNRL", "753", 4),
                ("RFCDBSYS", "DB6", 10),
            ] {
                at(export as *mut c_void).fields.insert(name.into(), Value::Text(format!("{value:<width$}")));
            }
            function.children.insert("RFCSI_EXPORT".into(), export);
            0
        }
        FN_YFM => {
            let text = |node: &Node, name: &str| match node.fields.get(name) {
                Some(Value::Text(text)) => text.clone(),
                _ => String::new(),
            };
            let mode = text(function, "IV_MODE");
            let name = text(function, "IV_OBJECT_NAME");
            function.fields.insert("EV_STATUS".into(), Value::Text(format!("{mode}_OK")));
            function.fields.insert("EV_LIVE_HASH".into(), Value::Text(format!("hash-{name}")));

            let source = function.children.get("IT_SOURCE").map(|table| at(*table as *mut c_void).rows.clone()).unwrap_or_default();
            let echo = node(2, FN_YFM) as *mut Node;
            for line in source {
                let row = node(3, FN_YFM) as *mut Node;
                at(row as *mut c_void).fields.insert("LINE".into(), Value::Text(text(at(line as *mut c_void), "LINE")));
                at(echo as *mut c_void).rows.push(row);
            }
            function.children.insert("ET_SOURCE".into(), echo);

            let messages = node(2, FN_YFM) as *mut Node;
            let list: Vec<(&str, i32, String)> = if name == "MULTI" {
                vec![("S", 0, "first message".into()), ("W", 1, "second message".into()), ("E", -2, format!("third message for {mode}"))]
            } else {
                vec![("I", 0, format!("{mode} {name}"))]
            };
            for (kind, number, message) in list {
                let row = node(3, FN_YFM) as *mut Node;
                at(row as *mut c_void).fields.insert("TYPE".into(), Value::Text(kind.into()));
                at(row as *mut c_void).fields.insert("ROW".into(), Value::Int(number));
                at(row as *mut c_void).fields.insert("MESSAGE".into(), Value::Text(message));
                at(messages as *mut c_void).rows.push(row);
            }
            function.children.insert("ET_MESSAGES".into(), messages);
            0
        }
        FN_READ_TABLE => {
            let text = |node: &Node, name: &str| match node.fields.get(name) {
                Some(Value::Text(text)) => text.clone(),
                _ => String::new(),
            };
            let table = text(function, "QUERY_TABLE");
            if table == "ZFAIL_INVOKE" {
                return fail_key(info, 5, "TABLE_NOT_AVAILABLE", "table is not available");
            }
            let wanted: usize = text(function, "ROWCOUNT").trim().parse().unwrap_or(0);
            let fields = at(*function.children.get("FIELDS").expect("FIELDS") as *mut c_void);
            let width = |name: &str| match name {
                "SEQNO" | "MANDT" | "MODNO" => 3,
                "DATUM" => 8,
                "UZEIT" => 6,
                "AHOST" => 32,
                "UNAME" => 12,
                "TLINE" => 255,
                name if name.starts_with("FLIST") => 200,
                _ => 10,
            };
            let value = |name: &str, index: usize| match name {
                "SEQNO" => format!("{index:03}"),
                "MANDT" => "110".to_string(),
                "DATUM" => "20261103".to_string(),
                "UZEIT" => "053726".to_string(),
                "AHOST" => "apphost".to_string(),
                "UNAME" => "TESTUSER".to_string(),
                "MODNO" => "21".to_string(),
                "FLIST" => "FC007X_ERROR".to_string(),
                name if name.starts_with("FLIST") => "x".repeat(200),
                _ => "v".to_string(),
            };
            let mut names = Vec::new();
            let mut offset = 0;
            for row in fields.rows.clone() {
                let row = at(row as *mut c_void);
                let name = text(row, "FIELDNAME");
                row.fields.insert("OFFSET".into(), Value::Text(format!("{offset:06}")));
                row.fields.insert("LENGTH".into(), Value::Text(format!("{:06}", width(&name))));
                offset += width(&name);
                names.push(name);
            }
            let data = node(2, FN_READ_TABLE) as *mut Node;
            for index in 0..wanted.min(3) {
                let row = node(3, FN_READ_TABLE) as *mut Node;
                let line: String = names.iter().map(|name| format!("{:<w$}", value(name, index), w = width(name))).collect();
                at(row as *mut c_void).fields.insert("WA".into(), Value::Text(line));
                at(row as *mut c_void).fail_read = table == "ZFAIL_READ";
                at(data as *mut c_void).rows.push(row);
            }
            function.children.insert("DATA".into(), data);
            0
        }
        FN_HUGE => {
            let table = node(2, FN_HUGE) as *mut Node;
            at(table as *mut c_void).huge = true;
            function.children.insert("ET_MESSAGES".into(), table);
            0
        }
        FN_NULL_ROW => {
            let table = node(2, FN_NULL_ROW) as *mut Node;
            at(table as *mut c_void).null_row = true;
            at(table as *mut c_void).rows.push(node(3, FN_NULL_ROW) as *mut Node);
            function.children.insert("ET_MESSAGES".into(), table);
            0
        }
        FN_SCALARS => {
            for (name, value) in [
                ("EV_TEXT", Value::Text("abcdefghij".into())), ("EV_NUMC", Value::Text("00042".into())), ("EV_DATE", Value::Text("20261225".into())), ("EV_TIME", Value::Text("123456".into())),
                ("EV_INT1", Value::Int(7)), ("EV_INT2", Value::Int(300)), ("EV_INT4", Value::Int(-12345)), ("EV_PACKED", Value::Text("1234.56".into())),
                ("EV_FLOAT", Value::Text("1.5E+02".into())), ("EV_INT8", Value::Text("1234567890123".into())), ("EV_DEC16", Value::Text("0.123456789".into())), ("EV_DEC34", Value::Text("1234567890.12345678901234".into())),
                ("EV_STRING", Value::Text("a string longer than one char field".into())), ("EV_XSTRING", Value::Bytes(vec![0, 1, 254, 255])), ("EV_RAW", Value::Bytes(vec![0xde, 0xad, 0xbe, 0xef])),
            ] { function.fields.insert(name.into(), value); }
            0
        }
        FN_COMPOSITE => {
            let header = node(1, FN_COMPOSITE);
            for (name, value) in [("NAME", Value::Text("header".into())), ("CREATED", Value::Text("20260102".into())), ("AMOUNT", Value::Text("99.50".into())), ("BLOB", Value::Bytes(vec![0xaa, 0xbb, 0xcc])), ("COUNT", Value::Int(42))] { at(header).fields.insert(name.into(), value); }
            function.children.insert("EV_HEADER".into(), header as *mut Node);
            let items = node(2, FN_COMPOSITE);
            for (line, qty, bin) in [("first", 2i32, [1u8, 2u8]), ("second", 300, [3, 4])] {
                let row = node(3, FN_COMPOSITE);
                at(row).fields.insert("LINE".into(), Value::Text(line.into())); at(row).fields.insert("QTY".into(), Value::Int(qty)); at(row).fields.insert("BIN".into(), Value::Bytes(bin.to_vec())); at(items).rows.push(row as *mut Node);
            }
            function.children.insert("ET_ITEMS".into(), items as *mut Node); 0
        }
        FN_REFUSED => { function.fields.insert("EV_GOOD".into(), Value::Text("ok".into())); 0 }
        FN_INVOKE_FAIL => fail(info, 1, "fake communication failure"),
        FN_LIMITS => { let table = node(2, FN_LIMITS) as *mut Node; at(table as *mut c_void).huge = true; function.children.insert("ET_HUGE".into(), table); 0 }
        FN_INPUTS => {
            if function.fields.contains_key("IV_TEXT") {
                let matched = text_is(function, "IV_TEXT", "abcd")
                    && text_is(function, "IV_NUMC", "00042")
                    && text_is(function, "IV_DATE", "20261225")
                    && text_is(function, "IV_TIME", "123456")
                    && int_is(function, "IV_INT1", 7)
                    && int_is(function, "IV_INT2", 300)
                    && int_is(function, "IV_INT4", -12345)
                    && text_is(function, "IV_INT8", "1234567890123")
                    && text_is(function, "IV_PACKED", "1234.56")
                    && text_is(function, "IV_FLOAT", "1.5E+02")
                    && text_is(function, "IV_DEC16", "0.123456789")
                    && text_is(function, "IV_DEC34", "1234567890.12345678901234")
                    && text_is(function, "IV_STRING", "a string longer than one char field")
                    && bytes_is(function, "IV_XSTRING", &[0, 1, 254, 255])
                    && bytes_is(function, "IV_RAW", &[0xde, 0xad, 0xbe, 0xef])
                    && text_is(function, "CV_CHANGE", "changed");
                if !matched { return fail(info, 20, "typed input mismatch"); }
            }
            if let Some(&child) = function.children.get("IV_STRUCT") {
                let shape = at(child as *mut c_void);
                let ok = shape.kind == 1 && shape.fields.len() == 5
                    && text_is(shape, "CH", "head")
                    && int_is(shape, "I4", -12)
                    && text_is(shape, "STR", "string")
                    && bytes_is(shape, "XSTR", &[9, 8])
                    && bytes_is(shape, "RAW", &[1, 2, 3]);
                if !ok { return fail(info, 20, "typed input mismatch"); }
            }
            if let Some(&child) = function.children.get("CV_STRUCT") {
                let shape = at(child as *mut c_void);
                let ok = shape.kind == 1 && shape.fields.len() == 1 && text_is(shape, "CH", "x");
                if !ok { return fail(info, 20, "typed input mismatch"); }
            }
            if let Some(&child) = function.children.get("IT_ROWS") {
                let table = at(child as *mut c_void);
                let mut ok = table.kind == 2 && table.rows.len() == 2;
                if ok {
                    let first = at(table.rows[0] as *mut c_void);
                    let second = at(table.rows[1] as *mut c_void);
                    ok = first.fields.len() == 3
                        && text_is(first, "LINE", "first")
                        && int_is(first, "QTY", 2)
                        && bytes_is(first, "BIN", &[1, 2])
                        && second.fields.len() == 5
                        && text_is(second, "LINE", "second")
                        && int_is(second, "QTY", 300)
                        && text_is(second, "NAME", "row name")
                        && bytes_is(second, "BLOB", &[7])
                        && text_is(second, "AMOUNT", "9.50");
                }
                if !ok { return fail(info, 20, "typed input mismatch"); }
            }
            if let Some(&child) = function.children.get("CT_ROWS") {
                let table = at(child as *mut c_void);
                let ok = table.kind == 2 && table.rows.len() == 1 && {
                    let row = at(table.rows[0] as *mut c_void);
                    row.fields.len() == 1 && text_is(row, "LINE", "kept")
                };
                if !ok { return fail(info, 20, "typed input mismatch"); }
            }
            function.fields.insert("EV_OUT".into(), Value::Text("ok".into()));
            0
        }
        _ => 0,
    }
}

#[no_mangle]
pub unsafe extern "C" fn RfcDestroyFunction(_: *mut c_void, _: *mut c_void) -> c_int {
    DESTROYS.fetch_add(1, Ordering::SeqCst);
    0
}

#[no_mangle]
pub unsafe extern "C" fn RfcCloseConnection(_: *mut c_void, _: *mut c_void) -> c_int { 0 }
"#;

/// The optional function-module symbols, one source each so a test can leave out exactly one.
const FAKE_EXT: [(&str, &str); 12] = [
    (
        "RfcGetRowCount",
        r#"
#[no_mangle]
pub unsafe extern "C" fn RfcGetRowCount(table: *mut c_void, count: *mut c_uint, info: *mut c_void) -> c_int {
    let table = at(table);
    if table.kind != 2 { return fail(info, 20, "not a table"); }
    *count = if table.huge { 1_000_000 } else { table.rows.len() as c_uint };
    0
}
"#,
    ),
    (
        "RfcMoveTo",
        r#"
#[no_mangle]
pub unsafe extern "C" fn RfcMoveTo(table: *mut c_void, index: c_uint, info: *mut c_void) -> c_int {
    let table = at(table);
    if table.kind != 2 || index as usize >= table.rows.len() { return fail(info, 20, "bad index"); }
    table.cursor = index as usize;
    0
}
"#,
    ),
    (
        "RfcGetCurrentRow",
        r#"
#[no_mangle]
pub unsafe extern "C" fn RfcGetCurrentRow(table: *mut c_void, info: *mut c_void) -> *mut c_void {
    let table = at(table);
    if table.kind != 2 || table.null_row {
        fail(info, 20, "no current row");
        return std::ptr::null_mut();
    }
    table.rows[table.cursor] as *mut c_void
}
"#,
    ),
    (
        "RfcGetInt",
        r#"
#[no_mangle]
pub unsafe extern "C" fn RfcGetInt(container: *mut c_void, name: *const c_void, out: *mut c_int, info: *mut c_void) -> c_int {
    match at(container).fields.get(&read(name)) {
        Some(Value::Int(value)) => { *out = *value; 0 }
        _ => fail(info, 22, "conversion failure"),
    }
}
"#,
    ),
    (
        "RfcGetChars",
        r#"
#[no_mangle]
pub unsafe extern "C" fn RfcGetChars(container: *mut c_void, name: *const c_void, buffer: *mut c_void, length: c_uint, info: *mut c_void) -> c_int {
    let name = read(name);
    if at(container).function == FN_SYSINFO {
        CHARS_GETS.fetch_add(1, Ordering::SeqCst);
        let stage = SYSINFO_FAIL.load(Ordering::SeqCst);
        if at(container).kind != 1 || (name == "RFCSAPRL" && stage == 3) || (name == "RFCHOST" && stage == 4) {
            return fail(info, 20, "bad get chars");
        }
        // The buffer is exactly the width of the CHAR field.
        match at(container).fields.get(&name) {
            Some(Value::Text(text)) if text.chars().count() == length as usize => {}
            _ => return fail(info, 13, "bad buffer size"),
        }
    }
    if name == "WA" && length != 512 { return fail(info, 13, "the data row is 512 characters wide"); }
    if name == "WA" && at(container).fail_read { return fail(info, 22, "conversion failure"); }
    let text = match at(container).fields.get(&name) {
        Some(Value::Text(text)) => text.clone(),
        Some(Value::Int(_)) | Some(Value::Bytes(_)) => return fail(info, 22, "conversion failure"),
        None => String::new(),
    };
    if text.chars().count() > length as usize { return fail(info, 13, "buffer too small"); }
    // Padded with blanks to the requested length and never terminated, as the SDK does.
    let padded = format!("{text:<width$}", width = length as usize);
    write_at(buffer, &padded, false);
    0
}
"#,
    ),
    (
        "RfcSetChars",
        r#"
#[no_mangle]
pub unsafe extern "C" fn RfcSetChars(container: *mut c_void, name: *const c_void, value: *const c_void, length: c_uint, info: *mut c_void) -> c_int {
    SETS.fetch_add(1, Ordering::SeqCst);
    let target = at(container);
    let name = read(name);
    // The length counts characters, not bytes.
    let text = chars_of(value, length as usize);
    let typed = typed_function(target.function);
    let allowed = match target.kind {
        0 => matches!(name.as_str(), "IV_OBJECT_TYPE" | "IV_OBJECT_NAME" | "IV_MODE" | "IV_PACKAGE" | "IV_TEXT")
            || typed
            || (target.function == FN_READ_TABLE && matches!(name.as_str(), "QUERY_TABLE" | "ROWCOUNT")),
        1 | 3 if typed => true,
        3 => name == "LINE"
            || (target.function == FN_READ_TABLE && matches!(name.as_str(), "FIELDNAME" | "TEXT")),
        _ => false,
    };
    if !allowed { return fail(info, 20, "wrong type"); }
    if target.function == FN_INPUTS && name == "IV_NUMC" && !text.chars().all(|c| c.is_ascii_digit()) {
        return fail_key(info, 22, "CONVERSION_FAILURE", &format!("IV_NUMC of type RFCTYPE_NUMC value={text} cannot be converted to type RFCTYPE_NUMC"));
    }
    if name == "QUERY_TABLE" && text == "ZFAIL_SET" { return fail(info, 20, "cannot set the table"); }
    if name == "TEXT" && length > 72 { return fail(info, 13, "buffer too small"); }
    if name == "FIELDNAME" && length > 30 { return fail(info, 13, "buffer too small"); }
    if name == "IV_MODE" && length > 10 { return fail(info, 13, "buffer too small"); }
    if name == "LINE" && length > 255 { return fail(info, 13, "buffer too small"); }
    target.fields.insert(name, Value::Text(text));
    0
}
"#,
    ),
    (
        "RfcGetParameterCount",
        r#"
#[no_mangle]
pub unsafe extern "C" fn RfcGetParameterCount(descriptor: *mut c_void, count: *mut c_uint, info: *mut c_void) -> c_int {
    *count = match descriptor as usize { FN_TYPED => 3, FN_TYPED_MANY => 1, FN_SCALARS => 17, FN_COMPOSITE => 3, FN_REFUSED => 8, FN_LIMITS => 3, FN_INPUTS => 22, FN_INVOKE_FAIL => 1, FN_YFM => 4, _ => return fail(info, 20, "bad descriptor") };
    0
}
"#,
    ),
    (
        "RfcGetParameterDescByIndex",
        r#"
#[no_mangle]
pub unsafe extern "C" fn RfcGetParameterDescByIndex(descriptor: *mut c_void, index: c_uint, out: *mut c_void, info: *mut c_void) -> c_int {
    if matches!(descriptor as usize, FN_TYPED | FN_TYPED_MANY | FN_SCALARS | FN_COMPOSITE | FN_REFUSED | FN_LIMITS | FN_INPUTS | FN_INVOKE_FAIL) {
        // (name, RFCTYPE, RFC_DIRECTION, nucLength, ucLength, optional, decimals, typeDescHandle)
        let rows: &[(&str, u32, u32, u32, u32, u8, u32, u64)] = match descriptor as usize {
            FN_TYPED => &[("IV_AMOUNT", 2, 1, 8, 16, 0, 2, 0), ("EV_STATUS", 17, 2, 40, 80, 0, 0, 0x100), ("IT_ELEMENTARY", 5, 7, 30, 60, 0, 0, 0x300)],
            FN_TYPED_MANY => &[("IT_WIDE", 5, 1, 255, 510, 0, 0, 0x400)],
            FN_SCALARS => &[
                ("IV_TEXT", 0, 1, 10, 20, 0, 0, 0), ("CV_CHANGE", 0, 3, 10, 20, 0, 0, 0), ("EV_TEXT", 0, 2, 10, 20, 0, 0, 0), ("EV_NUMC", 6, 2, 5, 10, 0, 0, 0),
                ("EV_DATE", 1, 2, 8, 16, 0, 0, 0), ("EV_TIME", 3, 2, 6, 12, 0, 0, 0), ("EV_INT1", 10, 2, 1, 2, 0, 0, 0), ("EV_INT2", 9, 2, 2, 4, 0, 0, 0),
                ("EV_INT4", 8, 2, 4, 8, 0, 0, 0), ("EV_PACKED", 2, 2, 8, 16, 0, 2, 0), ("EV_FLOAT", 7, 2, 8, 16, 0, 0, 0), ("EV_INT8", 31, 2, 8, 16, 0, 0, 0),
                ("EV_DEC16", 23, 2, 16, 32, 0, 0, 0), ("EV_DEC34", 24, 2, 34, 68, 0, 0, 0), ("EV_STRING", 29, 2, 0, 0, 0, 0, 0), ("EV_XSTRING", 30, 2, 0, 0, 0, 0, 0),
                ("EV_RAW", 4, 2, 4, 8, 0, 0, 0),
            ],
            FN_COMPOSITE => &[("IV_ID", 0, 1, 4, 8, 0, 0, 0), ("EV_HEADER", 17, 2, 20, 40, 0, 0, 0x200), ("ET_ITEMS", 5, 7, 30, 60, 0, 0, 0x210)],
            FN_INPUTS => &[
                ("IV_TEXT", 0, 1, 10, 20, 0, 0, 0), ("IV_NUMC", 6, 1, 5, 10, 0, 0, 0), ("IV_DATE", 1, 1, 8, 16, 0, 0, 0), ("IV_TIME", 3, 1, 6, 12, 0, 0, 0),
                ("IV_INT1", 10, 1, 1, 2, 0, 0, 0), ("IV_INT2", 9, 1, 2, 4, 0, 0, 0), ("IV_INT4", 8, 1, 4, 8, 0, 0, 0), ("IV_INT8", 31, 1, 8, 16, 0, 0, 0),
                ("IV_PACKED", 2, 1, 8, 16, 0, 2, 0), ("IV_FLOAT", 7, 1, 8, 16, 0, 0, 0), ("IV_DEC16", 23, 1, 16, 32, 0, 0, 0), ("IV_DEC34", 24, 1, 34, 68, 0, 0, 0),
                ("IV_STRING", 29, 1, 0, 0, 0, 0, 0), ("IV_XSTRING", 30, 1, 0, 0, 0, 0, 0), ("IV_RAW", 4, 1, 4, 8, 0, 0, 0), ("CV_CHANGE", 0, 3, 10, 20, 0, 0, 0),
                ("IV_STRUCT", 17, 1, 40, 80, 0, 0, 0x500), ("CV_STRUCT", 17, 3, 40, 80, 0, 0, 0x510), ("IT_ROWS", 5, 7, 30, 60, 0, 0, 0x520),
                ("CT_ROWS", 5, 7, 30, 60, 0, 0, 0x530), ("IV_ODD", 99, 1, 4, 8, 0, 0, 0), ("EV_OUT", 0, 2, 4, 8, 0, 0, 0),
            ],
            FN_REFUSED => &[
                ("IV_CHAR", 0, 1, 4, 8, 0, 0, 0), ("IV_NUM", 8, 1, 4, 8, 0, 0, 0), ("EV_GOOD", 0, 2, 4, 8, 0, 0, 0), ("EV_OTHER", 99, 2, 4, 8, 0, 0, 0),
                ("EV_NESTED", 17, 2, 12, 24, 0, 0, 0x100), ("EV_UNNAMED", 5, 2, 10, 20, 0, 0, 0x300), ("EV_TABLEFIELD", 17, 2, 8, 16, 0, 0, 0x220), ("EV_OTHERFIELD", 17, 2, 8, 16, 0, 0, 0x230),
            ],
            FN_INVOKE_FAIL => &[("EV_OUT", 0, 2, 4, 8, 0, 0, 0)],
            _ => &[("EV_STRING", 29, 2, 0, 0, 0, 0, 0), ("EV_XSTRING", 30, 2, 0, 0, 0, 0, 0), ("ET_HUGE", 5, 7, 10, 20, 0, 0, 0x240)],
        };
        let Some(&(name, kind, direction, nuc, uc, optional, decimals, handle)) = rows.get(index as usize) else {
            return fail(info, 20, "bad parameter");
        };
        // Offsets written down independently of the product: 31 characters of name, then type,
        // direction, nucLength, ucLength, decimals, the aligned type handle and `optional`.
        let (kind_at, direction_at, nuc_at, uc_at, decimals_at, handle_at, optional_at) =
            if WIDE { (64, 68, 72, 76, 80, 88, 318) } else { (32, 36, 40, 44, 48, 56, 175) };
        let base = out as *mut u8;
        write(out, name);
        *(base.add(kind_at) as *mut u32) = kind;
        *(base.add(direction_at) as *mut u32) = direction;
        *(base.add(nuc_at) as *mut u32) = nuc;
        *(base.add(uc_at) as *mut u32) = uc;
        *(base.add(decimals_at) as *mut u32) = decimals;
        *(base.add(handle_at) as *mut u64) = handle;
        *base.add(optional_at) = optional;
        return 0;
    }
    if descriptor as usize != FN_YFM || index > 3 { return fail(info, 20, "bad parameter"); }
    // (name, RFCTYPE, RFC_DIRECTION, nucLength, ucLength, optional)
    let (name, kind, direction, nuc, uc, optional) = [
        ("IV_MODE", 0u32, 1u32, 10u32, 20u32, 0u8),
        ("IT_SOURCE", 5, 1, 255, 510, 1),
        ("ET_MESSAGES", 5, 2, 548, 1088, 0),
        ("EV_LIVE_HASH", 0, 2, 64, 128, 0),
    ][index as usize];
    // Byte offsets written down independently of the product: 31 characters of name, then
    // type, direction, nucLength and ucLength, and `optional` after the 80-character text.
    let (kind_at, direction_at, nuc_at, uc_at, optional_at) =
        if WIDE { (64, 68, 72, 76, 318) } else { (32, 36, 40, 44, 175) };
    let base = out as *mut u8;
    write(out, name);
    *(base.add(kind_at) as *mut u32) = kind;
    *(base.add(direction_at) as *mut u32) = direction;
    *(base.add(nuc_at) as *mut u32) = nuc;
    *(base.add(uc_at) as *mut u32) = uc;
    *base.add(optional_at) = optional;
    0
}

"#,
    ),
    (
        "RfcGetFieldCount",
        r#"
#[no_mangle]
pub unsafe extern "C" fn RfcGetFieldCount(handle: *mut c_void, count: *mut c_uint, info: *mut c_void) -> c_int {
    *count = match handle as usize { 0x100 => 4, 0x200 => 5, 0x210 => 3, 0x220 => 1, 0x230 => 1, 0x240 => 1, 0x300 => 1, 0x400 => 1025, 0x500 => 17, 0x510 => 3, 0x520 => 8, 0x530 => 2, _ => return fail(info, 20, "bad field handle") };
    0
}
"#,
    ),
    (
        "RfcGetFieldDescByIndex",
        r#"
#[no_mangle]
pub unsafe extern "C" fn RfcGetFieldDescByIndex(handle: *mut c_void, index: c_uint, out: *mut c_void, info: *mut c_void) -> c_int {
    // (name, RFCTYPE, nucLength, decimals)
    let rows: &[(&str, u32, u32, u32)] = match handle as usize {
        0x100 => &[
            ("NAME", 0, 30, 0),
            ("CREATED", 1, 8, 0),
            ("AMOUNT", 2, 9, 2),
            ("NESTED", 17, 12, 0),
        ],
        0x200 => &[("NAME", 0, 10, 0), ("CREATED", 1, 8, 0), ("AMOUNT", 2, 9, 2), ("BLOB", 30, 0, 0), ("COUNT", 8, 4, 0)],
        0x210 => &[("LINE", 0, 12, 0), ("QTY", 9, 2, 0), ("BIN", 4, 2, 0)],
        0x220 => &[("ROWS", 5, 4, 0)], 0x230 => &[("ODD", 99, 4, 0)], 0x240 => &[("LINE", 0, 10, 0)], 0x300 => &[("", 0, 10, 0)],
        0x500 => &[
            ("CH", 0, 4, 0), ("NUM", 6, 3, 0), ("DAY", 1, 8, 0), ("TIM", 3, 6, 0), ("I1", 10, 1, 0), ("I2", 9, 2, 0), ("I4", 8, 4, 0), ("I8", 31, 8, 0),
            ("PACK", 2, 5, 2), ("FLT", 7, 8, 0), ("D16", 23, 16, 0), ("D34", 24, 34, 0), ("STR", 29, 0, 0), ("XSTR", 30, 0, 0), ("RAW", 4, 4, 0),
            ("NESTED", 17, 8, 0), ("ODD", 99, 4, 0),
        ],
        0x510 => &[("CH", 0, 4, 0), ("NAME", 0, 4, 0), ("NUM", 6, 3, 0)],
        0x520 => &[("LINE", 0, 10, 0), ("QTY", 9, 2, 0), ("BIN", 4, 2, 0), ("NAME", 29, 0, 0), ("BLOB", 30, 0, 0), ("AMOUNT", 2, 5, 2), ("NESTED", 17, 4, 0), ("ODD", 99, 4, 0)],
        0x530 => &[("LINE", 0, 8, 0), ("TEXT", 0, 4, 0)],
        _ => return fail(info, 20, "bad field handle"),
    };
    let Some(&(name, kind, nuc, decimals)) = rows.get(index as usize) else {
        return fail(info, 20, "bad field index");
    };
    // Byte offsets written down independently of the product: 31 characters of name, then
    // type, nucLength after nucOffset, and decimals after ucOffset.
    let (kind_at, nuc_at, decimals_at) = if WIDE { (64, 68, 84) } else { (32, 36, 52) };
    let base = out as *mut u8;
    write(out, name);
    *(base.add(kind_at) as *mut u32) = kind;
    *(base.add(nuc_at) as *mut u32) = nuc;
    *(base.add(decimals_at) as *mut u32) = decimals;
    0
}
"#,
    ),
    (
        "RfcGetBytes",
        r#"
#[no_mangle]
pub unsafe extern "C" fn RfcGetBytes(container: *mut c_void, name: *const c_void, buffer: *mut c_void, length: c_uint, info: *mut c_void) -> c_int {
    match at(container).fields.get(&read(name)) {
        Some(Value::Bytes(bytes)) if bytes.len() == length as usize => { std::ptr::copy_nonoverlapping(bytes.as_ptr(), buffer as *mut u8, bytes.len()); 0 }
        Some(Value::Bytes(_)) => fail(info, 13, "bad buffer size"),
        _ => fail(info, 20, "bad bytes field"),
    }
}
"#,
    ),
    (
        "RfcSetBytes",
        r#"
#[no_mangle]
pub unsafe extern "C" fn RfcSetBytes(container: *mut c_void, name: *const c_void, value: *const c_void, length: c_uint, info: *mut c_void) -> c_int {
    SET_BYTES.fetch_add(1, Ordering::SeqCst);
    let target = at(container);
    if !typed_function(target.function) || !matches!(target.kind, 0 | 1 | 3) { return fail(info, 20, "wrong type"); }
    let name = read(name);
    let allowed = match target.kind {
        0 => name == "IV_RAW",
        1 | 3 => matches!(name.as_str(), "RAW" | "BIN"),
        _ => false,
    };
    if !allowed { return fail(info, 20, "wrong type"); }
    target.fields.insert(name, Value::Bytes(std::slice::from_raw_parts(value as *const u8, length as usize).to_vec()));
    0
}
"#,
    ),
];

fn build(directory: &Path, wide: bool, omit: &[&str]) -> PathBuf {
    build_without_base(directory, wide, omit, &[])
}

/// Like [`build`], and the library does not export the base symbols `rename`: the function stays
/// in the source under another name.
fn build_without_base(directory: &Path, wide: bool, omit: &[&str], rename: &[&str]) -> PathBuf {
    let source = directory.join("fake.rs");
    let library = directory.join(format!(
        "fake_ext_{}.{}",
        if wide { "wide" } else { "narrow" },
        std::env::consts::DLL_EXTENSION
    ));
    let mut base = FAKE_BASE.to_owned();

    for name in rename {
        base = base.replace(&format!("fn {name}("), &format!("fn renamed_{name}("));
    }

    let mut text = format!("#![allow(dead_code)]\nconst WIDE: bool = {wide};\n{base}");

    for (name, code) in FAKE_EXT {
        if !omit.contains(&name) {
            text.push_str(code);
        }
    }

    std::fs::write(&source, text).unwrap();

    let status = std::process::Command::new(std::env::var_os("RUSTC").unwrap_or("rustc".into()))
        .args(["--crate-type", "cdylib", "--crate-name", "fake_ext"])
        .arg("-o")
        .arg(&library)
        .arg(&source)
        .status()
        .expect("rustc must be on the PATH to build the fake RFC library");

    assert!(status.success(), "rustc could not build the fake library");
    library
}

struct Fixture {
    // Keeps the library file for the lifetime of the test.
    _directory: tempfile::TempDir,
    path: PathBuf,
    api: DynamicRfcApi,
}

impl Fixture {
    fn new(wide: bool, omit: &[&str]) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let path = build(directory.path(), wide, omit);
        let library = RfcLibrary::load(&Env::test_paths(path.to_str().unwrap(), "", ""))
            .unwrap_or_else(|error| panic!("the fake must load: {error}"));
        let parameters = [
            ("ASHOST", "good.example.com"),
            ("SYSNR", "00"),
            ("CLIENT", "100"),
            ("USER", "user"),
            ("PASSWD", "secret"),
            ("LANG", "EN"),
        ]
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .to_vec();

        Self {
            _directory: directory,
            path,
            api: DynamicRfcApi::load(library, parameters).unwrap(),
        }
    }

    /// A counter the fake keeps; the same path maps the same library instance.
    fn counter(&self, name: &[u8]) -> u32 {
        counter_at(&self.path, name)
    }
}

fn counter_at(path: &Path, name: &[u8]) -> u32 {
    let library = unsafe { libloading::Library::new(path) }.unwrap();
    let counter: libloading::Symbol<unsafe extern "C" fn() -> u32> =
        unsafe { library.get(name) }.unwrap();

    unsafe { counter() }
}

const WIDTHS: [bool; 2] = [true, false];

fn column(name: &str, kind: CellKind) -> ColumnRead {
    ColumnRead {
        name: name.to_owned(),
        kind,
    }
}

fn pairs(items: &[(&str, &str)]) -> Vec<(String, String)> {
    items
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect()
}

fn deploy_call(name: &str, mode: &str, lines: &[&str]) -> FunctionCall {
    FunctionCall {
        function: "YTEST_FAKE_FUNCTION".to_owned(),
        imports: pairs(&[
            ("IV_OBJECT_TYPE", "TRAN"),
            ("IV_OBJECT_NAME", name),
            ("IV_MODE", mode),
        ]),
        tables: vec![TableWrite {
            name: "IT_SOURCE".to_owned(),
            rows: lines.iter().map(|line| pairs(&[("LINE", line)])).collect(),
        }],
        exports: vec![
            column("EV_STATUS", CellKind::Chars(20)),
            column("EV_LIVE_HASH", CellKind::Chars(64)),
        ],
        export_tables: vec![
            TableRead {
                name: "ET_SOURCE".to_owned(),
                columns: vec![column("LINE", CellKind::Chars(255))],
            },
            TableRead {
                name: "ET_MESSAGES".to_owned(),
                columns: vec![
                    column("TYPE", CellKind::Chars(1)),
                    column("ROW", CellKind::Int),
                    column("MESSAGE", CellKind::Chars(220)),
                ],
            },
        ],
    }
}

fn text(value: &str) -> Cell {
    Cell::Text(value.to_owned())
}

fn call_named(function: &str) -> FunctionCall {
    FunctionCall {
        function: function.to_owned(),
        ..FunctionCall::default()
    }
}

#[test]
fn the_ext_symbols_are_the_optional_part_of_the_abi() {
    assert_eq!(
        RfcSymbols::optional_names(),
        vec![
            "RfcGetRowCount",
            "RfcMoveTo",
            "RfcGetCurrentRow",
            "RfcGetInt",
            "RfcGetChars",
            "RfcSetChars",
            "RfcGetParameterCount",
            "RfcGetParameterDescByIndex",
        ]
    );

    let required = RfcSymbols::required_names();

    for name in RfcSymbols::optional_names() {
        assert!(!required.contains(&name), "{name} must stay optional");
    }
}

#[test]
fn fields_and_tables_round_trip_in_either_width() {
    for wide in WIDTHS {
        let mut fixture = Fixture::new(wide, &[]);
        let result = fixture
            .api
            .call_function(&deploy_call(
                "YTEST1",
                "READ",
                &["REPORT YTEST1.", "WRITE 'a'."],
            ))
            .unwrap_or_else(|error| panic!("wide {wide}: {error}"));

        assert_eq!(
            result.exports,
            vec![
                ("EV_STATUS".to_owned(), text("READ_OK")),
                ("EV_LIVE_HASH".to_owned(), text("hash-YTEST1")),
            ],
            "wide: {wide}"
        );
        assert_eq!(result.tables[0].0, "ET_SOURCE");
        assert_eq!(
            result.tables[0].1,
            vec![vec![text("REPORT YTEST1.")], vec![text("WRITE 'a'.")]],
            "wide: {wide}"
        );
        assert_eq!(fixture.counter(b"fake_creates\0"), 1);
        assert_eq!(fixture.counter(b"fake_destroys\0"), 1);
        // Three header fields and two source lines.
        assert_eq!(fixture.counter(b"fake_sets\0"), 5);
    }
}

#[test]
fn a_multi_row_message_table_reads_text_and_int_cells_in_either_width() {
    for wide in WIDTHS {
        let mut fixture = Fixture::new(wide, &[]);
        let result = fixture
            .api
            .call_function(&deploy_call("MULTI", "CREATE", &[]))
            .unwrap_or_else(|error| panic!("wide {wide}: {error}"));
        let (name, rows) = &result.tables[1];

        assert_eq!(name, "ET_MESSAGES");
        assert_eq!(
            rows,
            &vec![
                vec![text("S"), Cell::Int(0), text("first message")],
                vec![text("W"), Cell::Int(1), text("second message")],
                // A negative INT4 and a message that is shorter than its field (blanks trimmed).
                vec![text("E"), Cell::Int(-2), text("third message for CREATE")],
            ],
            "wide: {wide}"
        );
        assert!(result.tables[0].1.is_empty(), "no source lines were sent");
    }
}

#[test]
fn a_non_ascii_line_reaches_a_utf16_library_and_is_refused_by_a_single_byte_one() {
    let mut wide = Fixture::new(true, &[]);
    let result = wide
        .api
        .call_function(&deploy_call("YTEST1", "READ", &["* Ärger"]))
        .unwrap();

    assert_eq!(result.tables[0].1, vec![vec![text("* Ärger")]]);

    let mut narrow = Fixture::new(false, &[]);
    let error = narrow
        .api
        .call_function(&deploy_call("YTEST1", "READ", &["* Ärger"]))
        .unwrap_err();

    assert!(
        matches!(&error, TransportError::Protocol(message)
            if message.contains("a single-byte RFC library accepts ASCII only")),
        "{error:?}"
    );
    // The refusal came before the invoke, so nothing was sent; the function is still destroyed.
    assert!(!error.was_sent());
    assert_eq!(
        narrow.counter(b"fake_destroys\0"),
        narrow.counter(b"fake_creates\0")
    );
}

#[test]
fn an_abap_exception_carries_its_key_and_text_and_counts_as_sent() {
    for wide in WIDTHS {
        let mut fixture = Fixture::new(wide, &[]);
        let error = fixture
            .api
            .call_function(&call_named("ABAP_EXC"))
            .unwrap_err();

        assert_eq!(
            error,
            TransportError::Sent(Box::new(TransportError::Protocol(
                "RfcInvoke [ZCX_EXC_KEY]: fake abap exception (RFC code 5)".to_owned()
            ))),
            "wide: {wide}"
        );
        assert!(error.was_sent());
        assert_eq!(
            fixture.counter(b"fake_destroys\0"),
            fixture.counter(b"fake_creates\0"),
            "the function is destroyed after a failed invoke"
        );
    }
}

#[test]
fn a_function_description_lists_its_parameters_in_either_width() {
    for wide in WIDTHS {
        let mut fixture = Fixture::new(wide, &[]);
        let info = fixture
            .api
            .describe_function("YTEST_FAKE_FUNCTION")
            .unwrap_or_else(|error| panic!("wide {wide}: {error}"))
            .expect("the function exists");
        let summary = info
            .parameters
            .iter()
            .map(|parameter| {
                (
                    parameter.name.as_str(),
                    parameter.kind,
                    parameter.direction,
                    parameter.nuc_length,
                    parameter.uc_length,
                    parameter.optional,
                )
            })
            .collect::<Vec<_>>();

        assert_eq!(info.name, "YTEST_FAKE_FUNCTION");
        assert_eq!(
            summary,
            vec![
                (
                    "IV_MODE",
                    ParameterType::Char,
                    Direction::Import,
                    10,
                    20,
                    false
                ),
                (
                    "IT_SOURCE",
                    ParameterType::Table,
                    Direction::Import,
                    255,
                    510,
                    true
                ),
                (
                    "ET_MESSAGES",
                    ParameterType::Table,
                    Direction::Export,
                    548,
                    1088,
                    false
                ),
                (
                    "EV_LIVE_HASH",
                    ParameterType::Char,
                    Direction::Export,
                    64,
                    128,
                    false
                ),
            ],
            "wide: {wide}"
        );
        assert_eq!(
            fixture.counter(b"fake_creates\0"),
            0,
            "a lookup creates nothing"
        );
    }
}

#[test]
fn an_absent_function_is_none_and_any_other_lookup_failure_is_an_error() {
    for wide in WIDTHS {
        let mut fixture = Fixture::new(wide, &[]);

        assert_eq!(fixture.api.describe_function("MISSING_FM").unwrap(), None);

        let error = fixture.api.describe_function("OTHER_FM").unwrap_err();

        assert!(
            matches!(&error, TransportError::Protocol(message)
                if message.contains("RfcGetFunctionDesc") && message.contains("bad function")),
            "{error:?}"
        );
        // A description of a function without parameter metadata fails, never reads as absent.
        let error = fixture
            .api
            .describe_function("SADT_REST_RFC_ENDPOINT")
            .unwrap_err();

        assert!(
            error.to_string().contains("RfcGetParameterCount"),
            "{error:?}"
        );
    }
}

#[test]
fn null_handles_from_the_library_are_errors_and_the_function_is_still_destroyed() {
    for wide in WIDTHS {
        let mut fixture = Fixture::new(wide, &[]);
        let error = fixture
            .api
            .call_function(&call_named("NO_SUCH"))
            .unwrap_err();

        assert!(
            error.to_string().contains("RfcGetFunctionDesc"),
            "{error:?}"
        );

        let error = fixture
            .api
            .call_function(&call_named("NULL_CREATE"))
            .unwrap_err();

        assert!(error.to_string().contains("RfcCreateFunction"), "{error:?}");

        let mut call = call_named("NULL_ROW");

        call.export_tables.push(TableRead {
            name: "ET_MESSAGES".to_owned(),
            columns: vec![column("TYPE", CellKind::Chars(1))],
        });

        let error = fixture.api.call_function(&call).unwrap_err();

        assert!(error.to_string().contains("RfcGetCurrentRow"), "{error:?}");
        assert!(
            error.was_sent(),
            "a read after the invoke is post-send: {error:?}"
        );
        // Created: NULL_CREATE and NULL_ROW; the null create has nothing to destroy.
        assert_eq!(fixture.counter(b"fake_creates\0"), 2);
        assert_eq!(fixture.counter(b"fake_destroys\0"), 1);
    }
}

#[test]
fn input_that_is_over_length_or_malformed_never_reaches_the_library() {
    let mut fixture = Fixture::new(true, &[]);
    let long = "x".repeat(256);
    let mut cases = vec![
        deploy_call("YTEST1", &long, &[]),
        deploy_call("YTEST1", "READ", &[long.as_str()]),
        call_named(""),
        call_named("HAS BLANK"),
        call_named(&"F".repeat(31)),
    ];

    let mut bad_field = deploy_call("YTEST1", "READ", &[]);

    bad_field.imports.push(("".to_owned(), "x".to_owned()));
    cases.push(bad_field);

    let mut bad_column = deploy_call("YTEST1", "READ", &[]);

    bad_column
        .exports
        .push(column("EV_STATUS", CellKind::Chars(0)));
    cases.push(bad_column);

    let mut wide_column = deploy_call("YTEST1", "READ", &[]);

    wide_column
        .exports
        .push(column("EV_STATUS", CellKind::Chars(256)));
    cases.push(wide_column);

    let mut bad_table = deploy_call("YTEST1", "READ", &[]);

    bad_table.tables[0].rows.push(pairs(&[("LI NE", "x")]));
    cases.push(bad_table);

    for call in cases {
        let error = fixture.api.call_function(&call).unwrap_err();

        assert!(
            matches!(&error, TransportError::Protocol(message) if message.starts_with("RFC call: ")),
            "{error:?}"
        );
        assert!(!error.was_sent());
    }

    let error = fixture.api.describe_function("HAS BLANK").unwrap_err();

    assert!(matches!(error, TransportError::Protocol(_)), "{error:?}");
    assert_eq!(fixture.counter(b"fake_creates\0"), 0);
    assert_eq!(fixture.counter(b"fake_sets\0"), 0);
}

#[test]
fn a_library_that_refuses_a_value_or_a_wrong_typed_access_reports_an_error_in_either_width() {
    for wide in WIDTHS {
        let mut fixture = Fixture::new(wide, &[]);

        // Longer than the field IV_MODE (10 characters): the library refuses.
        let error = fixture
            .api
            .call_function(&deploy_call("YTEST1", "ELEVENCHARS", &[]))
            .unwrap_err();

        assert!(error.to_string().contains("RfcSetChars"), "{error:?}");
        assert!(error.to_string().contains("buffer too small"), "{error:?}");
        assert!(!error.was_sent());

        // A table name used as a field, and a field name used as a table.
        let mut as_field = deploy_call("YTEST1", "READ", &[]);

        as_field
            .imports
            .push(("IT_SOURCE".to_owned(), "x".to_owned()));
        assert!(
            fixture
                .api
                .call_function(&as_field)
                .unwrap_err()
                .to_string()
                .contains("wrong type")
        );

        let mut as_table = deploy_call("YTEST1", "READ", &[]);

        as_table.tables.push(TableWrite {
            name: "IV_MODE".to_owned(),
            rows: Vec::new(),
        });
        assert!(
            fixture
                .api
                .call_function(&as_table)
                .unwrap_err()
                .to_string()
                .contains("RfcGetTable")
        );

        // A character field read as INT4, an INT4 field read as characters, and a buffer that is
        // shorter than the value.
        let mut as_int = deploy_call("YTEST1", "READ", &[]);

        as_int.exports = vec![column("EV_STATUS", CellKind::Int)];
        as_int.export_tables.clear();

        let error = fixture.api.call_function(&as_int).unwrap_err();

        assert!(error.to_string().contains("RfcGetInt"), "{error:?}");
        assert!(error.was_sent(), "{error:?}");

        let mut as_chars = deploy_call("YTEST1", "READ", &[]);

        as_chars.exports.clear();
        as_chars.export_tables = vec![TableRead {
            name: "ET_MESSAGES".to_owned(),
            columns: vec![column("ROW", CellKind::Chars(5))],
        }];
        assert!(
            fixture
                .api
                .call_function(&as_chars)
                .unwrap_err()
                .to_string()
                .contains("RfcGetChars")
        );

        let mut short = deploy_call("YTEST1", "READ", &[]);

        short.exports = vec![column("EV_LIVE_HASH", CellKind::Chars(4))];
        short.export_tables.clear();

        let error = fixture.api.call_function(&short).unwrap_err();

        assert!(error.to_string().contains("buffer too small"), "{error:?}");
    }
}

#[test]
fn a_table_that_claims_more_rows_than_the_limit_is_an_error_not_an_allocation() {
    let mut fixture = Fixture::new(true, &[]);
    let mut call = call_named("HUGE_TABLE");

    call.export_tables.push(TableRead {
        name: "ET_MESSAGES".to_owned(),
        columns: vec![column("TYPE", CellKind::Chars(1))],
    });

    let error = fixture.api.call_function(&call).unwrap_err();

    assert!(error.is_post_send_uncertain(), "{error:?}");
    assert!(error.to_string().contains("1000000 rows"), "{error:?}");
}

#[test]
fn a_library_without_the_ext_symbols_still_serves_sadt() {
    for wide in WIDTHS {
        let all = RfcSymbols::optional_names();
        let mut fixture = Fixture::new(wide, &all);
        let message = fixture.api.function_support().unwrap_err();

        for name in &all {
            assert!(message.contains(name), "{message}");
        }

        assert!(message.contains("function module calls"), "{message}");
        assert!(
            message.contains("ADT and SADT are not affected"),
            "{message}"
        );
        assert_eq!(
            fixture
                .api
                .call_function(&deploy_call("YTEST1", "READ", &[]))
                .unwrap_err(),
            TransportError::Protocol(message.clone())
        );
        assert_eq!(
            fixture
                .api
                .describe_function("YTEST_FAKE_FUNCTION")
                .unwrap_err(),
            TransportError::Protocol(message)
        );
        assert_eq!(fixture.counter(b"fake_creates\0"), 0);

        let response = fixture
            .api
            .invoke(RfcEndpointRequest {
                function: "SADT_REST_RFC_ENDPOINT",
                method: "GET".to_owned(),
                uri: "/sap/bc/adt/discovery".to_owned(),
                version: "HTTP/1.1".to_owned(),
                headers: BTreeMap::from([("Accept".to_owned(), "text/plain".to_owned())]),
                body: Vec::new(),
            })
            .unwrap_or_else(|error| panic!("wide {wide}: {error}"));

        assert_eq!(
            (response.status, response.body.as_slice()),
            (200, &b"ok"[..])
        );
    }
}

#[test]
fn one_missing_ext_symbol_disables_the_whole_ext_path_and_names_only_that_symbol() {
    let mut fixture = Fixture::new(true, &["RfcGetRowCount"]);
    let message = fixture.api.function_support().unwrap_err();

    assert!(message.contains("RfcGetRowCount"), "{message}");
    assert!(!message.contains("RfcMoveTo"), "{message}");
    assert!(
        fixture
            .api
            .call_function(&deploy_call("YTEST1", "READ", &[]))
            .is_err()
    );
    assert_eq!(fixture.counter(b"fake_creates\0"), 0);
}

#[test]
fn a_library_with_the_ext_symbols_reports_support_and_sadt_is_unchanged() {
    let mut fixture = Fixture::new(true, &[]);

    assert_eq!(fixture.api.function_support(), Ok(()));
    assert_eq!(
        fixture
            .api
            .invoke(RfcEndpointRequest {
                function: "SADT_REST_RFC_ENDPOINT",
                method: "GET".to_owned(),
                uri: "/sap/bc/adt/discovery".to_owned(),
                version: "HTTP/1.1".to_owned(),
                headers: BTreeMap::from([("Accept".to_owned(), "text/plain".to_owned())]),
                body: Vec::new(),
            })
            .unwrap()
            .status,
        200
    );
}

// ---- typed parameter and field metadata --------------------------------------------------------

fn field(name: &str, abap_type: AbapType, length: u32, decimals: u32) -> FieldType {
    FieldType {
        name: name.to_owned(),
        abap_type,
        length,
        decimals,
    }
}

#[test]
fn a_typed_description_lists_abap_types_lengths_decimals_and_line_fields() {
    for wide in WIDTHS {
        let mut fixture = Fixture::new(wide, &[]);
        let function = fixture
            .api
            .describe_function_types("YTEST_TYPED_FUNCTION")
            .unwrap_or_else(|error| panic!("wide {wide}: {error}"))
            .expect("the function exists");

        assert_eq!(function.name, "YTEST_TYPED_FUNCTION", "wide: {wide}");
        assert_eq!(
            function,
            TypedFunction {
                name: "YTEST_TYPED_FUNCTION".to_owned(),
                parameters: vec![
                    TypedParameter {
                        name: "IV_AMOUNT".to_owned(),
                        direction: Direction::Import,
                        abap_type: AbapType::Packed,
                        length: 8,
                        decimals: 2,
                        optional: false,
                        fields: Vec::new(),
                    },
                    TypedParameter {
                        name: "EV_STATUS".to_owned(),
                        direction: Direction::Export,
                        abap_type: AbapType::Structure,
                        length: 40,
                        decimals: 0,
                        optional: false,
                        fields: vec![
                            field("NAME", AbapType::Char, 30, 0),
                            field("CREATED", AbapType::Date, 8, 0),
                            field("AMOUNT", AbapType::Packed, 9, 2),
                            // A nested structure is listed once, without its own fields.
                            field("NESTED", AbapType::Structure, 12, 0),
                        ],
                    },
                    TypedParameter {
                        name: "IT_ELEMENTARY".to_owned(),
                        direction: Direction::Tables,
                        abap_type: AbapType::Table,
                        length: 30,
                        decimals: 0,
                        optional: false,
                        // An elementary line type keeps the field name the library gives.
                        fields: vec![field("", AbapType::Char, 10, 0)],
                    },
                ],
            },
            "wide: {wide}"
        );
        assert_eq!(
            fixture.api.describe_function_types("MISSING_FM").unwrap(),
            None,
            "wide: {wide}"
        );
        assert_eq!(fixture.counter(b"fake_creates\0"), 0);
    }
}

#[test]
fn a_typed_description_over_the_field_limit_or_without_a_type_handle_is_an_error() {
    for wide in WIDTHS {
        let mut fixture = Fixture::new(wide, &[]);
        for (function, parameter, count, limit) in [
            ("YTEST_TYPED_MANY", "IT_WIDE", "1025", "1024"),
            ("YTEST_FAKE_FUNCTION", "IT_SOURCE", "", ""),
        ] {
            let error = fixture.api.describe_function_types(function).unwrap_err();
            let text = error.to_string();

            assert!(matches!(&error, TransportError::Protocol(_)), "{text}");
            assert!(
                text.contains(function)
                    && text.contains(parameter)
                    && text.contains(count)
                    && text.contains(limit),
                "wide {wide}: {text}"
            );
            assert!(!error.was_sent());
        }
        assert_eq!(fixture.counter(b"fake_creates\0"), 0);
    }
}

#[test]
fn a_library_without_the_field_symbols_refuses_typed_descriptions_only() {
    assert_eq!(
        RfcSymbols::typed_names(),
        vec![
            "RfcGetFieldCount",
            "RfcGetFieldDescByIndex",
            "RfcGetBytes",
            "RfcSetBytes"
        ]
    );

    for missing in RfcSymbols::typed_names() {
        let mut fixture = Fixture::new(true, &[missing]);
        let error = fixture
            .api
            .describe_function_types("YTEST_TYPED_FUNCTION")
            .unwrap_err();

        assert_eq!(
            error,
            TransportError::Protocol(format!(
                "the RFC library does not export {missing}; typed function calls are unavailable"
            ))
        );
        assert!(
            fixture
                .api
                .describe_function("YTEST_FAKE_FUNCTION")
                .unwrap()
                .is_some()
        );
        assert!(
            fixture
                .api
                .call_function(&deploy_call("YTEST1", "READ", &[]))
                .is_ok()
        );
        assert_eq!(fixture.counter(b"fake_creates\0"), 1);
    }
}

struct PlainApi;

impl FunctionApi for PlainApi {
    fn describe_function(&mut self, _: &str) -> Result<Option<FunctionInfo>, TransportError> {
        Ok(None)
    }

    fn call_function(&mut self, _: &FunctionCall) -> Result<FunctionResult, TransportError> {
        Ok(FunctionResult::default())
    }
}

#[test]
fn a_function_layer_without_types_refuses_a_typed_description() {
    let mut api = PlainApi;
    let refused = TransportError::Protocol(
        "RFC call: this function layer does not serve typed calls".to_owned(),
    );

    assert_eq!(api.describe_function_types("ANY_FUNCTION"), Err(refused));
    assert_eq!(api.describe_function("ANY_FUNCTION"), Ok(None));
}

// ---- the typed RFC_READ_TABLE read -------------------------------------------------------------

use abapreach::transport::TableCall;

fn read_call(table: &str, fields: &[&str], rows: u32) -> TableCall {
    TableCall::for_test(table, fields, &["SEQNO = '000'"], rows).unwrap()
}

fn fail_next_create(path: &Path) {
    let library = unsafe { libloading::Library::new(path) }.unwrap();
    let arm: libloading::Symbol<unsafe extern "C" fn() -> u32> =
        unsafe { library.get(b"fake_fail_next_create\0") }.unwrap();

    unsafe { arm() };
}

#[test]
fn the_table_read_cuts_a_row_wider_than_the_generic_call_allows_in_either_width() {
    for wide in WIDTHS {
        let mut fixture = Fixture::new(wide, &[]);
        let call = read_call("SNAP", &["SEQNO", "FLIST", "FLIST02"], 2);
        let rows = fixture
            .api
            .read_table(&call)
            .unwrap_or_else(|error| panic!("wide {wide}: {error}"));

        assert_eq!(rows.columns, ["SEQNO", "FLIST", "FLIST02"], "wide: {wide}");
        // 403 characters: the row buffer is 512 wide, which the generic call would refuse.
        assert_eq!(
            rows.rows,
            [
                ["000".to_owned(), "FC007X_ERROR".to_owned(), "x".repeat(200)],
                ["001".to_owned(), "FC007X_ERROR".to_owned(), "x".repeat(200)],
            ],
            "wide: {wide}"
        );
        // QUERY_TABLE, ROWCOUNT, three field rows and one condition line reached the library.
        assert_eq!(fixture.counter(b"fake_sets\0"), 6, "wide: {wide}");
        assert_eq!(fixture.counter(b"fake_creates\0"), 1);
        assert_eq!(fixture.counter(b"fake_destroys\0"), 1);

        // ROWCOUNT is what the library sees: a larger one gives what the fake has, three rows.
        let more = fixture
            .api
            .read_table(&read_call("SNAP", &["SEQNO"], 50))
            .unwrap();

        assert_eq!(more.rows.len(), 3, "wide: {wide}");
    }
}

#[test]
fn a_table_read_that_fails_at_any_stage_is_an_error_and_leaves_no_function_behind() {
    for wide in WIDTHS {
        // Setting an import, the invoke and reading a row each fail on their own.
        for (table, needle) in [
            ("ZFAIL_SET", "RfcSetChars"),
            ("ZFAIL_INVOKE", "[TABLE_NOT_AVAILABLE]"),
            ("ZFAIL_READ", "RfcGetChars"),
        ] {
            let mut fixture = Fixture::new(wide, &[]);
            let error = fixture
                .api
                .read_table(&read_call(table, &["SEQNO", "FLIST"], 3))
                .unwrap_err();

            assert!(
                error.to_string().contains(needle),
                "{table} wide {wide}: {error}"
            );
            assert_eq!(
                fixture.counter(b"fake_destroys\0"),
                fixture.counter(b"fake_creates\0"),
                "{table} wide {wide}: the function is destroyed"
            );
        }

        // The creation fails: there is no function to destroy, and the next call works.
        let mut fixture = Fixture::new(wide, &[]);

        fail_next_create(&fixture.path);

        let error = fixture
            .api
            .read_table(&read_call("SNAP", &["SEQNO"], 1))
            .unwrap_err();

        assert!(
            error.to_string().contains("cannot create"),
            "wide {wide}: {error}"
        );
        assert_eq!(fixture.counter(b"fake_destroys\0"), 0);
        assert!(
            fixture
                .api
                .read_table(&read_call("SNAP", &["SEQNO"], 1))
                .is_ok()
        );
        assert_eq!(fixture.counter(b"fake_destroys\0"), 1);
    }
}

#[test]
fn a_library_without_the_function_symbols_cannot_read_a_table() {
    let mut fixture = Fixture::new(true, &["RfcGetChars"]);
    let error = fixture
        .api
        .read_table(&read_call("SNAP", &["SEQNO"], 1))
        .unwrap_err();

    assert!(error.to_string().contains("RfcGetChars"), "{error}");
    assert_eq!(fixture.counter(b"fake_creates\0"), 0);
}

// ---- the typed RFC_SYSTEM_INFO call ------------------------------------------------------------

fn sysinfo_fail(path: &Path, stage: u32) {
    let library = unsafe { libloading::Library::new(path) }.unwrap();
    let arm: libloading::Symbol<unsafe extern "C" fn(u32) -> u32> =
        unsafe { library.get(b"fake_sysinfo_fail\0") }.unwrap();

    unsafe { arm(stage) };
}

/// A failed call leaves nothing behind: every function it created is destroyed.
fn assert_clean(fixture: &Fixture, context: &str) {
    assert_eq!(
        fixture.counter(b"fake_destroys\0"),
        fixture.counter(b"fake_creates\0"),
        "{context}: the function is destroyed"
    );
}

#[test]
fn the_system_info_call_names_the_function_and_the_structure_and_trims_the_fields() {
    for wide in WIDTHS {
        let mut fixture = Fixture::new(wide, &[]);
        let info = fixture
            .api
            .system_info()
            .unwrap_or_else(|error| panic!("wide {wide}: {error}"));

        // The fake knows only `RFC_SYSTEM_INFO` for the function and `RFCSI_EXPORT` for the
        // structure, and pads every field to its width: the trailing blanks are gone.
        assert_eq!(info.instance, "apphost_HD1_00", "wide: {wide}");
        assert_eq!(info.host, "apphost", "wide: {wide}");
        assert_eq!(info.system_id, "HD1", "wide: {wide}");
        assert_eq!(info.release, "750", "wide: {wide}");
        assert_eq!(info.kernel, "753", "wide: {wide}");
        assert_eq!(info.database, "DB6", "wide: {wide}");
        assert!(info.invoke_time.is_some(), "wide: {wide}");
        assert_eq!(fixture.counter(b"fake_creates\0"), 1, "wide: {wide}");
        assert_eq!(fixture.counter(b"fake_destroys\0"), 1, "wide: {wide}");
        // The call pattern: one structure read and each of the six CHAR fields read once with
        // `RfcGetChars`. The fake refuses a string read of a CHAR field with code 20, as the
        // SDK does, so a regression to `RfcGetString` fails here; the counters pin it too.
        assert_eq!(fixture.counter(b"fake_structure_gets\0"), 1, "wide: {wide}");
        assert_eq!(fixture.counter(b"fake_chars_gets\0"), 6, "wide: {wide}");
        assert_eq!(fixture.counter(b"fake_string_lengths\0"), 0, "wide: {wide}");
        assert_eq!(fixture.counter(b"fake_string_gets\0"), 0, "wide: {wide}");
        // No parameter was set: the call sends nothing of its own.
        assert_eq!(fixture.counter(b"fake_sets\0"), 0, "wide: {wide}");
    }
}

#[test]
fn the_system_info_buffers_are_the_field_width_in_either_width() {
    // The fake refuses a buffer of any other size than the field width, so a successful read is
    // the proof; a second
    // call on the same connection reads the same values and keeps the handles balanced.
    for wide in WIDTHS {
        let mut fixture = Fixture::new(wide, &[]);
        let first = fixture.api.system_info().unwrap();
        let second = fixture.api.system_info().unwrap();

        assert_eq!(
            (first.instance.as_str(), first.release.as_str()),
            (second.instance.as_str(), second.release.as_str()),
            "wide: {wide}"
        );
        assert_eq!(fixture.counter(b"fake_creates\0"), 2, "wide: {wide}");
        assert_eq!(fixture.counter(b"fake_destroys\0"), 2, "wide: {wide}");
    }
}

#[test]
fn a_system_info_call_that_fails_at_any_stage_is_an_error_and_leaves_no_function_behind() {
    for wide in WIDTHS {
        // The invoke, the structure and a character read each fail on their own.
        for (stage, needle) in [
            (1, "RfcInvoke: system info invoke failed"),
            (2, "RfcGetStructure"),
            (3, "RfcGetChars: bad get chars"),
        ] {
            let mut fixture = Fixture::new(wide, &[]);

            sysinfo_fail(&fixture.path, stage);

            let error = fixture.api.system_info().unwrap_err();

            assert!(
                error.to_string().contains(needle),
                "stage {stage} wide {wide}: {error}"
            );
            assert_eq!(
                fixture.counter(b"fake_creates\0"),
                1,
                "stage {stage} wide {wide}"
            );
            assert_clean(&fixture, &format!("stage {stage} wide {wide}"));
        }

        // The creation fails: there is no function to destroy, and the next call works.
        let mut fixture = Fixture::new(wide, &[]);

        fail_next_create(&fixture.path);

        let error = fixture.api.system_info().unwrap_err();

        assert!(
            error.to_string().contains("cannot create"),
            "wide {wide}: {error}"
        );
        assert_eq!(fixture.counter(b"fake_destroys\0"), 0, "wide: {wide}");
        assert!(fixture.api.system_info().is_ok(), "wide: {wide}");
        assert_eq!(fixture.counter(b"fake_destroys\0"), 1, "wide: {wide}");
    }
}

#[test]
fn a_host_that_cannot_be_read_only_drops_the_host() {
    for wide in WIDTHS {
        let mut fixture = Fixture::new(wide, &[]);

        sysinfo_fail(&fixture.path, 4);

        let info = fixture
            .api
            .system_info()
            .unwrap_or_else(|error| panic!("wide {wide}: {error}"));

        assert_eq!(info.host, "", "wide: {wide}");
        assert_eq!(info.instance, "apphost_HD1_00", "wide: {wide}");
        assert_eq!(info.release, "750", "wide: {wide}");
        assert_clean(&fixture, &format!("wide {wide}"));
    }
}

#[test]
fn a_library_without_rfc_get_chars_reports_it_before_the_invoke() {
    for wide in WIDTHS {
        let mut fixture = Fixture::new(wide, &["RfcGetChars"]);
        let error = fixture.api.system_info().unwrap_err();

        assert!(
            error.to_string().contains("RfcGetChars"),
            "wide {wide}: {error}"
        );
        assert_eq!(fixture.counter(b"fake_chars_gets\0"), 0, "wide: {wide}");
        assert_clean(&fixture, &format!("wide {wide}"));
    }
}

#[test]
fn a_library_without_a_symbol_the_call_reads_with_never_reaches_system_info() {
    for wide in WIDTHS {
        for symbol in [
            "RfcGetString",
            "RfcGetStringLength",
            "RfcGetStructure",
            "RfcInvoke",
        ] {
            let directory = tempfile::tempdir().unwrap();
            let path = build_without_base(directory.path(), wide, &[], &[symbol]);
            let library = RfcLibrary::load(&Env::test_paths(path.to_str().unwrap(), "", ""))
                .unwrap_or_else(|error| panic!("the fake must load: {error}"));
            let parameters = vec![("ASHOST".to_owned(), "good.example.com".to_owned())];
            let error = match DynamicRfcApi::load(library, parameters) {
                Ok(_) => panic!("{symbol} wide {wide}: the API must not load"),
                Err(error) => error,
            };

            assert!(error.contains(symbol), "{symbol} wide {wide}: {error}");
            assert_eq!(
                counter_at(&path, b"fake_creates\0"),
                0,
                "{symbol} wide {wide}"
            );
        }
    }
}

// ---- the typed function call -------------------------------------------------------------------

fn tv_text(value: &str) -> TypedValue {
    TypedValue::Text(value.to_owned())
}

fn tv_bytes(value: &[u8]) -> TypedValue {
    TypedValue::Bytes(value.to_vec())
}

fn pair(name: &str, value: TypedValue) -> (String, TypedValue) {
    (name.to_owned(), value)
}

fn tcall(function: &str, inputs: &[(&str, TypedValue)], outputs: &[&str]) -> TypedCall {
    TypedCall {
        function: function.to_owned(),
        inputs: inputs
            .iter()
            .map(|(name, value)| ((*name).to_owned(), value.clone()))
            .collect(),
        outputs: outputs.iter().map(|name| (*name).to_owned()).collect(),
    }
}

#[test]
fn a_typed_call_reads_each_scalar_type_in_either_width() {
    let expected = vec![
        pair("EV_TEXT", tv_text("abcdefghij")),
        pair("EV_NUMC", tv_text("00042")),
        pair("EV_DATE", tv_text("20261225")),
        pair("EV_TIME", tv_text("123456")),
        pair("EV_INT1", tv_text("7")),
        pair("EV_INT2", tv_text("300")),
        pair("EV_INT4", tv_text("-12345")),
        pair("EV_PACKED", tv_text("1234.56")),
        pair("EV_FLOAT", tv_text("1.5E+02")),
        pair("EV_INT8", tv_text("1234567890123")),
        pair("EV_DEC16", tv_text("0.123456789")),
        pair("EV_DEC34", tv_text("1234567890.12345678901234")),
        pair("EV_STRING", tv_text("a string longer than one char field")),
        pair("EV_XSTRING", tv_bytes(&[0, 1, 254, 255])),
        pair("EV_RAW", tv_bytes(&[0xde, 0xad, 0xbe, 0xef])),
        pair("CV_CHANGE", tv_text("sent")),
    ];

    for wide in WIDTHS {
        let mut fixture = Fixture::new(wide, &[]);
        let names: Vec<&str> = expected.iter().map(|(name, _)| name.as_str()).collect();
        let call = tcall(
            "YTEST_SCALARS",
            &[("IV_TEXT", tv_text("abcd")), ("CV_CHANGE", tv_text("sent"))],
            &names,
        );
        let result = fixture
            .api
            .call_function_typed(&call)
            .unwrap_or_else(|error| panic!("wide {wide}: {error}"));

        assert_eq!(result.outputs, expected, "wide: {wide}");
        // A String and an XString ask their length in the cap check and again in the read;
        // packed and float use one `RfcGetString` call into 64 characters.
        assert_eq!(fixture.counter(b"fake_string_lengths\0"), 4, "wide: {wide}");
        assert_eq!(fixture.counter(b"fake_string_gets\0"), 6, "wide: {wide}");
        assert_eq!(fixture.counter(b"fake_sets\0"), 2, "wide: {wide}");
        assert_eq!(fixture.counter(b"fake_creates\0"), 1, "wide: {wide}");
        assert_eq!(fixture.counter(b"fake_destroys\0"), 1, "wide: {wide}");
    }
}

#[test]
fn a_typed_call_reads_structures_and_tables_by_the_fields_of_the_description() {
    let row = |line: &str, qty: &str, bin: &[u8]| {
        vec![
            pair("LINE", tv_text(line)),
            pair("QTY", tv_text(qty)),
            pair("BIN", tv_bytes(bin)),
        ]
    };
    let expected = vec![
        pair(
            "ET_ITEMS",
            TypedValue::Table(vec![
                row("first", "2", &[1, 2]),
                row("second", "300", &[3, 4]),
            ]),
        ),
        pair(
            "EV_HEADER",
            TypedValue::Structure(vec![
                pair("NAME", tv_text("header")),
                pair("CREATED", tv_text("20260102")),
                pair("AMOUNT", tv_text("99.50")),
                pair("BLOB", tv_bytes(&[0xaa, 0xbb, 0xcc])),
                pair("COUNT", tv_text("42")),
            ]),
        ),
    ];

    for wide in WIDTHS {
        let mut fixture = Fixture::new(wide, &[]);
        let call = tcall(
            "YTEST_COMPOSITE",
            &[("IV_ID", tv_text("ID01"))],
            &["ET_ITEMS", "EV_HEADER"],
        );
        let result = fixture
            .api
            .call_function_typed(&call)
            .unwrap_or_else(|error| panic!("wide {wide}: {error}"));

        assert_eq!(result.outputs, expected, "wide: {wide}");
        assert_eq!(fixture.counter(b"fake_creates\0"), 1, "wide: {wide}");
        assert_eq!(fixture.counter(b"fake_destroys\0"), 1, "wide: {wide}");
    }
}

#[test]
fn a_typed_call_that_cannot_be_served_is_refused_before_anything_is_created() {
    let mut fixture = Fixture::new(true, &[]);
    let missing = TypedCall {
        function: "MISSING_FM".to_owned(),
        ..TypedCall::default()
    };
    let r =
        |inputs: &[(&str, TypedValue)], outputs: &[&str]| tcall("YTEST_REFUSED", inputs, outputs);
    let cases: Vec<(TypedCall, Vec<&str>)> = vec![
        (missing, vec!["MISSING_FM"]),
        (r(&[("NO_SUCH", tv_text("x"))], &[]), vec!["NO_SUCH"]),
        (r(&[], &["NO_SUCH"]), vec!["NO_SUCH"]),
        (r(&[("EV_GOOD", tv_text("x"))], &[]), vec!["EV_GOOD"]),
        (r(&[], &["IV_CHAR"]), vec!["IV_CHAR"]),
        (r(&[("IV_CHAR", tv_bytes(&[1]))], &[]), vec!["IV_CHAR"]),
        (r(&[("IV_NUM", tv_bytes(&[1]))], &[]), vec!["IV_NUM"]),
        (r(&[("IV_CHAR", tv_text("12345"))], &[]), vec!["IV_CHAR"]),
        (r(&[], &["EV_OTHER"]), vec!["EV_OTHER"]),
        (r(&[], &["EV_NESTED"]), vec!["EV_NESTED", "NESTED"]),
        (r(&[], &["EV_UNNAMED"]), vec!["EV_UNNAMED", "unnamed"]),
        (r(&[], &["EV_TABLEFIELD"]), vec!["EV_TABLEFIELD", "ROWS"]),
        (r(&[], &["EV_OTHERFIELD"]), vec!["EV_OTHERFIELD", "ODD"]),
    ];

    for (call, needles) in cases {
        let error = fixture.api.call_function_typed(&call).unwrap_err();
        let TransportError::Protocol(protocol) = &error else {
            panic!("{error:?}");
        };

        assert!(protocol.starts_with("RFC call: "), "{protocol}");
        for needle in needles {
            assert!(protocol.contains(needle), "{needle}: {protocol}");
        }
        assert!(!error.was_sent(), "{protocol}");
    }
    assert_eq!(fixture.counter(b"fake_creates\0"), 0);

    // A call that does not ask for the refused parameters passes.
    let result = fixture
        .api
        .call_function_typed(&r(&[], &["EV_GOOD"]))
        .unwrap();

    assert_eq!(result.outputs, vec![pair("EV_GOOD", tv_text("ok"))]);
    assert_eq!(fixture.counter(b"fake_creates\0"), 1);
    assert_eq!(fixture.counter(b"fake_destroys\0"), 1);
}

#[test]
fn a_typed_table_over_the_row_limit_is_sent_and_says_the_module_ran() {
    for wide in WIDTHS {
        let mut fixture = Fixture::new(wide, &[]);
        let call = tcall("YTEST_LIMITS", &[], &["ET_HUGE"]);
        let error = fixture.api.call_function_typed(&call).unwrap_err();
        let text = error.to_string();

        assert!(error.was_sent(), "wide {wide}: {error:?}");
        assert!(!error.is_post_send_uncertain(), "wide {wide}: {error:?}");
        assert!(text.contains("the module has run"), "wide {wide}: {text}");
        assert!(text.contains("cannot be read"), "wide {wide}: {text}");
        assert!(text.contains("ET_HUGE"), "wide {wide}: {text}");
        assert!(text.contains("1000000"), "wide {wide}: {text}");
        assert!(
            !text.contains("post-send outcome uncertain"),
            "wide {wide}: {text}"
        );
        assert_eq!(fixture.counter(b"fake_invokes\0"), 1, "wide: {wide}");
        assert_eq!(fixture.counter(b"fake_string_gets\0"), 0, "wide: {wide}");
        assert_clean(&fixture, &format!("ET_HUGE wide {wide}"));
    }
}

#[test]
fn a_typed_field_that_cannot_be_read_is_sent_and_says_the_module_ran() {
    for wide in WIDTHS {
        for output in ["EV_STRING", "EV_XSTRING"] {
            let mut fixture = Fixture::new(wide, &[]);
            let call = tcall("YTEST_LIMITS", &[], &[output]);
            let error = fixture.api.call_function_typed(&call).unwrap_err();
            let text = error.to_string();

            assert!(error.was_sent(), "{output} wide {wide}: {error:?}");
            assert!(
                !error.is_post_send_uncertain(),
                "{output} wide {wide}: {error:?}"
            );
            assert!(
                text.contains("the module has run"),
                "{output} wide {wide}: {text}"
            );
            assert!(
                text.contains("cannot be read"),
                "{output} wide {wide}: {text}"
            );
            assert!(text.contains(output), "{output} wide {wide}: {text}");
            assert!(text.contains("1048576"), "{output} wide {wide}: {text}");
            assert!(
                !text.contains("post-send outcome uncertain"),
                "{output} wide {wide}: {text}"
            );
            assert_eq!(fixture.counter(b"fake_invokes\0"), 1, "wide: {wide}");
            assert_eq!(fixture.counter(b"fake_string_gets\0"), 0, "wide: {wide}");
            assert_clean(&fixture, &format!("{output} wide {wide}"));
        }
    }
}

#[test]
fn a_failed_invoke_of_a_typed_call_stays_uncertain() {
    for wide in WIDTHS {
        let mut fixture = Fixture::new(wide, &[]);
        let call = tcall("YTEST_INVOKE_FAIL", &[], &["EV_OUT"]);
        let error = fixture.api.call_function_typed(&call).unwrap_err();

        assert!(error.was_sent(), "wide {wide}: {error:?}");
        assert!(error.is_post_send_uncertain(), "wide {wide}: {error:?}");
        assert!(
            error.to_string().contains("fake communication failure"),
            "wide {wide}: {error}"
        );
        assert_eq!(fixture.counter(b"fake_invokes\0"), 1, "wide: {wide}");
        assert_clean(&fixture, &format!("wide {wide}"));
    }
}

#[test]
fn a_typed_call_sends_each_scalar_type_with_its_setter() {
    for wide in WIDTHS {
        let mut fixture = Fixture::new(wide, &[]);
        let call = tcall(
            "YTEST_INPUTS",
            &[
                ("IV_TEXT", tv_text("abcd")),
                ("IV_NUMC", tv_text("00042")),
                ("IV_DATE", tv_text("20261225")),
                ("IV_TIME", tv_text("123456")),
                ("IV_INT1", tv_text("7")),
                ("IV_INT2", tv_text("300")),
                ("IV_INT4", tv_text("-12345")),
                ("IV_INT8", tv_text("1234567890123")),
                ("IV_PACKED", tv_text("1234.56")),
                ("IV_FLOAT", tv_text("1.5E+02")),
                ("IV_DEC16", tv_text("0.123456789")),
                ("IV_DEC34", tv_text("1234567890.12345678901234")),
                ("IV_STRING", tv_text("a string longer than one char field")),
                ("IV_XSTRING", tv_bytes(&[0, 1, 254, 255])),
                ("IV_RAW", tv_bytes(&[0xde, 0xad, 0xbe, 0xef])),
                ("CV_CHANGE", tv_text("changed")),
            ],
            &["EV_OUT", "CV_CHANGE"],
        );
        let result = fixture
            .api
            .call_function_typed(&call)
            .unwrap_or_else(|error| panic!("wide {wide}: {error}"));

        assert_eq!(
            result.outputs,
            vec![
                pair("EV_OUT", tv_text("ok")),
                pair("CV_CHANGE", tv_text("changed")),
            ],
            "wide: {wide}"
        );
        // Char, Numc, Date, Time and the Changing Char use RfcSetChars; Changing is also an output.
        assert_eq!(fixture.counter(b"fake_sets\0"), 5, "wide: {wide}");
        // Int1, Int2, Int4, Int8, Packed, Float, Decf16, Decf34 and String use RfcSetString.
        assert_eq!(fixture.counter(b"fake_set_strings\0"), 9, "wide: {wide}");
        assert_eq!(fixture.counter(b"fake_set_bytes\0"), 1, "wide: {wide}");
        assert_eq!(fixture.counter(b"fake_set_xstrings\0"), 1, "wide: {wide}");
        assert_eq!(fixture.counter(b"fake_invokes\0"), 1, "wide: {wide}");
        assert_eq!(fixture.counter(b"fake_creates\0"), 1, "wide: {wide}");
        assert_eq!(fixture.counter(b"fake_destroys\0"), 1, "wide: {wide}");
    }
}

#[test]
fn a_typed_call_sends_structure_fields_and_table_rows_by_name() {
    for wide in WIDTHS {
        let mut fixture = Fixture::new(wide, &[]);
        let call = tcall(
            "YTEST_INPUTS",
            &[
                (
                    "IV_STRUCT",
                    TypedValue::Structure(vec![
                        pair("CH", tv_text("head")),
                        pair("I4", tv_text("-12")),
                        pair("STR", tv_text("string")),
                        pair("XSTR", tv_bytes(&[9, 8])),
                        pair("RAW", tv_bytes(&[1, 2, 3])),
                    ]),
                ),
                (
                    "CV_STRUCT",
                    TypedValue::Structure(vec![pair("CH", tv_text("x"))]),
                ),
                (
                    "IT_ROWS",
                    TypedValue::Table(vec![
                        vec![
                            pair("LINE", tv_text("first")),
                            pair("QTY", tv_text("2")),
                            pair("BIN", tv_bytes(&[1, 2])),
                        ],
                        vec![
                            pair("LINE", tv_text("second")),
                            pair("QTY", tv_text("300")),
                            pair("NAME", tv_text("row name")),
                            pair("BLOB", tv_bytes(&[7])),
                            pair("AMOUNT", tv_text("9.50")),
                        ],
                    ]),
                ),
                (
                    "CT_ROWS",
                    TypedValue::Table(vec![vec![pair("LINE", tv_text("kept"))]]),
                ),
            ],
            &["CV_STRUCT", "CT_ROWS"],
        );
        let result = fixture
            .api
            .call_function_typed(&call)
            .unwrap_or_else(|error| panic!("wide {wide}: {error}"));

        assert_eq!(
            result.outputs,
            vec![
                pair(
                    "CV_STRUCT",
                    TypedValue::Structure(vec![
                        pair("CH", tv_text("x")),
                        pair("NAME", tv_text("")),
                        pair("NUM", tv_text("")),
                    ])
                ),
                pair(
                    "CT_ROWS",
                    TypedValue::Table(vec![vec![
                        pair("LINE", tv_text("kept")),
                        pair("TEXT", tv_text("")),
                    ]])
                ),
            ],
            "wide: {wide}"
        );
        // Fields that were not given stay initial and only the matching setter is called.
        assert_eq!(fixture.counter(b"fake_sets\0"), 5, "wide: {wide}");
        assert_eq!(fixture.counter(b"fake_set_strings\0"), 6, "wide: {wide}");
        assert_eq!(fixture.counter(b"fake_set_bytes\0"), 2, "wide: {wide}");
        assert_eq!(fixture.counter(b"fake_set_xstrings\0"), 2, "wide: {wide}");
        assert_eq!(fixture.counter(b"fake_creates\0"), 1, "wide: {wide}");
        assert_eq!(fixture.counter(b"fake_destroys\0"), 1, "wide: {wide}");
    }
}

#[test]
fn a_typed_input_that_does_not_fit_its_parameter_is_refused_before_anything_is_created() {
    let mut fixture = Fixture::new(true, &[]);
    let long_text = "x".repeat(65);
    let long_string = "s".repeat(MAX_TYPED_STRING + 1);
    let long_bytes = vec![0u8; MAX_TYPED_STRING + 1];
    let r =
        |inputs: &[(&str, TypedValue)], outputs: &[&str]| tcall("YTEST_INPUTS", inputs, outputs);
    let cases: Vec<(TypedCall, Vec<&str>)> = vec![
        (r(&[("IV_TEXT", tv_bytes(&[1]))], &[]), vec!["IV_TEXT"]),
        (r(&[("IV_RAW", tv_text("x"))], &[]), vec!["IV_RAW"]),
        (r(&[("IV_INT4", tv_bytes(&[1]))], &[]), vec!["IV_INT4"]),
        (r(&[("IV_STRING", tv_bytes(&[1]))], &[]), vec!["IV_STRING"]),
        (r(&[("IV_XSTRING", tv_text("x"))], &[]), vec!["IV_XSTRING"]),
        (r(&[("IV_STRUCT", tv_text("x"))], &[]), vec!["IV_STRUCT"]),
        (
            r(&[("IT_ROWS", TypedValue::Structure(Vec::new()))], &[]),
            vec!["IT_ROWS"],
        ),
        (
            r(
                &[(
                    "IV_STRUCT",
                    TypedValue::Structure(vec![pair("CH", tv_bytes(&[1]))]),
                )],
                &[],
            ),
            vec!["IV_STRUCT", "CH"],
        ),
        (
            r(
                &[(
                    "IV_STRUCT",
                    TypedValue::Structure(vec![pair("NO_SUCH", tv_text("x"))]),
                )],
                &[],
            ),
            vec!["IV_STRUCT", "NO_SUCH"],
        ),
        (
            r(
                &[(
                    "IT_ROWS",
                    TypedValue::Table(vec![vec![pair("NO_SUCH", tv_text("x"))]]),
                )],
                &[],
            ),
            vec!["IT_ROWS", "NO_SUCH"],
        ),
        (
            r(
                &[(
                    "IV_STRUCT",
                    TypedValue::Structure(vec![pair("NESTED", TypedValue::Structure(Vec::new()))]),
                )],
                &[],
            ),
            vec!["IV_STRUCT", "NESTED"],
        ),
        (
            r(
                &[(
                    "IV_STRUCT",
                    TypedValue::Structure(vec![pair("ODD", tv_text("1"))]),
                )],
                &[],
            ),
            vec!["IV_STRUCT", "ODD"],
        ),
        (
            r(
                &[(
                    "IT_ROWS",
                    TypedValue::Table(vec![vec![pair(
                        "NESTED",
                        TypedValue::Structure(Vec::new()),
                    )]]),
                )],
                &[],
            ),
            vec!["IT_ROWS", "NESTED"],
        ),
        (
            r(
                &[(
                    "IT_ROWS",
                    TypedValue::Table(vec![vec![pair("ODD", tv_text("1"))]]),
                )],
                &[],
            ),
            vec!["IT_ROWS", "ODD"],
        ),
        (
            r(
                &[(
                    "IV_STRUCT",
                    TypedValue::Structure(vec![pair("I4", tv_text(&long_text))]),
                )],
                &[],
            ),
            vec!["IV_STRUCT", "I4", "65", "64"],
        ),
        (
            r(
                &[(
                    "IV_STRUCT",
                    TypedValue::Structure(vec![pair("NUM", tv_text("123456"))]),
                )],
                &[],
            ),
            vec!["IV_STRUCT", "NUM", "6", "3"],
        ),
        (
            r(
                &[(
                    "IT_ROWS",
                    TypedValue::Table(vec![vec![pair("BIN", tv_bytes(&[0; 3]))]]),
                )],
                &[],
            ),
            vec!["IT_ROWS", "BIN", "3", "2"],
        ),
        (
            r(
                &[(
                    "IT_ROWS",
                    TypedValue::Table(vec![Vec::new(); MAX_CALL_ROWS + 1]),
                )],
                &[],
            ),
            vec!["IT_ROWS", "100001", "100000"],
        ),
        (r(&[("IV_ODD", tv_text("1"))], &[]), vec!["IV_ODD"]),
        (
            r(&[("IV_TEXT", tv_text("12345678901"))], &[]),
            vec!["IV_TEXT", "11", "10"],
        ),
        (
            r(&[("IV_RAW", tv_bytes(&[0; 5]))], &[]),
            vec!["IV_RAW", "5", "4"],
        ),
        (
            r(&[("IV_INT4", tv_text(&long_text))], &[]),
            vec!["IV_INT4", "65", "64"],
        ),
        (
            r(&[("IV_STRING", tv_text(&long_string))], &[]),
            vec!["IV_STRING", "1048577", "1048576"],
        ),
        (
            r(&[("IV_XSTRING", tv_bytes(&long_bytes))], &[]),
            vec!["IV_XSTRING", "1048577", "1048576"],
        ),
    ];

    for (call, needles) in cases {
        let error = fixture.api.call_function_typed(&call).unwrap_err();
        let TransportError::Protocol(protocol) = &error else {
            panic!("{error:?}");
        };

        assert!(protocol.starts_with("RFC call: "), "{protocol}");
        for needle in needles {
            assert!(protocol.contains(needle), "{needle}: {protocol}");
        }
        assert!(!error.was_sent(), "{protocol}");
    }
    assert_eq!(fixture.counter(b"fake_creates\0"), 0);
    assert_eq!(fixture.counter(b"fake_invokes\0"), 0);
}

#[test]
fn a_field_setter_error_names_the_field_and_hides_the_library_message() {
    let cases = [
        (
            TypedValue::Structure(vec![pair("I4", tv_text("SECRETVAL"))]),
            "IV_STRUCT",
            "I4",
        ),
        (
            TypedValue::Table(vec![vec![pair("QTY", tv_text("SECRETVAL"))]]),
            "IT_ROWS",
            "QTY",
        ),
    ];

    for wide in WIDTHS {
        for (value, parameter, field) in &cases {
            let mut fixture = Fixture::new(wide, &[]);
            let call = tcall("YTEST_INPUTS", &[(*parameter, value.clone())], &[]);
            let error = fixture.api.call_function_typed(&call).unwrap_err();
            let TransportError::Protocol(protocol) = &error else {
                panic!("{error:?}");
            };

            for needle in [
                "YTEST_INPUTS",
                *parameter,
                *field,
                "RfcSetString",
                "CONVERSION_FAILURE",
                "RFC code 22",
            ] {
                assert!(protocol.contains(needle), "{needle}: {protocol}");
            }
            assert!(!protocol.contains("SECRETVAL"), "{protocol}");
            assert!(!protocol.contains("cannot be converted"), "{protocol}");
            assert!(!error.was_sent(), "{protocol}");
            assert_eq!(fixture.counter(b"fake_invokes\0"), 0, "wide: {wide}");
            assert_eq!(fixture.counter(b"fake_creates\0"), 1, "wide: {wide}");
            assert_eq!(fixture.counter(b"fake_destroys\0"), 1, "wide: {wide}");
        }
    }
}

#[test]
fn a_value_the_library_cannot_convert_stops_before_the_invoke() {
    let cases: [(bool, &str, TypedValue, &str, &str); 3] = [
        (
            true,
            "IV_INT4",
            tv_text("SECRETVAL"),
            "RfcSetString",
            "CONVERSION_FAILURE",
        ),
        (
            true,
            "IV_NUMC",
            tv_text("ABCDE"),
            "RfcSetChars",
            "CONVERSION_FAILURE",
        ),
        (
            false,
            "IV_TEXT",
            tv_text("Ärger"),
            "",
            "single-byte RFC library accepts ASCII only",
        ),
    ];

    for (wide, parameter, value, setter, key) in cases {
        let mut fixture = Fixture::new(wide, &[]);
        let secret = match &value {
            TypedValue::Text(text) => text.clone(),
            _ => unreachable!(),
        };
        let call = tcall("YTEST_INPUTS", &[(parameter, value)], &[]);
        let error = fixture.api.call_function_typed(&call).unwrap_err();
        let TransportError::Protocol(protocol) = &error else {
            panic!("{error:?}");
        };

        assert!(protocol.contains("YTEST_INPUTS"), "{protocol}");
        assert!(protocol.contains(parameter), "{protocol}");
        assert!(protocol.contains(key), "{protocol}");
        assert!(!protocol.contains(&secret), "{protocol}");
        assert!(!error.was_sent(), "{protocol}");
        if !setter.is_empty() {
            assert!(protocol.contains(setter), "{protocol}");
            assert!(protocol.contains("RFC code 22"), "{protocol}");
            assert!(!protocol.contains("cannot be converted"), "{protocol}");
        }
        assert_eq!(fixture.counter(b"fake_invokes\0"), 0, "wide: {wide}");
        assert_eq!(fixture.counter(b"fake_creates\0"), 1, "wide: {wide}");
        assert_eq!(fixture.counter(b"fake_destroys\0"), 1, "wide: {wide}");
    }
}
