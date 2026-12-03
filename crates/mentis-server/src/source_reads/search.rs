//! `search_sources`: `mentis.sources.search.search` -- a literal phrase over the latest present
//! observation of every acquired file in scope, one bounded slice at a time, with excerpts that
//! cite exact bytes, honest coverage, and a continuation only while the record stands still.
//!
//! Nothing is indexed or written to the record. Python keeps folded files in memory between
//! queries; this keeps only what the answer being built will quote. A continuation is signed with
//! this process's own key: one this process did not sign is forwarded, since Python may have.
//! A missing `pdf-text` key is made in the request through the optional capability host, within
//! the time Python would wait for one.

use std::collections::BTreeSet;
use std::collections::btree_map::Entry;
use std::rc::Rc;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::folded::{Folded, embeds_in, fold};
use super::links::{self, InScope, Sweep};
use super::read::{self, Held, Kept, Representation};
use super::*;
use crate::source_extraction::{self, Extracted};

/// Every purge link, by its definition.
const PURGES: &str = "SELECT link_to FROM entry WHERE def_name = ?1 AND link_relation IS NOT NULL \
    AND link_relation = ?1 ORDER BY seq";

/// The statements this module adds to [`super::STATEMENTS`].
pub(super) const STATEMENTS: [&str; 1] = [PURGES];

const PER_FILE: usize = 3;
const LIMIT: i128 = 20;
const LIMIT_MAX: usize = 100;
/// The bytes of text one query may scan before it stops and says so.
pub(super) const BUDGET: u64 = 256 * 1024 * 1024;
const PHRASE_CHARS: usize = 500;
/// `engine.WAIT`: how long one search spends making extractions it found missing.
const WAIT: Duration = Duration::from_secs(30);
const TOKEN: &str = "srch1.";
const OP: &str = "search_sources";

// -- this process's key ---------------------------------------------------------------------------

static KEY: OnceLock<[u8; 32]> = OnceLock::new();

/// Fixes the key continuations are signed with, before the first is signed: for the parity test,
/// which has to sign as Python does. `false` where a key already stands.
pub(super) fn set_key(key: [u8; 32]) -> bool {
    KEY.set(key).is_ok()
}

fn key() -> Result<&'static [u8; 32], Forward> {
    if let Some(key) = KEY.get() {
        return Ok(key);
    }
    let mut made = [0u8; 32];
    crate::session_grant::os::random(&mut made).map_err(|_| Forward::Case)?;
    Ok(KEY.get_or_init(|| made))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The first sixteen hex digits of a sha256.
fn short(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes)[..8])
}

fn hmac(key: &[u8; 32], body: &[u8]) -> Vec<u8> {
    let pad = |byte: u8| {
        let mut block = [byte; 64];
        for (at, k) in key.iter().enumerate() {
            block[at] ^= k;
        }
        block
    };
    let inner = Sha256::new()
        .chain_update(pad(0x36))
        .chain_update(body)
        .finalize();
    Sha256::new()
        .chain_update(pad(0x5c))
        .chain_update(inner)
        .finalize()
        .to_vec()
}

// -- json.dumps -----------------------------------------------------------------------------------

/// `json.dumps(value, ensure_ascii=ascii)`: compact with sorted keys, or in the default layout.
/// Only for the values made here: text, whole numbers, null, lists and objects (whose keys this
/// map keeps sorted).
fn dumps(value: &Value, ascii: bool, compact: bool, out: &mut String) {
    let (item, pair) = if compact { (",", ":") } else { (", ", ": ") };
    let text = |text: &str, out: &mut String| {
        out.push('"');
        for c in text.chars() {
            match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                '\u{8}' => out.push_str("\\b"),
                '\u{c}' => out.push_str("\\f"),
                c if c < ' ' || (ascii && c > '~') => {
                    let mut units = [0u16; 2];
                    for unit in c.encode_utf16(&mut units) {
                        out.push_str(&format!("\\u{unit:04x}"));
                    }
                }
                c => out.push(c),
            }
        }
        out.push('"');
    };
    match value {
        Value::String(s) => text(s, out),
        Value::Array(items) => {
            out.push('[');
            for (at, one) in items.iter().enumerate() {
                if at > 0 {
                    out.push_str(item);
                }
                dumps(one, ascii, compact, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push('{');
            for (at, k) in keys.into_iter().enumerate() {
                if at > 0 {
                    out.push_str(item);
                }
                text(k, out);
                out.push_str(pair);
                dumps(&map[k], ascii, compact, out);
            }
            out.push('}');
        }
        other => out.push_str(&other.to_string()),
    }
}

fn dumped(value: &Value, ascii: bool, compact: bool) -> String {
    let mut out = String::new();
    dumps(value, ascii, compact, &mut out);
    out
}

// -- the walk -------------------------------------------------------------------------------------

struct Collection {
    declaration: Declaration,
    id: String,
    lat: BTreeMap<String, Observed>,
}

/// One present object in scope, in search order, with what it counts against a slice's budget.
struct Walked {
    collection: usize,
    key: String,
    cost: u64,
    payload_type: String,
    text: bool,
}

struct Plan {
    collections: Vec<Collection>,
    walk: Vec<Walked>,
    purged: BTreeSet<String>,
    /// The collection asked for, by id.
    scope: Option<String>,
}

impl Plan {
    fn entry(&self, row: &Walked) -> Result<&Observed, Forward> {
        self.collections[row.collection]
            .lat
            .get(&row.key)
            .ok_or(Forward::Case)
    }
}

/// `value or "unknown"` of a payload type.
fn payload_type(observed: &Object) -> Result<String, Forward> {
    let unknown = || "unknown".to_owned();
    Ok(match observed.get("payload_type") {
        None => unknown(),
        Some(value) => match value.truthy() {
            Some(false) => unknown(),
            Some(true) => value.string().ok().flatten().ok_or(Forward::Case)?,
            None => return Err(Forward::Case),
        },
    })
}

/// `bool((o.get("encoding") or {}).get("text"))`.
fn is_text(observed: &Object) -> Result<bool, Forward> {
    let Some(encoding) = observed.get("encoding") else {
        return Ok(false);
    };
    match encoding.truthy() {
        Some(false) => Ok(false),
        Some(true) if encoding.text().starts_with('{') => {
            let encoding = Object::parse(encoding.text()).ok_or(Forward::Case)?;
            match encoding.get("text") {
                None => Ok(false),
                Some(text) => text.truthy().ok_or(Forward::Case),
            }
        }
        _ => Err(Forward::Case),
    }
}

/// `o.get("size") or 0`.
fn size_of(observed: &Object) -> Result<u64, Forward> {
    match observed.get("size") {
        None => Ok(0),
        Some(size) => match size.truthy() {
            Some(false) => Ok(0),
            _ => size.text().parse().map_err(|_| Forward::Case),
        },
    }
}

/// Where an Admission's bytes are held, if the record holds them.
fn held_digest(entry: &Observed) -> Result<Option<String>, Forward> {
    let held = entry
        .body
        .says("content", "held")
        .map_err(|_| Forward::Case)?;
    Ok(read::digest_of(entry.body.get("locator"))?.filter(|_| held))
}

/// `_plan`: collections by name casefolded then id, then key. Reads only the record.
fn plan(scope: &mut dyn ReadScope, given: Option<&str>) -> Result<Result<Plan, String>, Forward> {
    let declared = match given {
        Some(given) => match the_collection(scope, given)? {
            Ok(declaration) => vec![declaration],
            Err(why) => return Ok(Err(why)),
        },
        None => {
            let mut keyed = Vec::new();
            for declaration in declarations(scope)? {
                let name = declaration.text("name")?;
                if name.chars().any(super::folded::foreign) {
                    return Err(Forward::Case);
                }
                let id = declaration.text("collection")?;
                keyed.push(((pyunicode::casefold(&name), id), declaration));
            }
            keyed.sort_by(|a, b| a.0.cmp(&b.0));
            keyed
                .into_iter()
                .map(|(_, declaration)| declaration)
                .collect()
        }
    };
    let mut purged = BTreeSet::new();
    scope.query(PURGES, &[Param::Text("purged")], &mut |row| {
        if let Some(to) = text_column(row, 0)? {
            purged.insert(to);
        }
        Ok(Flow::Continue)
    })?;
    let mut collections = Vec::new();
    let mut walk = Vec::new();
    for (index, declaration) in declared.into_iter().enumerate() {
        let id = declaration.text("collection")?;
        let lat = latest(scope, &source_of(&declaration)?)?;
        for (key, entry) in &lat {
            if !entry.is_present() {
                continue;
            }
            let payload_type = payload_type(&entry.obs)?;
            let text = is_text(&entry.obs)?;
            let read = text || payload_type == read::PDF_TYPE;
            let cost = if read && held_digest(entry)?.is_some() && !purged.contains(&entry.id) {
                size_of(&entry.obs)?
            } else {
                0
            };
            walk.push(Walked {
                collection: index,
                key: key.clone(),
                cost,
                payload_type,
                text,
            });
        }
        collections.push(Collection {
            declaration,
            id,
            lat,
        });
    }
    let scope_given = given
        .is_some()
        .then(|| collections.first().map(|one| one.id.clone()))
        .flatten();
    Ok(Ok(Plan {
        collections,
        walk,
        purged,
        scope: scope_given,
    }))
}

/// `_states`: where the record stood for each collection in the plan's scope.
fn states(
    scope: &mut dyn ReadScope,
    plan: &Plan,
    brain: &Path,
    corpus: &str,
) -> Result<Map<String, Value>, Forward> {
    let mut out = Map::new();
    for collection in &plan.collections {
        let declaration = &collection.declaration;
        // `effective_scope`: what it raises on is raised here, and the act in force is named.
        scope_shown(scope, declaration)?;
        let mut act = declaration.id.clone();
        scope.query(
            REVISIONS,
            &[Param::Text(collection.id.as_str())],
            &mut |row| {
                if let Some(id) = text_column(row, 0)? {
                    act = id;
                }
                Ok(Flow::Continue)
            },
        )?;
        let binding = crate::source_bindings::binding(brain, corpus, &collection.id)
            .map_err(|_| Forward::Case)?;
        let token = match &binding {
            None => Value::Null,
            Some(Value::Object(bound)) => bound.get("binding").cloned().unwrap_or(Value::Null),
            Some(_) => return Err(Forward::Case),
        };
        if !matches!(token, Value::Null | Value::String(_)) {
            return Err(Forward::Case);
        }
        let declared = serde_json::json!([
            declaration.text("name")?,
            declaration.text("connector")?,
            declaration.id
        ]);
        let latest: Vec<Value> = collection
            .lat
            .iter()
            .map(|(key, entry)| serde_json::json!([key, entry.id]))
            .collect();
        let admissions = hex(&Sha256::digest(
            dumped(&Value::Array(latest), false, true).as_bytes(),
        ));
        let mut ids: Vec<&str> = collection
            .lat
            .values()
            .filter(|entry| plan.purged.contains(&entry.id))
            .map(|entry| entry.id.as_str())
            .collect();
        ids.sort_unstable();
        let ids = serde_json::json!(ids);
        let purged = short(dumped(&ids, true, false).as_bytes());
        let all = serde_json::json!([collection.id, declared, act, token, admissions, ids]);
        out.insert(
            collection.id.clone(),
            serde_json::json!({
                "h": short(dumped(&all, true, false).as_bytes()),
                "scope": act,
                "bnd": token,
                "adm": admissions,
                "purged": purged,
                "decl": declared,
            }),
        );
    }
    Ok(out)
}

/// `_config_state`: which extractors are configured for which payload types.
fn config_state() -> String {
    short(
        dumped(
            &serde_json::json!([[read::PDF_TYPE, ["pdf-text"]]]),
            true,
            false,
        )
        .as_bytes(),
    )
}

/// `_prefix_hash`: the objects examined before a slice.
fn prefix_hash(plan: &Plan, upto: usize) -> Result<String, Forward> {
    let mut rows = Vec::with_capacity(upto);
    for row in &plan.walk[..upto] {
        rows.push(serde_json::json!([
            plan.collections[row.collection].id,
            row.key,
            plan.entry(row)?.id
        ]));
    }
    Ok(short(dumped(&Value::Array(rows), true, true).as_bytes()))
}

// -- continuations --------------------------------------------------------------------------------

/// What a continuation holds.
#[derive(serde::Deserialize)]
struct Prior {
    q: String,
    c: Option<String>,
    at: (String, String),
    pfx: String,
    fp: Map<String, Value>,
    x: String,
    n: u64,
    m: u64,
    u: u64,
}

fn signature(body: &Value) -> Result<String, Forward> {
    let raw = dumped(body, true, true);
    Ok(hex(&hmac(key()?, raw.as_bytes())[..8]))
}

fn token(mut body: Map<String, Value>) -> Result<String, Forward> {
    let sig = signature(&Value::Object(body.clone()))?;
    body.insert("sig".into(), Value::String(sig));
    let raw = dumped(&Value::Object(body), true, true);
    let wire = crate::capability_host::base64(raw.as_bytes())
        .replace('+', "-")
        .replace('/', "_");
    Ok(format!("{TOKEN}{}", wire.trim_end_matches('=')))
}

/// `_untoken`. A continuation Python's own checks refuse is refused here in its words, whoever
/// might have issued it: its prefix, its base64, its ASCII, its JSON and its shape. One that passes
/// them with a `sig` that is text but not this process's signature may be Python's, and forwards.
fn untoken(given: &str) -> Result<Result<Prior, String>, Forward> {
    let bad = || {
        Ok(Err(
            "that continuation is not one this search gave: pass the `continuation` of the \
             last answer exactly, or search again from the start"
                .to_owned(),
        ))
    };
    let Some(wire) = given.strip_prefix(TOKEN) else {
        return bad();
    };
    // `base64.urlsafe_b64decode(raw + "=" * (-len(raw) % 4))`: `-_` read as `+/`, and outside the
    // alphabet and `=` this door doesn't imitate `binascii`'s leniency.
    let mut sixes = Vec::with_capacity(wire.len());
    for b in wire.bytes() {
        sixes.push(match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            _ => return Err(Forward::Case),
        });
    }
    // One character past a whole number of quanta is `binascii.Error`, a `ValueError`.
    if sixes.len() % 4 == 1 {
        return bad();
    }
    let mut bytes = Vec::with_capacity(sixes.len() * 3 / 4);
    let (mut held, mut bits) = (0u32, 0u32);
    for six in sixes {
        held = (held << 6) | u32::from(six);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            bytes.push((held >> bits) as u8);
            held &= (1 << bits) - 1;
        }
    }
    // `.decode("ascii")`.
    if !bytes.is_ascii() {
        return bad();
    }
    let body = match serde_json::from_slice::<Value>(&bytes) {
        Ok(body) => body,
        Err(_) => {
            // `json.loads` also reads `NaN`, `Infinity` and lone surrogates, which serde doesn't:
            // where one may be there, the answer is Python's.
            let text = String::from_utf8_lossy(&bytes);
            if text.contains("NaN") || text.contains("Infinity") || text.contains("\\u") {
                return Err(Forward::Case);
            }
            return bad();
        }
    };
    let Value::Object(mut body) = body else {
        return bad();
    };
    // `isinstance(x, int)`: a JSON integer or a bool, never a float.
    let whole = |value: Option<&Value>| match value {
        Some(Value::Bool(_)) => Some(true),
        Some(Value::Number(n)) if n.is_i64() || n.is_u64() => Some(n.as_i64().is_none_or(|n| n >= 0)),
        Some(Value::Number(_)) => Some(false),
        _ => Some(false),
    };
    // `body.get("v") == 1`: 1, 1.0 and True all are.
    let v_is_one = match body.get("v") {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64() == Some(1.0),
        _ => false,
    };
    let at_ok = matches!(body.get("at"), Some(Value::Array(at))
        if at.len() == 2 && at.iter().all(Value::is_string));
    let fp_ok = matches!(body.get("fp"), Some(Value::Object(_)));
    let counts_ok = ["n", "m", "u"]
        .iter()
        .all(|k| whole(body.get(*k)) == Some(true));
    if !(v_is_one && at_ok && fp_ok && counts_ok) {
        return bad();
    }
    let Some(Value::String(sig)) = body.remove("sig") else {
        return Ok(Err(UNVERIFIED.to_owned()));
    };
    let body = Value::Object(body);
    if signature(&body)? != sig {
        return Err(Forward::Case);
    }
    serde_json::from_value(body)
        .map(Ok)
        .map_err(|_| Forward::Case)
}

/// `_untoken`'s refusal of a continuation whose signature isn't this server's.
const UNVERIFIED: &str = "that continuation is not one this server can verify: it was issued by \
    another server process or before a restart, or was altered; search again from the start";

/// `_check`: this search, over this state of the record, else what moved.
fn check(
    prior: &Prior,
    q: &str,
    plan: &Plan,
    now: &Map<String, Value>,
) -> Result<Option<String>, Forward> {
    if prior.q != short(q.as_bytes()) {
        return Ok(Some(
            "this continuation belongs to a search for another phrase; search for this one from \
             the start"
                .to_owned(),
        ));
    }
    if prior.c != plan.scope {
        let said = |scope: &Option<String>| -> Result<String, Forward> {
            Ok(match scope {
                Some(id) if !id.is_empty() => format!("collection {}", repr(id)),
                _ => "every collection".to_owned(),
            })
        };
        return Ok(Some(format!(
            "this continuation belongs to a search of {}, not of {}; search again from the start",
            said(&prior.c)?,
            said(&plan.scope)?
        )));
    }
    let mut names = BTreeMap::new();
    for collection in &plan.collections {
        names.insert(collection.id.as_str(), collection.declaration.text("name")?);
    }
    let said = |id: &str| -> Result<String, Forward> {
        Ok(match names.get(id) {
            Some(name) => format!("{} ({id})", repr(name)),
            None => repr(id),
        })
    };
    let then = &prior.fp;
    let mut moved = Vec::new();
    let mut ids: Vec<&String> = now.keys().filter(|id| then.contains_key(*id)).collect();
    ids.sort();
    for id in ids {
        let (was, is) = (&then[id], &now[id]);
        if was.get("h") == is.get("h") {
            continue;
        }
        let one = said(id)?;
        let before = moved.len();
        for (field, words) in [
            ("scope", "a scope revision in "),
            ("bnd", "a binding change in "),
            ("adm", "new observations in "),
            ("purged", "a purge in "),
            ("decl", "a changed declaration in "),
        ] {
            if was.get(field) != is.get(field) {
                moved.push(format!("{words}{one}"));
            }
        }
        if moved.len() == before {
            moved.push(format!("a record change in {one}"));
        }
    }
    for (words, from, other) in [
        ("declared since: ", now, then),
        ("no longer declared: ", then, now),
    ] {
        let mut ids: Vec<&String> = from.keys().filter(|id| !other.contains_key(*id)).collect();
        ids.sort();
        if !ids.is_empty() {
            let all = ids
                .into_iter()
                .map(|id| said(id))
                .collect::<Result<Vec<_>, _>>()?;
            moved.push(format!("{words}{}", all.join(", ")));
        }
    }
    if prior.x != config_state() {
        moved.push("the extractors configured for search changed".to_owned());
    }
    Ok((!moved.is_empty()).then(|| {
        format!(
            "the record changed since this search began, so its next slice would be of a \
             different state than the slices before it: {}. Nothing was searched; search again \
             from the start to search the record as it is now",
            moved.join("; ")
        )
    }))
}

/// `_start`: the first object of the slice a continuation names.
fn start_of(plan: &Plan, prior: &Prior) -> Result<Result<usize, String>, Forward> {
    let (id, key) = &prior.at;
    let Some(order) = plan.collections.iter().position(|one| &one.id == id) else {
        return Ok(Err(format!(
            "this continuation starts in {}, which is not in this search's scope; search again \
             from the start",
            repr(id)
        )));
    };
    let found = plan
        .walk
        .binary_search_by(|row| (row.collection, row.key.as_str()).cmp(&(order, key.as_str())));
    let Ok(at) = found else {
        return Ok(Err(format!(
            "this continuation starts at [{}, {}], which is not an object in this search's \
             scope; search again from the start",
            repr(id),
            repr(key)
        )));
    };
    if prior.n > 1 && at == 0 {
        return Ok(Err(format!(
            "this continuation claims to be slice {} but starts at the first object in scope; \
             search again from the start",
            prior.n
        )));
    }
    if prior.pfx != prefix_hash(plan, at)? {
        return Ok(Err(
            "this continuation does not match the objects examined in this scope; search again \
             from the start"
                .to_owned(),
        ));
    }
    Ok(Ok(at))
}

// -- extractions ----------------------------------------------------------------------------------

/// The identity `pdf-text` has with its pinned library on Unicode 15 (`extract.pdf`), until a host
/// answers with the one it has.
fn pinned_identity() -> String {
    let canonical = concat!(
        "{\"deps\":{\"pypdf\":\"6.14.2\",\"unicodedata\":\"15.0.0\"},\"options\":{",
        "\"encrypted\":\"refuse\",\"extraction_mode\":\"plain\",",
        "\"library_call\":\"PageObject.extract_text\",\"orientations\":[0,90,180,270],",
        "\"page_text_ends_with_newline\":true,",
        "\"pages\":\"every physical page, in document order\",\"space_width\":200.0}}"
    );
    format!(
        "pdf-text@1+{}",
        &hex(&Sha256::digest(canonical.as_bytes()))[..12]
    )
}

static CURRENT: Mutex<Option<String>> = Mutex::new(None);

pub(super) fn current_pdf() -> String {
    CURRENT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get_or_insert_with(pinned_identity)
        .clone()
}

/// What one search found of one source's current extraction.
enum Reading {
    Made(Representation),
    /// Not searched: the reason it is counted under, the identity, and why.
    Not(String, String, String),
}

/// `engine.state` of the current identity, making a missing key now while there is time.
fn reading(root: &Path, digest: &str, data: &[u8], deadline: Instant) -> Result<Reading, Forward> {
    let mut id = current_pdf();
    let mut kept = read::stored(root, digest, &id)?;
    if matches!(kept, Kept::Absent) {
        if Instant::now() >= deadline {
            return Ok(Reading::Not(
                "extraction_pending".into(),
                id,
                "not made yet".into(),
            ));
        }
        match source_extraction::extract_pdf(root, digest, data) {
            Ok(Extracted::Unavailable(why)) => {
                return Ok(Reading::Not("unavailable".into(), id, why));
            }
            Ok(Extracted::Stored { extractor_id, .. }) => {
                id = extractor_id;
                *CURRENT
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(id.clone());
                kept = read::stored(root, digest, &id)?;
            }
            Err(why) => return Ok(Reading::Not("transient".into(), id, why)),
        }
    }
    let Kept::Held(got) = kept else {
        return Err(Forward::Case);
    };
    let kind = got.status.split(':').next().map(python::strip);
    Ok(match kind {
        Some("ok") => Reading::Made(got),
        Some(kind) => Reading::Not(kind.to_owned(), id, got.status.clone()),
        None => return Err(Forward::Case),
    })
}

/// What a background extraction this process started has come to, by key, in memory only (as
/// `engine._PENDING` and `engine._TRANSIENT` are).
enum Making {
    Pending,
    Unavailable(String),
    Failed(String, Instant),
}

/// `engine.RETRY_SECONDS`.
const RETRY: Duration = Duration::from_secs(60);

static MAKING: Mutex<BTreeMap<(PathBuf, String, String), Making>> = Mutex::new(BTreeMap::new());

/// `engine.state` with no wait, then `engine.schedule` of a missing key (`first_in_each`): a stored
/// key is read; a missing one is started in the background and said `extraction_pending`; one
/// being made says so; one whose last attempt failed for a reason of the environment is
/// `transient` until `RETRY` has passed; one the host can't make is `unavailable`.
fn reading_now(root: &Path, digest: &str, data: &[u8]) -> Result<Reading, Forward> {
    let id = current_pdf();
    let kept = read::stored(root, digest, &id)?;
    if let Kept::Held(got) = kept {
        let kind = got.status.split(':').next().map(python::strip);
        return Ok(match kind {
            Some("ok") => Reading::Made(got),
            Some(kind) => Reading::Not(kind.to_owned(), id, got.status.clone()),
            None => return Err(Forward::Case),
        });
    }
    if !matches!(kept, Kept::Absent) {
        return Err(Forward::Case);
    }
    let key = (root.to_path_buf(), digest.to_owned(), id.clone());
    let mut making = MAKING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    match making.get(&key) {
        Some(Making::Pending) => {
            return Ok(Reading::Not("extraction_pending".into(), id, "being made".into()));
        }
        Some(Making::Unavailable(why)) => {
            return Ok(Reading::Not("unavailable".into(), id, why.clone()));
        }
        Some(Making::Failed(why, at)) if at.elapsed() < RETRY => {
            return Ok(Reading::Not(
                "transient".into(),
                id,
                format!("{why}; not stored, tried again within {}s", RETRY.as_secs()),
            ));
        }
        _ => {}
    }
    start_making(&mut making, key, root, digest, data);
    Ok(Reading::Not("extraction_pending".into(), id, "not made yet".into()))
}

/// `engine.schedule` of one key: marked pending, then made in one background thread, which records
/// in this process's memory only what came of it.
fn start_making(
    making: &mut BTreeMap<(PathBuf, String, String), Making>,
    key: (PathBuf, String, String),
    root: &Path,
    digest: &str,
    data: &[u8],
) {
    making.insert(key.clone(), Making::Pending);
    let (root, digest, data) = (root.to_path_buf(), digest.to_owned(), data.to_vec());
    std::thread::spawn(move || {
        let outcome = source_extraction::extract_pdf(&root, &digest, &data);
        let mut making = MAKING
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match outcome {
            Ok(Extracted::Stored { extractor_id, .. }) => {
                making.remove(&key);
                *CURRENT
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(extractor_id);
            }
            Ok(Extracted::Unavailable(why)) => {
                making.insert(key, Making::Unavailable(why));
            }
            Err(why) => {
                making.insert(key, Making::Failed(why, Instant::now()));
            }
        }
    });
}

/// For a citation's missing key of the current identity (`verify`, `make=False`): `None` where the
/// host has said it can't make it (`runnable` is not `None`); else `engine.schedule` of the key
/// (left alone while pending or cooling) and then `engine.state`'s `(state, why)` of it.
pub(super) fn schedule_cited(root: &Path, digest: &str, data: &[u8]) -> Option<(String, String)> {
    let key = (root.to_path_buf(), digest.to_owned(), current_pdf());
    let mut making = MAKING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    match making.get(&key) {
        Some(Making::Unavailable(_)) => return None,
        Some(Making::Pending) => {}
        Some(Making::Failed(why, at)) if at.elapsed() < RETRY => {
            return Some((
                "transient".into(),
                format!("{why}; not stored, tried again within {}s", RETRY.as_secs()),
            ));
        }
        _ => start_making(&mut making, key, root, digest, data),
    }
    Some(("pending".into(), "being made".into()))
}

/// `engine.state(root, digest, current pdf-text)[0]`, read without starting anything: the stored
/// key's kind, `corrupt`, or what this process's memory says of one it is making or tried
/// (`pending`, `unavailable`, `transient` within `RETRY`), else `missing`. A key nothing here has
/// tried is `missing`: whether the host can make it is learned by asking it, as [`reading_now`]
/// does.
pub(super) fn extraction_state(root: &Path, digest: &str) -> Result<String, Forward> {
    let id = current_pdf();
    match read::stored(root, digest, &id)? {
        Kept::Held(got) => {
            return got
                .status
                .split(':')
                .next()
                .map(|kind| python::strip(kind).to_owned())
                .ok_or(Forward::Case);
        }
        Kept::Corrupt => return Ok("corrupt".to_owned()),
        Kept::Absent => {}
    }
    let making = MAKING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    Ok(
        match making.get(&(root.to_path_buf(), digest.to_owned(), id)) {
            Some(Making::Pending) => "pending",
            Some(Making::Unavailable(_)) => "unavailable",
            Some(Making::Failed(_, at)) if at.elapsed() < RETRY => "transient",
            _ => "missing",
        }
        .to_owned(),
    )
}

// -- one slice ------------------------------------------------------------------------------------

/// A representation with matches.
struct Matched {
    row: usize,
    count: usize,
    digest: String,
    /// Kept only where the answer's window quotes it.
    folded: Option<Rc<Folded>>,
    rep: Option<Rc<Representation>>,
}

#[derive(Default)]
struct Searched {
    files: u64,
    bytes: u64,
    extractions: u64,
    extraction_bytes: u64,
}

struct Slice<'a> {
    needle: String,
    /// The window of the hit set the answer quotes.
    window: (i128, i128),
    hits: i128,
    files: Vec<Matched>,
    searched: Searched,
    too_long: Vec<Object>,
    too_long_matches: u64,
    by_type: BTreeMap<String, u64>,
    reasons: BTreeMap<String, BTreeMap<String, u64>>,
    listed: Vec<Object>,
    unreadable: Vec<Object>,
    alone: Vec<Object>,
    truncated: Option<Object>,
    stop: usize,
    plan: &'a Plan,
}

impl Slice<'_> {
    /// `ref`, `collection`, `key` of a walked object.
    fn named(&self, row: &Walked) -> Result<Dict, Forward> {
        let mut out = Dict::new();
        out.say("ref", &self.plan.entry(row)?.id);
        out.put(
            "collection",
            self.plan.collections[row.collection]
                .declaration
                .held("collection")?
                .clone(),
        );
        out.say("key", &row.key);
        Ok(out)
    }

    fn unsearched(
        &mut self,
        row: &Walked,
        reason: &str,
        listed: Option<(Option<&str>, Option<&str>)>,
    ) -> Result<(), Forward> {
        *self
            .reasons
            .entry(reason.to_owned())
            .or_default()
            .entry(row.payload_type.clone())
            .or_default() += 1;
        if let Some((extractor, why)) = listed
            && self.listed.len() < LIMIT_MAX
        {
            let mut out = self.named(row)?;
            out.say("payload_type", &row.payload_type);
            out.say("state", reason);
            out.put("extractor_id", Stored::of(&extractor));
            out.put("why", Stored::of(&why));
            self.listed.push(out.0);
        }
        Ok(())
    }

    /// Searches one representation of one object.
    fn search(
        &mut self,
        at: usize,
        folded: Folded,
        digest: &str,
        rep: Option<Rc<Representation>>,
    ) -> Result<(), Forward> {
        let (count, long) = folded.count(&self.needle);
        let row = &self.plan.walk[at];
        if long > 0 {
            let mut out = self.named(row)?;
            out.put("matches", Stored::of(&(long as u64)));
            if let Some(rep) = &rep {
                out.say("extractor_id", &rep.extractor_id);
            }
            self.too_long.push(out.0);
            self.too_long_matches += long as u64;
        }
        if count > 0 {
            let taken = count.min(PER_FILE) as i128;
            let quoted = self.hits < self.window.1 && self.hits + taken > self.window.0;
            self.hits += taken;
            self.files.push(Matched {
                row: at,
                count,
                digest: digest.to_owned(),
                folded: quoted.then(|| Rc::new(folded)),
                rep,
            });
        }
        Ok(())
    }
}

/// The bytes of one object a slice reads, or the word for why it can't.
enum Source {
    /// A text file, folded, or an extraction's source bytes, verified.
    Text(Folded),
    Bytes(Vec<u8>),
}

fn source(root: &Path, digest: &str, text: bool) -> Result<Result<Source, &'static str>, Forward> {
    let data = match read::held_state(root, digest)? {
        Held::Present(data) => data,
        other => return Ok(Err(other.word())),
    };
    if !text {
        return Ok(Ok(Source::Bytes(data)));
    }
    if std::str::from_utf8(&data).is_err() {
        return Ok(Err("not-utf8"));
    }
    let words = String::from_utf8(data).map_err(|_| Forward::Case)?;
    let folded = Folded::new(words.as_bytes().to_vec(), &words).ok_or(Forward::Case)?;
    Ok(Ok(Source::Text(folded)))
}

/// `_scan` of one slice (`is_slice`): it ends only at object boundaries, decided by the record.
fn scan<'a>(
    root: &Path,
    plan: &'a Plan,
    needle: String,
    start: usize,
    window: (i128, i128),
    budget: u64,
) -> Result<Slice<'a>, Forward> {
    let mut out = Slice {
        needle,
        window,
        hits: 0,
        files: Vec::new(),
        searched: Searched::default(),
        too_long: Vec::new(),
        too_long_matches: 0,
        by_type: BTreeMap::new(),
        reasons: BTreeMap::new(),
        listed: Vec::new(),
        unreadable: Vec::new(),
        alone: Vec::new(),
        truncated: None,
        stop: plan.walk.len(),
        plan,
    };
    let deadline = Instant::now() + WAIT;
    let mut spent = 0u64;
    for at in start..plan.walk.len() {
        let row = &plan.walk[at];
        let entry = plan.entry(row)?;
        let text = row.text;
        let extracted = row.payload_type == read::PDF_TYPE;
        if !text && !extracted {
            *out.by_type.entry(row.payload_type.clone()).or_default() += 1;
            out.unsearched(row, "no_extractor", None)?;
            continue;
        }
        let stopped = |out: &mut Slice<'a>| -> Result<(), Forward> {
            let mut said = Dict::new();
            said.put(
                "collection",
                plan.collections[row.collection]
                    .declaration
                    .held("collection")?
                    .clone(),
            );
            said.say("key", &row.key);
            said.put("budget_bytes", Stored::of(&budget));
            out.truncated = Some(said.0);
            out.stop = at;
            Ok(())
        };
        if row.cost > budget {
            let mut said = out.named(row)?;
            said.put("size", Stored::of(&row.cost));
            out.alone.push(said.0);
            continue;
        }
        if spent.saturating_add(row.cost) > budget {
            stopped(&mut out)?;
            break;
        }
        let digest = held_digest(entry)?;
        let digest = match (&digest, plan.purged.contains(&entry.id)) {
            (Some(digest), false) => Ok(digest.as_str()),
            (None, _) => Err("not held"),
            (Some(_), true) => Err("purged"),
        };
        let got = match digest {
            Ok(digest) => source(root, digest, text)?.map(|got| (digest, got)),
            Err(why) => Err(why),
        };
        let (digest, got) = match got {
            Ok(got) => got,
            Err(why) => {
                let mut said = out.named(row)?;
                said.say("why", why);
                out.unreadable.push(said.0);
                continue;
            }
        };
        // An extraction is of the source's own bytes, whether or not they were read as text.
        let (folded, data) = match got {
            Source::Text(folded) => (Some(folded), None),
            Source::Bytes(data) => (None, Some(data)),
        };
        let bytes = folded
            .as_ref()
            .map(|f| f.data.as_slice())
            .or(data.as_deref());
        let takes = extracted && bytes.is_some_and(|b| b.starts_with(read::PDF_SIGNATURE));
        if extracted && !takes && !text {
            out.unsearched(
                row,
                "no_extractor",
                Some((None, Some("no configured extractor accepts these bytes"))),
            )?;
        }
        let ready = match bytes {
            Some(bytes) if takes => Some(reading(root, digest, bytes, deadline)?),
            _ => None,
        };
        let text_length = folded.as_ref().map_or(0, |f| f.data.len() as u64);
        let rep_length = match &ready {
            Some(Reading::Made(rep)) => rep.text.len() as u64,
            _ => 0,
        };
        let length = text_length + rep_length;
        if length > budget {
            let mut said = out.named(row)?;
            said.put("size", Stored::of(&length));
            if let (false, Some(Reading::Made(rep))) = (text, &ready) {
                said.say("extractor_id", &rep.extractor_id);
            }
            out.alone.push(said.0);
            continue;
        }
        let so_far = out.searched.bytes + out.searched.extraction_bytes;
        if so_far + length > budget && so_far > 0 {
            stopped(&mut out)?;
            break;
        }
        spent = spent.saturating_add(row.cost);
        let mut any = false;
        if let Some(folded) = folded {
            any = true;
            out.searched.files += 1;
            out.searched.bytes += text_length;
            out.search(at, folded, digest, None)?;
        }
        match ready {
            None => {}
            Some(Reading::Not(reason, id, why)) => {
                out.unsearched(row, &reason, Some((Some(&id), Some(&why))))?;
            }
            Some(Reading::Made(rep)) => {
                let folded =
                    Folded::new(rep.text.as_bytes().to_vec(), &rep.text).ok_or(Forward::Case)?;
                any = true;
                out.searched.extractions += 1;
                out.searched.extraction_bytes += rep_length;
                out.search(at, folded, digest, Some(Rc::new(rep)))?;
            }
        }
        if !text && !any {
            *out.by_type.entry(row.payload_type.clone()).or_default() += 1;
        }
    }
    Ok(out)
}

/// `_scan(..., is_slice=False)`: the whole held record for `first_in_each`, budgeted by what is
/// actually scanned, never waiting for an extraction. Returns the scan and how many searchable
/// objects the budget left unread (`over_budget`).
fn scan_whole<'a>(root: &Path, plan: &'a Plan, needle: String, budget: u64) -> Result<(Slice<'a>, u64), Forward> {
    let mut out = Slice {
        needle,
        window: (0, i128::MAX),
        hits: 0,
        files: Vec::new(),
        searched: Searched::default(),
        too_long: Vec::new(),
        too_long_matches: 0,
        by_type: BTreeMap::new(),
        reasons: BTreeMap::new(),
        listed: Vec::new(),
        unreadable: Vec::new(),
        alone: Vec::new(),
        truncated: None,
        stop: plan.walk.len(),
        plan,
    };
    let mut over_budget = 0u64;
    for at in 0..plan.walk.len() {
        let row = &plan.walk[at];
        let entry = plan.entry(row)?;
        let text = row.text;
        let extracted = row.payload_type == read::PDF_TYPE;
        if !text && !extracted {
            *out.by_type.entry(row.payload_type.clone()).or_default() += 1;
            out.unsearched(row, "no_extractor", None)?;
            continue;
        }
        if out.truncated.is_some() {
            over_budget += 1;
            continue;
        }
        let spent = |out: &Slice<'_>| out.searched.bytes + out.searched.extraction_bytes;
        let digest = held_digest(entry)?;
        let digest = match (&digest, plan.purged.contains(&entry.id)) {
            (Some(digest), false) => Ok(digest.as_str()),
            (None, _) => Err("not held"),
            (Some(_), true) => Err("purged"),
        };
        let size = size_of(&entry.obs)?;
        if digest.is_ok() && text && spent(&out).saturating_add(size) > budget {
            let mut said = Dict::new();
            said.put(
                "collection",
                plan.collections[row.collection]
                    .declaration
                    .held("collection")?
                    .clone(),
            );
            said.say("key", &row.key);
            said.put("budget_bytes", Stored::of(&budget));
            out.truncated = Some(said.0);
            over_budget += 1;
            continue;
        }
        let got = match digest {
            Ok(digest) => source(root, digest, text)?.map(|got| (digest, got)),
            Err(why) => Err(why),
        };
        let (digest, got) = match got {
            Ok(got) => got,
            Err(why) => {
                let mut said = out.named(row)?;
                said.say("why", why);
                out.unreadable.push(said.0);
                continue;
            }
        };
        let (folded, data) = match got {
            Source::Text(folded) => (Some(folded), None),
            Source::Bytes(data) => (None, Some(data)),
        };
        let mut any = false;
        let takes = extracted
            && folded
                .as_ref()
                .map(|f| f.data.as_slice())
                .or(data.as_deref())
                .is_some_and(|b| b.starts_with(read::PDF_SIGNATURE));
        let bytes = if takes {
            Some(
                folded
                    .as_ref()
                    .map(|f| f.data.clone())
                    .or(data)
                    .unwrap_or_default(),
            )
        } else {
            None
        };
        if let Some(folded) = folded {
            any = true;
            out.searched.files += 1;
            out.searched.bytes += folded.data.len() as u64;
            out.search(at, folded, digest, None)?;
        }
        if extracted && !takes && !text {
            out.unsearched(
                row,
                "no_extractor",
                Some((None, Some("no configured extractor accepts these bytes"))),
            )?;
        }
        if let Some(bytes) = bytes {
            match reading_now(root, digest, &bytes)? {
                Reading::Not(reason, id, why) => {
                    out.unsearched(row, &reason, Some((Some(&id), Some(&why))))?;
                }
                Reading::Made(rep) => {
                    let length = rep.text.len() as u64;
                    if spent(&out).saturating_add(length) > budget {
                        let mut said = Dict::new();
                        said.put(
                            "collection",
                            plan.collections[row.collection]
                                .declaration
                                .held("collection")?
                                .clone(),
                        );
                        said.say("key", &row.key);
                        said.say("extractor_id", &rep.extractor_id);
                        said.put("budget_bytes", Stored::of(&budget));
                        out.truncated = Some(said.0);
                        over_budget += 1;
                    } else {
                        let folded = Folded::new(rep.text.as_bytes().to_vec(), &rep.text)
                            .ok_or(Forward::Case)?;
                        any = true;
                        out.searched.extractions += 1;
                        out.searched.extraction_bytes += length;
                        out.search(at, folded, digest, Some(Rc::new(rep)))?;
                    }
                }
            }
        }
        if !text && !any {
            *out.by_type.entry(row.payload_type.clone()).or_default() += 1;
        }
    }
    Ok((out, over_budget))
}

/// `search.first_in_each`: the first hit of each file that has one, over every collection, and the
/// scan's `not_searched`. `Ok(Err)` is its `Refused` (an empty or overlong phrase).
pub(super) fn first_in_each(
    record: &dyn RecordReader,
    root: &Path,
    q: &str,
) -> Result<Result<(Vec<Object>, Object), String>, Forward> {
    let q = python::strip(q);
    if q.is_empty() {
        return Ok(Err(
            "search needs a phrase: an empty or whitespace-only query is refused".to_owned(),
        ));
    }
    if q.chars().count() > PHRASE_CHARS {
        return Ok(Err(format!(
            "a phrase is at most {PHRASE_CHARS} characters; this one is {}",
            q.chars().count()
        )));
    }
    if q.chars().any(super::folded::foreign) {
        return Err(Forward::Case);
    }
    let plan = {
        let mut scope = record.read_scope(class())?;
        match plan(&mut *scope, None)? {
            Ok(plan) => plan,
            Err(why) => return Ok(Err(why)),
        }
    };
    let (slice, over_budget) = scan_whole(root, &plan, fold(q), BUDGET)?;
    let mut hits = Vec::new();
    let mut seen = BTreeSet::new();
    for file in &slice.files {
        let entry = plan.entry(&plan.walk[file.row])?;
        if !seen.insert(entry.id.clone()) {
            continue;
        }
        let folded = file.folded.as_deref().ok_or(Forward::Case)?;
        let span = *folded
            .first(&slice.needle, 1)
            .first()
            .ok_or(Forward::Case)?;
        hits.push(hit(record, root, &slice, None, file, 0, span)?);
    }
    let first_of = |rows: &[Object]| Stored::of(&rows[..rows.len().min(LIMIT_MAX)].to_vec());
    let mut extraction = Dict::new();
    for (reason, types) in &slice.reasons {
        extraction.put(reason, Stored::of(types));
    }
    let mut not_searched = Dict::new();
    not_searched.put("non_text", Stored::of(&slice.by_type.values().sum::<u64>()));
    not_searched.put("by_type", Stored::of(&slice.by_type));
    not_searched.put("extraction", Stored::of(&extraction.0));
    not_searched.put("extraction_files", Stored::of(&slice.listed));
    not_searched.put("unreadable", Stored::of(&(slice.unreadable.len() as u64)));
    not_searched.put("unreadable_files", first_of(&slice.unreadable));
    not_searched.put("over_budget", Stored::of(&over_budget));
    Ok(Ok((hits, not_searched.0)))
}

// -- hits -----------------------------------------------------------------------------------------

/// What embeds of one collection are judged against.
struct Judged {
    area: InScope,
    sweeps: Vec<Sweep>,
}

/// `_Embeds`: what each embed in an excerpt is, from the record.
fn embeds(
    record: &dyn RecordReader,
    root: &Path,
    plan: &Plan,
    judged: &mut BTreeMap<usize, Judged>,
    row: &Walked,
    folded: &Folded,
    (lo, hi): (usize, usize),
) -> Result<Vec<Object>, Forward> {
    let collection = &plan.collections[row.collection];
    let connector = collection.declaration.text("connector")?;
    if !matches!(connector.as_str(), "filesystem" | "git") {
        return Ok(Vec::new());
    }
    let entry = plan.entry(row)?;
    let mut recorded = Vec::new();
    for relation in links::relations(&entry.obs)? {
        if relation.says("rel", "embeds").map_err(|_| Forward::Case)? {
            recorded.push(relation);
        }
    }
    let mut scope = record.read_scope(class())?;
    let judged = match judged.entry(row.collection) {
        Entry::Occupied(held) => held.into_mut(),
        Entry::Vacant(free) => free.insert(Judged {
            area: links::in_scope(&mut *scope, &collection.declaration)?,
            sweeps: links::sweeps(&mut *scope, &collection.id)?,
        }),
    };
    let mut used = BTreeSet::new();
    let mut out = Vec::new();
    for found in embeds_in(&folded.data, lo, hi) {
        let mut said = Dict::new();
        said.say("syntax", found.syntax);
        said.say("authored", &found.authored);
        said.put("offset", Stored::of(&(found.start as u64)));
        said.put("end", Stored::of(&(found.end as u64)));
        let matching = recorded.iter().enumerate().position(|(at, relation)| {
            let is = |key: &str, word: &str| relation.says(key, word).unwrap_or(false);
            !used.contains(&at) && is("syntax", found.syntax) && is("authored", &found.authored)
        });
        let Some(at) = matching else {
            said.say("target", links::NOT_RESOLVED);
            out.push(said.0);
            continue;
        };
        used.insert(at);
        let relation = &recorded[at];
        said.put("resolved", relation.get_or_null("resolved"));
        let status = links::status(relation, &collection.lat, &judged.area, &judged.sweeps)?;
        let mut target = None;
        let mut acquired = false;
        for (key, value) in status {
            if key == "target" {
                acquired = value == Stored::of(&links::ACQUIRED);
            }
            if key == "target_ref" {
                target = value.string().ok().flatten();
            }
            said.put(key, value);
        }
        if acquired {
            let target = target.ok_or(Forward::Case)?;
            let (state, view) = described(&mut *scope, root, &target)?;
            said.say("state", state);
            said.put("view", Stored::of(&view));
        }
        out.push(said.0);
    }
    Ok(out)
}

/// `artifacts.describe(verify=False)`'s state of an acquired target, and the view its bytes' own
/// signature gives.
fn described(
    scope: &mut dyn ReadScope,
    root: &Path,
    reference: &str,
) -> Result<(&'static str, Option<&'static str>), Forward> {
    let Some(body) = read::admission_body(scope, reference)? else {
        return Err(Forward::Case);
    };
    if !body.says("content", "held").map_err(|_| Forward::Case)? {
        return Ok(("not-held", None));
    }
    if read::is_purged(scope, reference)? {
        return Ok(("purged", None));
    }
    // `held.state` of no digest raises.
    let digest = read::digest_of(body.get("locator"))?.ok_or(Forward::Case)?;
    let path = read::held_path(root, &digest);
    if !path.is_file() {
        return Ok(("held-but-missing", None));
    }
    let data = read::held_bytes(&path)?;
    let view = match crate::artifacts::signature(&data[..data.len().min(16)]) {
        None => "other",
        Some("application/pdf") => "pdf",
        Some(_) => "image",
    };
    Ok(("held", Some(view)))
}

/// `_hit`: one match, cited.
#[allow(clippy::too_many_arguments)]
fn hit(
    record: &dyn RecordReader,
    root: &Path,
    slice: &Slice<'_>,
    judged: Option<&mut BTreeMap<usize, Judged>>,
    file: &Matched,
    nth: usize,
    (start, end): (usize, usize),
) -> Result<Object, Forward> {
    let plan = slice.plan;
    let row = &plan.walk[file.row];
    let declaration = &plan.collections[row.collection].declaration;
    let entry = plan.entry(row)?;
    let folded = file.folded.as_deref().ok_or(Forward::Case)?;
    let (lo, hi) = folded.excerpt(start, end);
    let mut which = Dict::new();
    which.put("n", Stored::of(&(nth as u64 + 1)));
    which.put("of", Stored::of(&(file.count as u64)));
    let mut out = Dict::new();
    out.say("ref", &entry.id);
    out.put("collection", declaration.held("collection")?.clone());
    out.put("collection_name", declaration.held("name")?.clone());
    out.say("key", &row.key);
    out.put(
        "label",
        label(declaration.detail.get("connector"), &row.key, &entry.obs)?,
    );
    out.say("digest", &file.digest);
    out.say("source_digest", &file.digest);
    out.say("snippet", &folded.snippet(start, end));
    out.put("match", Stored::of(&which.0));
    out.put(
        "more_in_file",
        Stored::of(&((file.count - file.count.min(PER_FILE)) as u64)),
    );
    let excerpt = |lo: usize, hi: usize, unit: &str, cite: &str| {
        let mut out = Dict::new();
        out.put("offset", Stored::of(&(lo as u64)));
        out.put("length", Stored::of(&((hi - lo) as u64)));
        out.say("unit", unit);
        out.say("cite", cite);
        Stored::of(&out.0)
    };
    let Some(rep) = &file.rep else {
        let direct =
            |from: usize, to: usize| format!("{}@{}[{from}:{to}]", entry.id, &file.digest[..12]);
        out.put("extraction", Stored::null());
        out.say("unit", "byte");
        out.put("offset", Stored::of(&(start as u64)));
        out.put("end", Stored::of(&(end as u64)));
        out.put("line", Stored::of(&(folded.line_of(start) as u64)));
        out.put("excerpt", excerpt(lo, hi, "byte", &direct(lo, hi)));
        out.say("cite", &direct(start, end));
        // `first_in_each` asks with no embeds and pops the key: never put.
        if let Some(judged) = judged {
            let found = embeds(record, root, plan, judged, row, folded, (lo, hi))?;
            out.put("embeds_in_excerpt", Stored::of(&found));
        }
        return Ok(out.0);
    };
    // An extraction: code points in exactly this representation.
    let point = |byte: usize| {
        folded.data[..byte]
            .iter()
            .filter(|b| **b & 0xC0 != 0x80)
            .count()
    };
    let (s, t, from, to) = (point(start), point(end), point(lo), point(hi));
    let at = read::locate(rep, s as u64, t as u64)?;
    let around = read::locate(rep, from as u64, to as u64)?;
    let mut described = Dict::new();
    described.say("extractor_id", &rep.extractor_id);
    described.say("representation_digest", &rep.representation_digest);
    described.put("map_digest", rep.map_digest.clone());
    described.say("locator_scheme", &rep.locator_scheme);
    out.put("extraction", Stored::of(&described.0));
    out.say("unit", "codepoint");
    out.put("offset", Stored::of(&(s as u64)));
    out.put("end", Stored::of(&(t as u64)));
    out.put("line", Stored::null());
    out.put("loc", Stored::of(&at.loc));
    out.say("display", &at.display);
    let cited = read::cite(
        &entry.id,
        &file.digest,
        rep,
        from as u64,
        to as u64,
        &around.token,
    )?;
    out.put("excerpt", excerpt(from, to, "codepoint", &cited));
    out.say(
        "cite",
        &read::cite(&entry.id, &file.digest, rep, s as u64, t as u64, &at.token)?,
    );
    out.put("embeds_in_excerpt", Stored::of(&Vec::<Stored>::new()));
    Ok(out.0)
}

// -- the answer -----------------------------------------------------------------------------------

const MATCHING: &str = "literal phrase; Unicode casefold and NFC on both sides; no regex or \
    wildcards. Matches do not overlap; one inside a character that folds to several (\u{df}, \
    \u{fb01}) cites that whole character, and matches citing the same bytes are one";
const NOTE: &str = "the latest present observation of each acquired file, read from the held \
    bytes and verified -- never the live folder -- or from an extraction of them. A hit's `unit` \
    says what its offsets count: `byte` in the stored file, read with read_source(ref, \
    offset=excerpt.offset, length=excerpt.length); `codepoint` in the extraction it names, read \
    with read_source(ref, offset=excerpt.offset, length=excerpt.length, \
    extraction=<extractor_id>). Either returns the excerpt exactly";
const COVERAGE_UNIT: &str = "objects: the present objects in scope, each reached in search order \
    whether searched or counted in not_searched; bytes: the recorded size of those whose bytes a \
    search reads -- what the scan budget counts";

fn order_words() -> String {
    format!(
        "the first {PER_FILE} matches of each representation of each file, by position; files by \
         collection (name, casefolded), then key; a file's own bytes before its extractions. \
         Further matches are counted in more_in_file, not returned: read on from the cite with \
         read_source. next_offset pages through this slice's hits, each once (ask with the same \
         continuation); `continuation` starts the next slice, and `next` is exactly what to ask \
         for after this answer. A match longer than an excerpt is counted in \
         not_returned.over_excerpt"
    )
}

/// What a request asked, after the worker's checks.
pub(super) struct Asked {
    pub(super) q: String,
    pub(super) collection: Option<String>,
    pub(super) offset: i128,
    pub(super) limit: i128,
    pub(super) continuation: Option<String>,
}

/// `_coverage`: how much of the scope has been examined, from the record.
fn coverage(
    slice: &Slice<'_>,
    start: usize,
    prior: Option<&Prior>,
    matches: u64,
    unsearched: u64,
) -> (Object, bool, u64, u64) {
    let walk = &slice.plan.walk;
    let part = |rows: &[Walked]| {
        let bytes: u64 = rows.iter().fold(0, |sum, row| sum.saturating_add(row.cost));
        (rows.len() as u64, bytes)
    };
    let stop = slice.stop;
    let total = part(walk);
    let before = part(&walk[..start]);
    let here = part(&walk[start..stop]);
    let rest = part(&walk[stop..]);
    let done = (before.0 + here.0, before.1.saturating_add(here.1));
    let complete = stop >= walk.len();
    let m0 = prior.map_or(0, |p| p.m);
    let u0 = prior.map_or(0, |p| p.u);
    let so_far = m0.saturating_add(matches);
    let n = prior.map_or(1, |p| p.n);
    let clean = u0.saturating_add(unsearched) == 0;
    let said = if complete && clean {
        format!(
            "complete: every one of the {} objects in scope was examined and searched{}",
            total.0,
            if so_far > 0 {
                format!("; {so_far} matches in all")
            } else {
                "; the phrase occurs nowhere in them".to_owned()
            }
        )
    } else if complete {
        format!(
            "complete: every one of the {} objects in scope was reached, but not everything in \
             them could be searched -- see not_searched in each slice. {}",
            total.0,
            if so_far > 0 {
                format!("{so_far} matches in what was searched")
            } else {
                "No match in what was searched; that is not a finding that the phrase is absent \
                 from what was not"
                    .to_owned()
            }
        )
    } else {
        format!(
            "PARTIAL, not exhaustive: {} of {} objects examined ({} of {} bytes); {} objects \
             ({} bytes) not yet examined. {}. Continue with `continuation` to search the rest",
            done.0,
            total.0,
            done.1,
            total.1,
            rest.0,
            rest.1,
            if so_far > 0 {
                format!("{so_far} matches so far")
            } else {
                "No match so far -- the rest has not been searched".to_owned()
            }
        )
    };
    let counted = |(objects, bytes): (u64, u64)| {
        let mut out = Dict::new();
        out.put("objects", Stored::of(&objects));
        out.put("bytes", Stored::of(&bytes));
        Stored::of(&out.0)
    };
    let mut out = Dict::new();
    out.put("complete", Stored::of(&complete));
    out.put("exhaustive", Stored::of(&(complete && clean)));
    out.put("slice", Stored::of(&n));
    out.put("total", counted(total));
    out.put("before_this_slice", counted(before));
    out.put("this_slice", counted(here));
    out.put("examined", counted(done));
    out.put("remaining", counted(rest));
    out.put("matches_so_far", Stored::of(&so_far));
    out.put("matches_before_this_slice", Stored::of(&m0));
    out.say("unit", COVERAGE_UNIT);
    out.say("said", &said);
    (out.0, complete, n, so_far)
}

pub(super) fn search(asked: &Asked, record: &dyn RecordReader, root: &Path, budget: u64) -> Answered {
    let q = python::strip(&asked.q);
    if q.chars().count() > PHRASE_CHARS {
        return refused(&format!(
                "a phrase is at most {PHRASE_CHARS} characters; this one is {}",
                q.chars().count()
            ),
        );
    }
    if q.chars().any(super::folded::foreign) {
        return Err(Forward::Case);
    }
    let offset = asked.offset;
    let limit = if asked.limit == 0 { LIMIT } else { asked.limit }.clamp(1, LIMIT_MAX as i128);
    let prior = match asked.continuation.as_deref() {
        None => None,
        Some(given) => match untoken(given)? {
            Ok(prior) => Some(prior),
            Err(why) => return refused(&why),
        },
    };
    let needle = fold(q);
    let corpus = record.corpus_id().to_owned();
    // The record first, in one scope; the files after it is dropped.
    let (plan, stood) = {
        let mut scope = record.read_scope(class())?;
        let plan = match plan(&mut *scope, asked.collection.as_deref())? {
            Ok(plan) => plan,
            Err(why) => return refused(&why),
        };
        // Worked out here, and needed only where a continuation is checked or given.
        let stood = states(&mut *scope, &plan, root, &corpus);
        (plan, stood)
    };
    let mut start = 0;
    if let Some(prior) = &prior {
        let now = stood.as_ref().map_err(|why| why.clone())?;
        if let Some(why) = check(prior, &needle, &plan, now)? {
            return refused(&why);
        }
        start = match start_of(&plan, prior)? {
            Ok(start) => start,
            Err(why) => return refused(&why),
        };
    }
    let window = (offset, offset.saturating_add(limit));
    let slice = scan(root, &plan, needle.clone(), start, window, budget)?;
    let every = slice.hits;
    let mut judged = BTreeMap::new();
    let mut hits = Vec::new();
    let mut first = 0i128;
    for file in &slice.files {
        let taken = file.count.min(PER_FILE);
        if let Some(folded) = &file.folded {
            let spans = folded.first(&slice.needle, PER_FILE);
            for k in 0..taken {
                let at = first + k as i128;
                if at >= window.0 && at < window.1 {
                    let span = *spans.get(k).ok_or(Forward::Case)?;
                    hits.push(hit(record, root, &slice, Some(&mut judged), file, k, span)?);
                }
            }
        }
        first += taken as i128;
    }
    let next_offset = (window.1 < every).then_some(window.1 as u64);
    let beyond = slice.files.iter().map(|f| f.count as u64).sum::<u64>() - every as u64;
    let total = every as u64 + beyond + slice.too_long_matches;
    let extraction: u64 = slice
        .reasons
        .iter()
        .filter(|(reason, _)| reason.as_str() != "no_extractor")
        .flat_map(|(_, types)| types.values())
        .sum();
    let non_text: u64 = slice.by_type.values().sum();
    let unsearched =
        non_text + slice.unreadable.len() as u64 + slice.alone.len() as u64 + extraction;
    let (covered, complete, n, so_far) = coverage(&slice, start, prior.as_ref(), total, unsearched);
    let more = if complete {
        None
    } else {
        let row = plan.walk.get(slice.stop).ok_or(Forward::Case)?;
        let body = serde_json::json!({
            "v": 1,
            "q": short(needle.as_bytes()),
            "c": plan.scope,
            "at": [plan.collections[row.collection].id, row.key],
            "pfx": prefix_hash(&plan, slice.stop)?,
            "fp": stood.as_ref().map_err(|why| why.clone())?,
            "x": config_state(),
            "n": n + 1,
            "m": so_far,
            "u": prior.as_ref().map_or(0, |p| p.u).saturating_add(unsearched),
        });
        let Value::Object(body) = body else {
            return Err(Forward::Case);
        };
        Some(token(body)?)
    };
    let following = |continuation: Option<&str>, offset: u64| {
        let mut out = Dict::new();
        out.put("continuation", Stored::of(&continuation));
        out.put("offset", Stored::of(&offset));
        out.0
    };
    let next = match (next_offset, more.as_deref()) {
        (Some(offset), _) => Some(following(asked.continuation.as_deref(), offset)),
        (None, Some(more)) => Some(following(Some(more), 0)),
        (None, None) => None,
    };
    let first_of = |rows: &[Object]| Stored::of(&rows[..rows.len().min(LIMIT_MAX)].to_vec());
    // What the slice did not reach: the searchable objects after it.
    let over = plan.walk[slice.stop..]
        .iter()
        .filter(|row| row.text || row.payload_type == read::PDF_TYPE)
        .count();
    let mut not_returned = Dict::new();
    not_returned.put("beyond_per_file", Stored::of(&beyond));
    not_returned.put("over_excerpt", Stored::of(&slice.too_long_matches));
    not_returned.put("over_excerpt_files", first_of(&slice.too_long));
    let mut searched = Dict::new();
    searched.put("files", Stored::of(&slice.searched.files));
    searched.put("bytes", Stored::of(&slice.searched.bytes));
    searched.put("extractions", Stored::of(&slice.searched.extractions));
    searched.put(
        "extraction_bytes",
        Stored::of(&slice.searched.extraction_bytes),
    );
    let mut not_searched = Dict::new();
    not_searched.put("non_text", Stored::of(&non_text));
    not_searched.put("by_type", Stored::of(&slice.by_type));
    not_searched.put("extraction", Stored::of(&slice.reasons));
    not_searched.put("extraction_files", Stored::of(&slice.listed));
    not_searched.put("unreadable", Stored::of(&(slice.unreadable.len() as u64)));
    not_searched.put("unreadable_files", first_of(&slice.unreadable));
    not_searched.put("over_slice", Stored::of(&(slice.alone.len() as u64)));
    not_searched.put("over_slice_files", first_of(&slice.alone));
    not_searched.put("over_budget", Stored::of(&(over as u64)));
    let mut asked_slice = Dict::new();
    asked_slice.put("n", Stored::of(&n));
    asked_slice.put("continuation", Stored::of(&asked.continuation));
    asked_slice.put("budget_bytes", Stored::of(&budget));
    let with_hits: BTreeSet<&str> = slice
        .files
        .iter()
        .map(|file| {
            plan.entry(&plan.walk[file.row])
                .map(|entry| entry.id.as_str())
        })
        .collect::<Result<_, _>>()?;
    let mut out = Dict::new();
    out.say("q", q);
    out.put("collection", Stored::of(&asked.collection));
    out.put("hits", Stored::of(&hits));
    out.put("hits_total", Stored::of(&(every as u64)));
    out.put("total_matches", Stored::of(&total));
    out.put("files_with_hits", Stored::of(&(with_hits.len() as u64)));
    out.put("not_returned", Stored::of(&not_returned.0));
    out.put(
        "offset",
        Stored::of(&u64::try_from(offset).map_err(|_| Forward::Case)?),
    );
    out.put("limit", Stored::of(&(limit as u64)));
    out.put("next_offset", Stored::of(&next_offset));
    out.put("searched", Stored::of(&searched.0));
    out.put("not_searched", Stored::of(&not_searched.0));
    out.put("truncated", Stored::of(&slice.truncated.is_some()));
    out.put("stopped_at", Stored::of(&slice.truncated));
    out.put("coverage", Stored::of(&covered));
    out.put("continuation", Stored::of(&more));
    out.put("next", Stored::of(&next));
    out.put("slice", Stored::of(&asked_slice.0));
    out.say("matching", MATCHING);
    out.say("order", &order_words());
    out.say("note", NOTE);
    out.finish()
}

/// `_result`'s `search_sources` branch, over a slice of at most `budget` bytes.
pub(super) fn search_sources(
    args: &Map<String, Value>,
    record: &dyn RecordReader,
    root: &Path,
    budget: u64,
) -> Answered {
    let parsed = (|| {
        let q = match args.get("q") {
            Some(Value::String(q)) if !python::strip(q).is_empty() => q.clone(),
            _ => {
                return Err(Stop::Say(
                    "search_sources needs `q`, a phrase to search acquired text for; an empty or \
                     whitespace-only phrase is refused"
                        .to_owned(),
                ));
            }
        };
        Ok(Asked {
            q,
            collection: text_arg(OP, args, "collection", false, None)?,
            offset: count_arg(OP, args, "offset")?,
            limit: count_arg(OP, args, "limit")?,
            continuation: text_arg(OP, args, "continuation", false, None)?,
        })
    })();
    let asked = match parsed {
        Ok(asked) => asked,
        Err(Stop::Say(why)) => return refused(&why),
        Err(Stop::Forward) => return Err(Forward::Case),
    };
    search(&asked, record, root, budget)
}
