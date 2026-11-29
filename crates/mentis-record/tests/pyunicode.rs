//! `mentis_record::pyunicode`'s tables are the oracle Python's: rebuilt here from its `unicodedata`
//! and compared range for range, so a table edited by hand, or a Python of another Unicode version,
//! fails.
//!
//! The tables target Unicode 15.0.0, the version of the Python that writes the Brain (CPython 3.12,
//! the deployed runtime). `MENTIS_PARITY_PYTHON` must be a 3.12 oracle: on Windows the test venv, on
//! the devbox `~/src/oracle-venv-312`. `tools/rust/gen_pyunicode.py`, run with that Python,
//! regenerates them.

use std::process::Command;

use mentis_record::pyunicode;

/// The oracle Python's ranges of each table, and its Unicode version.
const REBUILD: &str = r#"
import json, re, unicodedata
def ranges(pred):
    out, start = [], None
    for i in range(0x110000):
        v = pred(chr(i))
        if v and start is None:
            start = i
        if not v and start is not None:
            out.append([start, i - 1]); start = None
    if start is not None:
        out.append([start, 0x10FFFF])
    return out
print(json.dumps({"version": unicodedata.unidata_version,
                  "NOT_PRINTABLE": ranges(lambda c: not c.isprintable()),
                  "ALNUM": ranges(lambda c: c.isalnum()),
                  "DECIMAL": ranges(lambda c: c.isdecimal()),
                  "space": [i for i in range(0x110000) if chr(i).isspace()],
                  "casefold": [[i, chr(i).casefold()] for i in range(0x110000)
                               if not 0xD800 <= i <= 0xDFFF and chr(i).casefold() != chr(i)],
                  "folded": [[l, i] for l in "abcdefghijklmnopqrstuvwxyz"
                             for i in range(128, 0x110000) if not 0xD800 <= i <= 0xDFFF
                             and re.fullmatch(l, chr(i), re.I)],
                  "nfkc": [i for i in range(0x80, 0x110000) if not 0xD800 <= i <= 0xDFFF
                           and any(d in unicodedata.normalize("NFKC", chr(i)) for d in "/?#@:")]}))
"#;

/// The Unicode version these tests and `tools/rust/gen_pyunicode.py` target.
const TARGET: &str = "15.0.0";

/// The oracle's `unicodedata.unidata_version`.
fn oracle_unicode_version() -> String {
    let exe = std::env::var_os("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON names the oracle");
    let done = Command::new(exe)
        .arg("-c")
        .arg("import unicodedata; print(unicodedata.unidata_version)")
        .output()
        .unwrap();
    assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
    String::from_utf8(done.stdout).unwrap().trim().to_owned()
}

/// The guard: an oracle of another Unicode version would make every parity test compare Rust with
/// the wrong Python, so it fails here, by name, before any table is compared.
#[test]
fn the_oracle_python_is_of_the_tables_unicode_version() {
    assert_eq!(pyunicode::UNICODE_VERSION, TARGET, "the tables are not of the targeted version");
    let oracle = oracle_unicode_version();
    assert_eq!(
        oracle,
        pyunicode::UNICODE_VERSION,
        "MENTIS_PARITY_PYTHON is Unicode {oracle}, the tables are {}: point it at a Python 3.12 \
         oracle (the deployed runtime's version), or regenerate with tools/rust/gen_pyunicode.py",
        pyunicode::UNICODE_VERSION
    );
}

#[test]
fn the_tables_are_the_oracle_pythons() {
    let exe = std::env::var_os("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON names the oracle");
    let done = Command::new(exe).arg("-c").arg(REBUILD).output().unwrap();
    assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
    let said: serde_json::Value = serde_json::from_slice(&done.stdout).unwrap();
    assert_eq!(said["version"], pyunicode::UNICODE_VERSION, "the Unicode version the tables are of");
    for (name, table) in pyunicode::tables() {
        let want: Vec<(u32, u32)> = said[name]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| (r[0].as_u64().unwrap() as u32, r[1].as_u64().unwrap() as u32))
            .collect();
        assert_eq!(table, want.as_slice(), "{name}");
    }
    let space: Vec<u32> = (0..0x110000u32)
        .filter_map(char::from_u32)
        .filter(|&c| pyunicode::isspace(c))
        .map(|c| c as u32)
        .collect();
    let want: Vec<u32> = said["space"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap() as u32).collect();
    assert_eq!(space, want, "str.isspace");
    let (casefold, folded) = pyunicode::folds();
    let want: Vec<(u32, String)> = said["casefold"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| (r[0].as_u64().unwrap() as u32, r[1].as_str().unwrap().to_owned()))
        .collect();
    let have: Vec<(u32, String)> = casefold.iter().map(|&(k, v)| (k, v.to_owned())).collect();
    assert_eq!(have, want, "str.casefold");
    let want: Vec<(char, u32)> = said["folded"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| (r[0].as_str().unwrap().chars().next().unwrap(), r[1].as_u64().unwrap() as u32))
        .collect();
    assert_eq!(folded, want.as_slice(), "re.I's letters outside ASCII");
    let want: Vec<u32> = said["nfkc"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap() as u32).collect();
    assert_eq!(pyunicode::nfkc_url_delimiters(), want.as_slice(), "NFKC's URL delimiters");
}
