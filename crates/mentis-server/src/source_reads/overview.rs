//! The owner's Manage Sources overview: `GET /api/sources` (every collection as a row, then the
//! connector descriptors and the picker) and `GET /api/sources/<c>` (one row), as `web/sources.py`'s
//! `_row` and `_rows_of` build them from `reading.overview`, the connector's `binding_state`, the run
//! registry and `engine.progress`.
//!
//! The record is read through the same readers the other Source reads use ([`declarations`],
//! [`latest`], [`the_collection`]) and the act families' own indexed statements; nothing walks the
//! operational table. What isn't the record's comes from where Python takes it: this machine's
//! binding file ([`crate::source_bindings::binding`]), the run registry and this process's
//! extraction memory ([`search::extraction_state`]), handed in by the caller as [`Live`].
//!
//! `descriptors()` is the connector registry's static data: [`DESCRIPTORS`] is Python's
//! `json.dumps(registry.descriptors())`, held to Python by `tests/source_reads.rs`.

use super::*;

/// Every sweep of one collection, with what `_sweep_row` shows of the act itself.
const SWEEPS: &str = "SELECT id, at, actor, detail FROM operational INDEXED BY idx_operational_act \
    WHERE act = 'source-swept' AND json_extract(detail, '$.collection') = ?1 ORDER BY seq";
/// Every scope revision of one collection, with its `at`.
const REVISED: &str = "SELECT id, at, detail FROM operational INDEXED BY idx_operational_act \
    WHERE act = 'source-scope-revised' AND json_extract(detail, '$.collection') = ?1 ORDER BY seq";

/// The statements this module adds to [`super::STATEMENTS`].
pub(super) const STATEMENTS: [&str; 2] = [SWEEPS, REVISED];

/// `json.dumps(registry.descriptors())`.
pub const DESCRIPTORS: &str = include_str!("descriptors.json");

/// Connector ids and labels from the one registry snapshot held to Python by the Sources oracle.
pub fn connector_names() -> Vec<(String, String)> {
    static ALL: std::sync::OnceLock<Vec<Json>> = std::sync::OnceLock::new();
    ALL.get_or_init(|| serde_json::from_str(DESCRIPTORS).unwrap_or_default())
        .iter()
        .filter_map(|one| {
            Some((
                one.get("id")?.as_str()?.to_owned(),
                one.get("label")?.as_str()?.to_owned(),
            ))
        })
        .collect()
}

/// `fetch.NET_BINDING`.
const NET_BINDING: &str = "net-public-web";

/// What the overview needs that isn't the record's, from whoever serves the route.
pub struct Live<'a> {
    /// The Brain directory, for this machine's binding file.
    pub brain: &'a Path,
    /// The corpus id the binding file is keyed by.
    pub corpus: &'a str,
    /// `runs.get(corpus, collection)`: `Some(view)` or `Some(None)`; `None` where another process
    /// may hold the run and only it can say.
    pub run: &'a dyn Fn(&str) -> Option<Option<Json>>,
}

type Json = serde_json::Value;

/// `GET /api/sources/<given>`: `_row(st, reading._collection(corpus, given))`.
pub fn collection_row(record: &dyn RecordReader, window: &Window, live: &Live<'_>, given: &str) -> Read {
    owned_read(|| {
        let mut scope = record.read_scope(class())?;
        let declared = declarations(&mut *scope)?;
        let declaration = match the_collection(&mut *scope, given)? {
            Ok(declaration) => declaration,
            Err(why) => return refused(&why),
        };
        let row = row(&mut *scope, window.root(), live, &declared, &declaration)?;
        Dict(row).finish()
    })
}

/// `GET /api/sources`: every declared collection's row, then `descriptors()`, the picker as given
/// and the note.
pub fn collection_list(
    record: &dyn RecordReader,
    window: &Window,
    live: &Live<'_>,
    picker: Stored,
) -> Read {
    owned_read(|| {
        let mut scope = record.read_scope(class())?;
        let declared = declarations(&mut *scope)?;
        let mut rows = Vec::with_capacity(declared.len());
        for declaration in &declared {
            rows.push(row(&mut *scope, window.root(), live, &declared, declaration)?);
        }
        let mut out = Dict::new();
        out.put("collections", Stored::of(&rows));
        out.put(
            "descriptors",
            Stored::parse(DESCRIPTORS.trim_end()).ok_or(Forward::Case)?,
        );
        out.put("picker", picker.clone());
        out.say(
            "note",
            "acquired material held in this Brain: past observations, usable from every \
             Conversation, not the live sources",
        );
        out.finish()
    })
}

/// One read for the owner's page, said in the owner route's voice (as [`owner`] says its own).
fn owned_read(work: impl Fn() -> Answered) -> Read {
    let answered = crate::pressure::patiently_while(
        crate::pressure::patience(),
        || reading_as(ReadClass::Foreground, &work),
        |answered| matches!(answered, Err(Forward::Pressure)),
    );
    owner::spoken_to_owner(answered)
}

/// `_row`: `reading.overview`, then `binding`, `state`, `run` and `extraction`.
fn row(
    scope: &mut dyn ReadScope,
    root: &Path,
    live: &Live<'_>,
    declared: &[Declaration],
    declaration: &Declaration,
) -> Result<Object, Forward> {
    let collection = declaration.text("collection")?;
    let source = source_of(declaration)?;
    let lat = latest(scope, &source)?;
    let (mut out, swept) = overview(scope, declaration, &collection, &lat)?;
    let binding = binding_state(live, declared, &collection)?;
    let bound = binding.get("bound").is_some_and(Stored::is_true);
    out.put("binding", Stored::of(&binding));
    out.say(
        "state",
        if !bound {
            "not bound on this machine"
        } else if swept {
            "acquired \u{b7} not refreshing"
        } else {
            "declared \u{b7} nothing acquired yet"
        },
    );
    let run = (live.run)(&collection).ok_or(Forward::Case)?;
    out.put(
        "run",
        match run {
            None => Stored::null(),
            Some(view) => run_view(&view)?,
        },
    );
    out.put("extraction", Stored::of(&progress(root, &lat)?));
    Ok(out.0)
}

// -- reading.overview -----------------------------------------------------------------------------

/// One act of a family, raw: its id, `at`, `actor` where asked, and detail.
struct Act {
    id: String,
    at: Stored,
    actor: Stored,
    detail: Object,
}

/// Every act `statement` finds for `collection`, in append order. A detail Python can't read as an
/// object, or an `at` that isn't a number, is Python's to fail on.
fn acts(scope: &mut dyn ReadScope, statement: &'static str, collection: &str, actor: bool) -> Result<Vec<Act>, Forward> {
    let mut out = Vec::new();
    let mut case = false;
    let detail_at = if actor { 3 } else { 2 };
    scope.query(statement, &[Param::Text(collection)], &mut |row| {
        let id = text_column(row, 0)?;
        let at = match row.value(1)? {
            mentis_record::Value::Real(at) => Some(Stored::of(&at)),
            _ => None,
        };
        let who = if actor {
            text_column(row, 2)?.map(|who| Stored::of(&who))
        } else {
            Some(Stored::null())
        };
        let detail = text_column(row, detail_at)?.and_then(|text| Object::parse(&text));
        match (id, at, who, detail) {
            (Some(id), Some(at), Some(actor), Some(detail)) => out.push(Act {
                id,
                at,
                actor,
                detail,
            }),
            _ => {
                case = true;
                return Ok(Flow::Stop);
            }
        }
        Ok(Flow::Continue)
    })?;
    if case {
        return Err(Forward::Case);
    }
    Ok(out)
}

/// `d.get(key)`: an object's field, `null` for absent.
fn field(object: &Object, key: &str) -> Stored {
    object.get_or_null(key)
}

/// `value or []`: the raw value where truthy, `[]` where not.
fn or_list(value: Option<&Stored>) -> Result<Stored, Forward> {
    match value {
        None => Ok(Stored::of(&Vec::<Stored>::new())),
        Some(value) => match value.truthy() {
            Some(false) => Ok(Stored::of(&Vec::<Stored>::new())),
            Some(true) => Ok(value.clone()),
            None => Err(Forward::Case),
        },
    }
}

/// `{**a["detail"], "act": a["id"], "at": a["at"]}`.
fn revision_row(act: &Act) -> Object {
    let mut out = act.detail.clone();
    out.set("act", Stored::of(&act.id));
    out.set("at", act.at.clone());
    out
}

/// `effective_scope(corpus, collection, d, revs=revs)`.
fn effective(declaration: &Declaration, revisions: &[Act]) -> Result<Object, Forward> {
    let mut out = Dict::new();
    match revisions.last() {
        Some(revision) => {
            // `r["scope"]["include"]`: a scope that is no object, or lacks one, raises.
            let held = revision.detail.get("scope").ok_or(Forward::Case)?;
            if !held.text().starts_with('{') {
                return Err(Forward::Case);
            }
            let revised = Object::parse(held.text()).ok_or(Forward::Case)?;
            out.put("include", list_of(Some(revised.get("include").ok_or(Forward::Case)?))?);
            out.put("exclude", list_of(Some(revised.get("exclude").ok_or(Forward::Case)?))?);
            out.put(
                "options",
                dict_of(revised.get("options"))?.unwrap_or_else(|| Stored::of(&Object::default())),
            );
            out.put("act", Stored::of(&revision.id));
            out.put("declaration", Stored::of(&declaration.id));
            out.put("revision", Stored::of(&revision.id));
            out.put("revised_by", field(&revision.detail, "revised_by"));
            out.put("at", revision.at.clone());
        }
        None => {
            out.put("include", list_of(declaration.detail.get("include"))?);
            out.put("exclude", list_of(declaration.detail.get("exclude"))?);
            out.put(
                "options",
                dict_of(declaration.detail.get("options"))?
                    .unwrap_or_else(|| Stored::of(&Object::default())),
            );
            out.put("act", Stored::of(&declaration.id));
            out.put("declaration", Stored::of(&declaration.id));
            out.put("revision", Stored::null());
            out.put("revised_by", Stored::null());
            out.put("at", declared_at(declaration));
        }
    }
    Ok(out.0)
}

/// `d.get("at")` of `declarations`' dict: the act's own `at`.
fn declared_at(declaration: &Declaration) -> Stored {
    declaration.at.map_or_else(Stored::null, |at| Stored::of(&at))
}

/// `_sweep_row(a)`.
fn sweep_row(act: &Act) -> Result<Object, Forward> {
    let detail = &act.detail;
    let mut out = Dict::new();
    out.put("act", Stored::of(&act.id));
    out.put("at", act.at.clone());
    out.put("actor", act.actor.clone());
    for key in ["batch", "plan", "counts", "scope", "binding", "binding_changed"] {
        out.put(key, field(detail, key));
    }
    for key in ["not_acquired", "refused", "unexamined"] {
        out.put(key, or_list(detail.get(key))?);
    }
    out.put("visible_not_selected", field(detail, "visible_not_selected"));
    Ok(out.0)
}

/// `(o.get("native") or {}).get("kind")` where it is text: `None` for no kind.
fn kind_of(observed: &Observed) -> Result<Option<String>, Forward> {
    let Some(native) = observed.obs.get("native") else {
        return Ok(None);
    };
    match native.truthy() {
        Some(false) => Ok(None),
        Some(true) if native.text().starts_with('{') => {
            let native = Object::parse(native.text()).ok_or(Forward::Case)?;
            match native.get("kind") {
                None => Ok(None),
                Some(kind) if kind.text().starts_with('"') => {
                    kind.string().map_err(|_| Forward::Case)
                }
                Some(_) => Ok(None),
            }
        }
        _ => Err(Forward::Case),
    }
}

/// What one present observation's relations add to `links_to` and `embeds`: each is `r["rel"]`.
fn relations_of(observed: &Observed) -> Result<(u64, u64), Forward> {
    let Some(held) = observed.obs.get("relations") else {
        return Ok((0, 0));
    };
    let relations = match held.truthy() {
        Some(false) => return Ok((0, 0)),
        Some(true) if held.text().starts_with('[') => held.items().ok_or(Forward::Case)?,
        // A truthy non-list is iterated by Python as whatever it is: its to say.
        _ => return Err(Forward::Case),
    };
    let (mut links, mut embeds) = (0, 0);
    for relation in relations {
        if !relation.text().starts_with('{') {
            return Err(Forward::Case);
        }
        let relation = Object::parse(relation.text()).ok_or(Forward::Case)?;
        let rel = relation.get("rel").ok_or(Forward::Case)?;
        match rel.string() {
            Ok(Some(rel)) if rel == "links-to" => links += 1,
            Ok(Some(rel)) if rel == "embeds" => embeds += 1,
            Ok(_) => {}
            Err(_) => return Err(Forward::Case),
        }
    }
    Ok((links, embeds))
}

/// `o.get("size") or 0`, summed: whole numbers (and `True`, which is one); anything else is
/// arithmetic this read doesn't imitate.
fn size_of(observed: &Observed) -> Result<i128, Forward> {
    let Some(size) = observed.obs.get("size") else {
        return Ok(0);
    };
    match size.truthy() {
        Some(false) => Ok(0),
        Some(true) if size.is_true() => Ok(1),
        Some(true) => match python::int(size.text()) {
            python::PythonInt::Value(value) if !size.text().contains(['.', 'e', 'E']) => Ok(value),
            _ => Err(Forward::Case),
        },
        None => Err(Forward::Case),
    }
}

/// `reading.overview(corpus, collection, decl=d, lat=lat)`, and whether there was a sweep.
fn overview(
    scope: &mut dyn ReadScope,
    declaration: &Declaration,
    collection: &str,
    lat: &BTreeMap<String, Observed>,
) -> Result<(Dict, bool), Forward> {
    let present: Vec<&Observed> = lat.values().filter(|observed| observed.is_present()).collect();
    let (mut links_to, mut embeds) = (0u64, 0u64);
    for observed in &present {
        let (links, embedded) = relations_of(observed)?;
        links_to += links;
        embeds += embedded;
    }
    let mut kinds: BTreeMap<String, u64> = BTreeMap::new();
    let mut held_bytes: i128 = 0;
    for observed in &present {
        if let Some(kind) = kind_of(observed)? {
            *kinds.entry(kind).or_default() += 1;
        }
    }
    for observed in &present {
        held_bytes += size_of(observed)?;
    }
    let sweeps = acts(scope, SWEEPS, collection, true)?;
    let revisions = acts(scope, REVISED, collection, false)?;
    let scope_in_force = effective(declaration, &revisions)?;
    let last = sweeps.last();

    let mut declared_scope = Dict::new();
    declared_scope.put("include", field(&declaration.detail, "include"));
    declared_scope.put("exclude", field(&declaration.detail, "exclude"));
    if truthy(declaration.detail.get("options"))? {
        declared_scope.put("options", declaration.held("options")?.clone());
    }

    let mut counts = Dict::new();
    counts.put("present", Stored::of(&(present.len() as u64)));
    if !kinds.is_empty() {
        counts.put("kinds", Stored::of(&kinds));
    }
    counts.put("absent", Stored::of(&((lat.len() - present.len()) as u64)));
    counts.put("links_to", Stored::of(&links_to));
    counts.put("embeds", Stored::of(&embeds));
    counts.put("held_bytes", Stored::of(&held_bytes));
    counts.put(
        "visible_not_selected",
        last.map_or_else(Stored::null, |act| field(&act.detail, "visible_not_selected")),
    );

    let mut out = Dict::new();
    out.put("collection", declaration.held("collection")?.clone());
    out.put("name", declaration.held("name")?.clone());
    out.put("connector", declaration.held("connector")?.clone());
    out.put("declared_by", declaration.held("declared_by")?.clone());
    out.put("declared_at", declaration.held("declared_at")?.clone());
    out.put("declaration", Stored::of(&declaration.id));
    out.put("declared_scope", Stored::of(&declared_scope.0));
    out.put("scope", Stored::of(&scope_in_force));
    out.put(
        "revisions",
        Stored::of(&revisions.iter().map(revision_row).collect::<Vec<_>>()),
    );
    out.put("counts", Stored::of(&counts.0));
    out.put(
        "last_sweep",
        match last {
            Some(act) => Stored::of(&sweep_row(act)?),
            None => Stored::null(),
        },
    );
    let mut rows = Vec::with_capacity(sweeps.len());
    for act in sweeps.iter().rev() {
        rows.push(sweep_row(act)?);
    }
    out.put("sweeps", Stored::of(&rows));
    out.say("note", "past observations held here, not the live source");
    Ok((out, last.is_some()))
}

// -- this machine's binding -----------------------------------------------------------------------

/// `registry.descriptors()`, read once: each connector's label and whether it is available.
fn registry() -> Result<&'static [(String, String, bool)], Forward> {
    static READ: std::sync::OnceLock<Option<Vec<(String, String, bool)>>> =
        std::sync::OnceLock::new();
    READ.get_or_init(|| {
        let all: Vec<Json> = serde_json::from_str(DESCRIPTORS).ok()?;
        all.iter()
            .map(|one| {
                Some((
                    one.get("id")?.as_str()?.to_owned(),
                    one.get("label")?.as_str()?.to_owned(),
                    one.get("available")?.as_bool()?,
                ))
            })
            .collect()
    })
    .as_deref()
    .ok_or(Forward::Case)
}

/// `Sources.binding_state(collection)`, with `_row`'s `except Refused`: the connector the first
/// declaration of `collection` names, asked for this machine's binding.
fn binding_state(live: &Live<'_>, declared: &[Declaration], collection: &str) -> Result<Object, Forward> {
    let mut out = Dict::new();
    let unbound = |out: &mut Dict, state: &str| {
        out.put("bound", Stored::of(&false));
        out.put("binding", Stored::null());
        out.say("state", state);
    };
    // `connector_of`: `declaration(corpus, collection)["connector"]`.
    let first = declared
        .iter()
        .find(|d| matches!(d.detail.get("collection").map(Stored::string), Some(Ok(Some(c))) if c == collection))
        .ok_or(Forward::Case)?;
    let connector = match first.held("connector")?.string() {
        Ok(Some(connector)) => connector,
        // A non-text connector: `REGISTRY.get` of it, which this read doesn't imitate.
        _ => return Err(Forward::Case),
    };
    let Some((_, label, available)) = registry()?.iter().find(|(id, _, _)| *id == connector) else {
        unbound(&mut out, &format!("{} is not a connector Mentis knows", repr(&connector)));
        return Ok(out.0);
    };
    if !available {
        unbound(&mut out, &format!("the {label} connector is not available yet"));
        return Ok(out.0);
    }
    let note = match connector.as_str() {
        "rss-atom" | "web-search" => Some("a feed collection"),
        "web" => Some("a web page collection"),
        _ => None,
    };
    if let Some(what) = note {
        // `fetch.Network.binding`: one constant token, nothing on this machine.
        out.put("bound", Stored::of(&true));
        out.say("binding", NET_BINDING);
        out.say("state", "bound");
        out.put("bound_at", Stored::null());
        out.say("remote", "the public web");
        out.say(
            "note",
            &format!("{what} is read from its declared addresses; nothing is bound on this machine"),
        );
        return Ok(out.0);
    }
    let corpus_bound = crate::source_bindings::binding(live.brain, live.corpus, collection)
        .map_err(|_| Forward::Case)?;
    let Some(bound) = corpus_bound else {
        unbound(&mut out, "not bound on this machine");
        return Ok(out.0);
    };
    let bound = bound.as_object().ok_or(Forward::Case)?;
    out.put("bound", Stored::of(&true));
    out.put("binding", Stored::of(bound.get("binding").ok_or(Forward::Case)?));
    out.say("state", "bound");
    out.put("bound_at", Stored::of(bound.get("bound_at").unwrap_or(&Json::Null)));
    if connector == "git"
        && let Some(remote) = bound.get("remote")
        && python_truthy(remote)
    {
        out.put("remote", Stored::of(remote));
    }
    Ok(out.0)
}

/// `bool(value)` of a decoded JSON value.
fn python_truthy(value: &Json) -> bool {
    match value {
        Json::Null => false,
        Json::Bool(value) => *value,
        Json::Number(number) => number.as_f64().is_some_and(|value| value != 0.0),
        Json::String(text) => !text.is_empty(),
        Json::Array(items) => !items.is_empty(),
        Json::Object(fields) => !fields.is_empty(),
    }
}

// -- runs and extractions -------------------------------------------------------------------------

/// `Run.view()`, in its key order.
fn run_view(view: &Json) -> Result<Stored, Forward> {
    let view = view.as_object().ok_or(Forward::Case)?;
    let get = |key: &str| Stored::of(view.get(key).unwrap_or(&Json::Null));
    let mut progress = Dict::new();
    let shown = view.get("progress").and_then(Json::as_object).ok_or(Forward::Case)?;
    for key in ["files", "bytes", "current"] {
        progress.put(key, Stored::of(shown.get(key).unwrap_or(&Json::Null)));
    }
    let mut out = Dict::new();
    for key in ["run", "key", "kind", "state", "started_by"] {
        out.put(key, get(key));
    }
    out.put("progress", Stored::of(&progress.0));
    for key in [
        "started_at",
        "ended_at",
        "result",
        "failure",
        "failure_kind",
        "cancel_requested",
    ] {
        out.put(key, get(key));
    }
    Ok(Stored::of(&out.0))
}

/// `engine.progress(corpus, lat.values())`: of the present observations with a configured
/// extractor (`application/pdf`: `pdf-text`) and a held digest, how many, and the state of each
/// key whose bytes the extractor takes (`%PDF-`).
fn progress(root: &Path, lat: &BTreeMap<String, Observed>) -> Result<Object, Forward> {
    let mut by_state: BTreeMap<String, u64> = BTreeMap::new();
    let mut sources = 0u64;
    for observed in lat.values() {
        if !observed.is_present() {
            continue;
        }
        // `config.names_for(payload_type)`: a dict lookup, so an unhashable type raises.
        match observed.obs.get("payload_type") {
            None => continue,
            Some(kind) if kind.text().starts_with('[') || kind.text().starts_with('{') => {
                return Err(Forward::Case);
            }
            Some(kind) => match kind.string() {
                Ok(Some(kind)) if kind == "application/pdf" => {}
                Ok(_) => continue,
                Err(_) => return Err(Forward::Case),
            },
        }
        let Some(digest) = read::digest_of(observed.body.get("locator"))? else {
            continue;
        };
        sources += 1;
        if !read::held_head(root, &digest, 64)?.starts_with(b"%PDF-") {
            continue;
        }
        *by_state
            .entry(search::extraction_state(root, &digest)?)
            .or_default() += 1;
    }
    let mut out = Dict::new();
    out.put("sources_with_extractor", Stored::of(&sources));
    out.put("by_state", Stored::of(&by_state));
    out.say(
        "note",
        "derived material beside the record; nothing about it is recorded",
    );
    Ok(out.0)
}

/// `GET /api/sources/<key>/run`: `{"run": runs.get(corpus, key)}`, the view in its key order.
pub fn run_said(view: Option<&Json>) -> Option<Vec<u8>> {
    let mut out = Dict::new();
    out.put(
        "run",
        match view {
            None => Stored::null(),
            Some(view) => run_view(view).ok()?,
        },
    );
    out.finish().ok()
}
