//! The owner's progress through Needs You, kept beside the Brain (`presentation/needs-progress.json`)
//! as current owner state, like the presentation looks: NOT the record. What is half-chosen or
//! half-written for a decision, what is set aside for later, what is selected, and which
//! Conversation discusses the queue, a group or one decision. Nothing here answers anything: an
//! answer is still the owner's reply, posted through the record's own door.
//!
//! `GET /fluid/api/needs-you/progress` reads it; `POST` the same path merges a change into it
//! (`null` removes an entry) and answers the whole of it. One writer at a time, written whole to a
//! temporary file and renamed over the last, so a reader sees the old state or the new one.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::{Map, Value as Json, json};

/// At most this many decisions are kept; the oldest change goes first.
pub const DECISIONS_MAX: usize = 1000;
/// At most this many discussions are kept.
pub const DISCUSSIONS_MAX: usize = 500;
/// A draft answer's words.
pub const TEXT_MAX: usize = 8000;
/// What a change may carry.
pub const BODY_MAX: usize = 256 * 1024;

static WRITING: Mutex<()> = Mutex::new(());

fn file(root: &Path) -> PathBuf {
    root.join("presentation").join("needs-progress.json")
}

fn hex_id(s: &str, prefixes: &[&str]) -> bool {
    prefixes.iter().any(|p| {
        s.strip_prefix(p).is_some_and(|rest| {
            (4..=64).contains(&rest.len()) && rest.bytes().all(|b| b.is_ascii_hexdigit())
        })
    })
}

fn empty() -> Json {
    json!({"version": 1, "decisions": {}, "discussions": {}})
}

/// What is kept now. A missing file is empty; an unreadable one is said, and read as empty.
pub fn read(root: &Path) -> Json {
    let text = match fs::read_to_string(file(root)) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return empty(),
        Err(_) => {
            let mut out = empty();
            out["unreadable"] = json!("needs-progress.json could not be read; nothing is kept");
            return out;
        }
    };
    match serde_json::from_str::<Json>(&text) {
        Ok(v) if v.get("version") == Some(&json!(1)) && v["decisions"].is_object() && v["discussions"].is_object() => v,
        _ => {
            let mut out = empty();
            out["unreadable"] = json!("needs-progress.json is not a version 1 file; nothing is kept");
            out
        }
    }
}

/// Why a change is refused, in words.
#[derive(Debug, PartialEq, Eq)]
pub struct Refused(pub String);

fn refused<T>(why: impl Into<String>) -> Result<T, Refused> {
    Err(Refused(why.into()))
}

/// One decision's progress, as checked: only these keys, each of its own kind.
fn entry(id: &str, v: &Json, at: f64) -> Result<Json, Refused> {
    let Some(o) = v.as_object() else {
        return refused(format!("decisions.{id}: an object or null"));
    };
    let mut out = Map::new();
    for (k, x) in o {
        match k.as_str() {
            "option" => match x {
                Json::Null => {}
                Json::Number(n) if n.as_u64().is_some_and(|n| n < 100) => {
                    out.insert(k.clone(), x.clone());
                }
                _ => return refused(format!("decisions.{id}.option: an option's index or null")),
            },
            "text" => match x.as_str() {
                Some(t) if t.chars().count() <= TEXT_MAX => {
                    if !t.is_empty() {
                        out.insert(k.clone(), x.clone());
                    }
                }
                _ => return refused(format!("decisions.{id}.text: text of at most {TEXT_MAX} characters")),
            },
            "deferred" | "selected" => match x {
                Json::Bool(true) => {
                    out.insert(k.clone(), x.clone());
                }
                Json::Bool(false) => {}
                _ => return refused(format!("decisions.{id}.{k}: true or false")),
            },
            // When it was last changed is this server's to say: an entry read back and sent again carries the
            // `at` it was read with, which is set aside (and replaced below), never kept as sent.
            "at" => {
                if !x.is_number() {
                    return refused(format!("decisions.{id}.at: a number, or leave it out"));
                }
            }
            _ => return refused(format!("decisions.{id}.{k}: unknown")),
        }
    }
    out.insert("at".into(), json!(at));
    Ok(Json::Object(out))
}

fn discussion_key(k: &str) -> bool {
    k == "queue"
        || k.strip_prefix("group:").is_some_and(|g| !g.trim().is_empty() && g.chars().count() <= 120)
        || hex_id(k, &["opr-", "ent-"])
}

/// Merge `change` into what is kept and write it; answers the whole of it.
pub fn write(root: &Path, change: &Json, at: f64) -> Result<Json, Refused> {
    let Some(change) = change.as_object() else {
        return refused("a change is an object: {decisions?, discussions?}");
    };
    if let Some(k) = change.keys().find(|k| !matches!(k.as_str(), "decisions" | "discussions")) {
        return refused(format!("{k}: unknown"));
    }
    let _one = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    let mut now = read(root);
    if now.get("unreadable").is_some() {
        return refused("what is kept could not be read, so it is not overwritten");
    }
    if let Some(d) = change.get("decisions") {
        let Some(d) = d.as_object() else {
            return refused("decisions: an object of decision ids");
        };
        let kept = now["decisions"].as_object_mut().expect("checked");
        for (id, v) in d {
            if !hex_id(id, &["opr-", "ent-"]) {
                return refused(format!("decisions.{id}: not a decision id"));
            }
            if v.is_null() {
                kept.remove(id);
            } else {
                let e = entry(id, v, at)?;
                // Only `at`: nothing is in progress, so nothing is kept.
                if e.as_object().is_some_and(|o| o.len() == 1) {
                    kept.remove(id);
                } else {
                    kept.insert(id.clone(), e);
                }
            }
        }
        trim(kept, DECISIONS_MAX);
    }
    if let Some(d) = change.get("discussions") {
        let Some(d) = d.as_object() else {
            return refused("discussions: an object of queue, group:<name> or decision ids");
        };
        let kept = now["discussions"].as_object_mut().expect("checked");
        for (k, v) in d {
            if !discussion_key(k) {
                return refused(format!("discussions.{k}: queue, group:<name> or a decision id"));
            }
            match v {
                Json::Null => {
                    kept.remove(k);
                }
                Json::String(c) if hex_id(c, &["ent-"]) => {
                    kept.insert(k.clone(), json!({"conversation": c, "at": at}));
                }
                _ => return refused(format!("discussions.{k}: a Conversation id (ent-...) or null")),
            }
        }
        trim(kept, DISCUSSIONS_MAX);
    }
    let path = file(root);
    let dir = path.parent().expect("presentation/");
    fs::create_dir_all(dir).map_err(|e| Refused(format!("could not keep it: {e}")))?;
    let tmp = dir.join(format!("needs-progress.{}.tmp", std::process::id()));
    let bytes = serde_json::to_vec_pretty(&now).expect("JSON");
    fs::write(&tmp, &bytes)
        .and_then(|()| fs::rename(&tmp, &path))
        .map_err(|e| {
            let _ = fs::remove_file(&tmp);
            Refused(format!("could not keep it: {e}"))
        })?;
    Ok(now)
}

/// Keep at most `max`, dropping those changed longest ago.
fn trim(kept: &mut Map<String, Json>, max: usize) {
    if kept.len() <= max {
        return;
    }
    let mut by_age: BTreeMap<(u64, String), ()> = BTreeMap::new();
    for (k, v) in kept.iter() {
        let at = v.get("at").and_then(Json::as_f64).unwrap_or(0.0);
        by_age.insert(((at * 1000.0) as u64, k.clone()), ());
    }
    let extra = kept.len() - max;
    for ((_, k), ()) in by_age.into_iter().take(extra) {
        kept.remove(&k);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> PathBuf {
        let r = std::env::temp_dir().join(format!(
            "needs-progress-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        fs::create_dir_all(&r).unwrap();
        r
    }

    #[test]
    fn an_entry_read_back_is_written_again_with_its_at_replaced() {
        // TEST 12-04: the page reads entries with their `at`, changes one (a draft, then Defer) and sends it
        // back whole. That was refused ("decisions.<id>.at: unknown"), so the second change was not kept.
        let r = root();
        let first = write(&r, &json!({"decisions": {"opr-0123abcd": {"text": "a draft"}}}), 10.0).unwrap();
        let mut again = first["decisions"]["opr-0123abcd"].clone();
        again["deferred"] = json!(true);
        let got = write(&r, &json!({"decisions": {"opr-0123abcd": again}}), 12.0).unwrap();
        assert_eq!(got["decisions"]["opr-0123abcd"], json!({"text": "a draft", "deferred": true, "at": 12.0}));
        // `at` is the server's: a claimed one is not kept, and must still be a number when sent.
        let got = write(&r, &json!({"decisions": {"opr-0123abcd": {"text": "a draft", "at": 99999.0}}}), 13.0).unwrap();
        assert_eq!(got["decisions"]["opr-0123abcd"]["at"], json!(13.0));
        assert!(write(&r, &json!({"decisions": {"opr-0123abcd": {"at": "soon"}}}), 14.0).is_err());
        fs::remove_dir_all(&r).unwrap();
    }

    #[test]
    fn kept_merged_and_removed() {
        let r = root();
        assert_eq!(read(&r), empty());
        let got = write(
            &r,
            &json!({"decisions": {"opr-0123abcd": {"option": 1, "text": "and keep the old one", "selected": true},
                                  "opr-4567abcd": {"deferred": true}},
                    "discussions": {"queue": "ent-89abcdef", "group:Standing rules": "ent-89abcdef"}}),
            10.0,
        )
        .unwrap();
        assert_eq!(got["decisions"]["opr-0123abcd"], json!({"option": 1, "text": "and keep the old one", "selected": true, "at": 10.0}));
        assert_eq!(got["discussions"]["queue"]["conversation"], json!("ent-89abcdef"));
        assert_eq!(read(&r), got, "read back from the Brain's presentation folder");
        // A deferral taken back with nothing else in progress leaves nothing kept.
        let got = write(&r, &json!({"decisions": {"opr-4567abcd": {"deferred": false}, "opr-0123abcd": null}}), 11.0).unwrap();
        assert_eq!(got["decisions"], json!({}));
        assert_eq!(got["discussions"].as_object().unwrap().len(), 2);
        fs::remove_dir_all(&r).unwrap();
    }

    #[test]
    fn refused_without_writing() {
        let r = root();
        for bad in [
            json!([]),
            json!({"other": 1}),
            json!({"decisions": {"not-an-id": {}}}),
            json!({"decisions": {"opr-0123abcd": {"option": -1}}}),
            json!({"decisions": {"opr-0123abcd": {"text": "x".repeat(TEXT_MAX + 1)}}}),
            json!({"decisions": {"opr-0123abcd": {"chosen": 1}}}),
            json!({"decisions": {"opr-0123abcd": {"deferred": "yes"}}}),
            json!({"discussions": {"everything": "ent-0123abcd"}}),
            json!({"discussions": {"queue": "opr-0123abcd"}}),
        ] {
            assert!(write(&r, &bad, 1.0).is_err(), "{bad}");
        }
        assert!(!file(&r).exists());
        fs::write(file(&r).parent().map(|d| { fs::create_dir_all(d).unwrap(); file(&r) }).unwrap(), b"not json").unwrap();
        assert!(read(&r)["unreadable"].is_string());
        assert!(write(&r, &json!({"decisions": {}}), 1.0).is_err(), "an unreadable file is not overwritten");
        fs::remove_dir_all(&r).unwrap();
    }

    #[test]
    fn oldest_changes_go_first() {
        let mut kept = Map::new();
        for i in 0..5 {
            kept.insert(format!("opr-000{i}abcd"), json!({"at": i as f64}));
        }
        trim(&mut kept, 3);
        assert!(!kept.contains_key("opr-0000abcd") && !kept.contains_key("opr-0001abcd"));
        assert_eq!(kept.len(), 3);
    }
}
