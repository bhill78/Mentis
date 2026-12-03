//! EACH ID TO WHAT A PERSON READS, BY THAT ID ALONE (`fluid/inspect._Resolver`): a post's first line,
//! where it is and its opening words; a request or finding by the post it was asked on; a run, an
//! activity, a link, a Conversation, a Participant; a Brain record with its Kind and where it is on
//! the ladder; a file and, held as text, its opening words -- or the plain reason it can't be
//! read. Asked once per answer.
//!
//! Python lists a reference it fails to read as `unreadable`; here whatever this can't read the way
//! Python does is Python's to say (`Stop::Forward`).

use std::collections::HashMap;

use mentis_record::pyjson::{self, Py};
use mentis_record::pyunicode::isspace;
use mentis_record::{Flow, Param};

use crate::artifacts::{Act, R, Rec, fwd, text_col};

const LABEL: usize = 160;
const EXCERPT: usize = 600;
const EXCERPT_BYTES: usize = 4096;
const DECISION_FORM: &str = "decision-form";
const DECISION_FORM_ATTACHED: &str = "decision-form-attached";
/// An entry's link, if it is one: its relation.
const LINK_OF: &str = "SELECT link_from, link_relation FROM entry WHERE id = ?1";
/// A read this resolver makes through the shared readers: what they refuse is Python's.
fn shared<T, E>(got: Result<T, E>) -> R<T> {
    got.map_err(|_| crate::artifacts::Stop::Forward("a reference the shared readers leave to Python"))
}

/// `WHY`.
pub(crate) fn why(state: &str) -> Option<&'static str> {
    Some(match state {
        "missing" => "This Brain holds nothing with this id.",
        "deleted" => "This post was deleted.",
        "erased" => "This was permanently deleted with its conversation.",
        "unreadable" => "This could not be read.",
        "purged" => "Mentis no longer holds this file.",
        "not-held" => "Mentis does not hold this file's contents.",
        "held-but-missing" => "This file's contents are missing from this Brain.",
        "held-but-corrupt" => "This file's contents are damaged in this Brain.",
        _ => return None,
    })
}

fn strip(s: &str) -> &str {
    s.trim_matches(isspace)
}

/// `excerpt(text)`: at most `EXCERPT` characters, cut at a line or word where it can be.
pub(crate) fn excerpt(text: Option<&str>) -> Option<String> {
    let t = strip(text.unwrap_or(""));
    if t.is_empty() {
        return None;
    }
    let chars: Vec<char> = t.chars().collect();
    if chars.len() <= EXCERPT {
        return Some(t.to_owned());
    }
    let cut: Vec<char> = chars[..EXCERPT].to_vec();
    let at = cut.iter().rposition(|c| *c == '\n' || *c == ' ');
    let kept: String = match at {
        Some(at) if at > EXCERPT / 2 => cut[..at].iter().collect(),
        _ => cut.iter().collect(),
    };
    Some(format!("{}\u{2026}", kept.trim_end_matches(isspace)))
}

/// `_line(text)`: the first line that says anything, marks off, at most `LABEL` characters.
pub(crate) fn line(text: Option<&str>) -> Option<String> {
    for x in mentis_ops::current_work::text::splitlines(text.unwrap_or("")) {
        // re.sub(r"^[#>*\-\s]+", "", x)
        let rest = x.trim_start_matches(|c: char| matches!(c, '#' | '>' | '*' | '-') || isspace(c));
        let s = strip(&rest.replace("**", "")).to_owned();
        if s.is_empty() {
            continue;
        }
        let n = s.chars().count();
        if n > LABEL {
            let head: String = s.chars().take(LABEL - 1).collect();
            return Some(format!("{}\u{2026}", head.trim_end_matches(isspace)));
        }
        return Some(s);
    }
    None
}

/// `erased_by(value)` is truthy.
fn erased(value: &Py) -> bool {
    matches!(value.get("erased"), Some(Py::Str(s)) if !s.is_empty())
}

fn gone(r: &str, state: &str, ty: &str, more: Vec<(&str, Py)>) -> Py {
    let mut out = pyjson::dict([
        ("id", Py::str(r)),
        ("type", Py::str(ty)),
        ("label", Py::None),
        ("available", Py::Bool(false)),
        ("state", Py::str(state)),
        ("why", Py::opt_str(why(state))),
        ("opens", Py::None),
    ]);
    for (k, v) in more {
        out.set(k, v);
    }
    out
}

fn is_post(family: Option<&str>, def: Option<&str>, link: bool) -> bool {
    family == Some("entry") && !link && def == Some("contribution")
}

/// The resolver for one answer. Whether a request is discovered work is read through the record's
/// reference index (`act:work-discovered`).
pub(crate) struct Resolver<'a> {
    got: HashMap<String, Py>,
    found: Option<&'a dyn Fn(&str) -> bool>,
}

impl<'a> Resolver<'a> {
    pub(crate) fn new(found: &'a dyn Fn(&str) -> bool) -> Self {
        Resolver {
            got: HashMap::new(),
            found: Some(found),
        }
    }

    /// Resolve finding status from the index for every id encountered while rendering.
    pub(crate) fn indexed() -> Self {
        Resolver { got: HashMap::new(), found: None }
    }

    /// `of(ref)`.
    pub(crate) fn of(&mut self, rec: &mut Rec<'_, '_>, r: &str) -> R<Py> {
        if let Some(got) = self.got.get(r) {
            return Ok(got.clone());
        }
        // Python contains a bad reference as `unreadable`; one reference never hides the rest.
        let got = read(rec, r, self.found)
            .unwrap_or_else(|_| gone(r, "unreadable", "unknown", vec![]));
        self.got.insert(r.to_owned(), got.clone());
        Ok(got)
    }

    /// `response_set(sid)`: the response set an input waits on, by its own id.
    pub(crate) fn response_set(&mut self, rec: &mut Rec<'_, '_>, sid: Option<&str>) -> R<Py> {
        let sid = sid.unwrap_or("");
        if sid.is_empty() {
            return Ok(gone("", "missing", "form", vec![]));
        }
        let Some(e) = rec.entry(sid)? else {
            return Ok(gone(sid, "missing", "form", vec![]));
        };
        if erased(&e.body) {
            return Ok(gone(sid, "erased", "form", vec![]));
        }
        let post_id = e
            .body
            .get("post")
            .and_then(Py::as_str)
            .filter(|s| !s.is_empty());
        let block = e
            .body
            .get("block")
            .and_then(Py::as_str)
            .filter(|s| !s.is_empty());
        if e.def_name.as_deref() != Some("response-set") || post_id.is_none() || block.is_none() {
            let mut out = gone(sid, "unreadable", "form", vec![]);
            out.set("why", Py::str("This is not a set of answers to a form."));
            return Ok(out);
        }
        let post_id = post_id.unwrap();
        let block = block.unwrap();
        let Some(post_entry) = rec.entry(post_id)? else {
            let mut out = gone(sid, "unreadable", "form", vec![]);
            out.set("why", Py::str("The post this form is in could not be read."));
            return Ok(out);
        };
        let post_is_post = is_post(
            post_entry.family.as_deref(),
            post_entry.def_name.as_deref(),
            link_of(rec, post_id)?.is_some(),
        );
        if !post_is_post {
            let mut out = gone(sid, "unreadable", "form", vec![]);
            out.set("why", Py::str("The post this form is in could not be read."));
            return Ok(out);
        }
        let mut at = post(
            rec,
            post_id,
            &post_entry.body,
            post_entry.attributed_to.as_deref(),
            "form",
            None,
        )?;
        let part = e
            .body
            .get("part")
            .filter(|v| v.truthy())
            .cloned()
            .unwrap_or_else(|| Py::int(0));
        let ok_state = at.get("state").and_then(Py::as_str) == Some("ok");
        at.set("id", Py::str(sid));
        at.set("label", if ok_state { Py::str(block) } else { Py::None });
        at.set("block", Py::str(block));
        at.set("part", part);
        at.set("set", Py::str(sid));
        at.set("anchor", Py::Str(format!("block:{block}")));
        Ok(at)
    }
}

/// `MENTIONS_MAX`: at most this many ids read out of a request's words.
const MENTIONS_MAX: usize = 24;
/// `BASIS_MAX`: at most this many of what a record rests on.
const BASIS_MAX: usize = 8;
/// Which of these requests a `work-discovered` act names, through `idx_ref_index_target`.
pub const WORK_DISCOVERED_NAMING: &str = "SELECT target FROM ref_index \
     WHERE target IN (SELECT value FROM json_each(?1)) AND kind = 'act:work-discovered'";
/// This module's added SQL, registered in `door_query_plans`.
pub const STATEMENTS: &[&str] = &[WORK_DISCOVERED_NAMING];

/// `(?<![0-9A-Za-z_-])((?:ent|opr|adm)-[0-9a-f]{6,})(?![0-9A-Za-z_-])`, once each in order.
fn mentions(texts: &[Option<&str>]) -> Vec<String> {
    let is_id_byte = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'-';
    let is_lower_hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
    let mut out: Vec<String> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for text in texts.iter().flatten() {
        let bytes = text.as_bytes();
        let mut i = 0;
        while i + 10 <= bytes.len() {
            let prefix = &bytes[i..i + 4];
            if matches!(prefix, b"ent-" | b"opr-" | b"adm-")
                && (i == 0 || !is_id_byte(bytes[i - 1]))
            {
                let mut end = i + 4;
                while end < bytes.len() && is_lower_hex(bytes[end]) {
                    end += 1;
                }
                if end - (i + 4) >= 6 && (end == bytes.len() || !is_id_byte(bytes[end])) {
                    let found = std::str::from_utf8(&bytes[i..end]).unwrap().to_owned();
                    if seen.insert(found.clone()) {
                        out.push(found);
                    }
                    i = end;
                    continue;
                }
            }
            i += 1;
        }
    }
    out
}

/// Load which requested expectation ids are named by `work-discovered` acts.
fn found_ids(
    scope: &mut dyn mentis_record::ReadScope,
    ids: &[String],
) -> R<std::collections::HashSet<String>> {
    let mut out = std::collections::HashSet::new();
    if ids.is_empty() {
        return Ok(out);
    }
    let asked = serde_json::to_string(ids)
        .map_err(|_| crate::artifacts::Stop::Forward("work-discovered ids failed to encode"))?;
    scope
        .query(WORK_DISCOVERED_NAMING, &[Param::Text(&asked)], &mut |row| {
            if let Some(id) = text_col(row, 0)? {
                out.insert(id);
            }
            Ok(Flow::Continue)
        })
        .map_err(|_| crate::artifacts::Stop::Forward("work-discovered query failed"))?;
    Ok(out)
}

fn permission_form(rec: &mut Rec<'_, '_>, form: &str) -> R<bool> {
    let Some(act) = rec.act(Some(form))? else {
        return Ok(false);
    };
    Ok(act.is(DECISION_FORM) && act.detail.get("permission").is_some_and(Py::truthy))
}

fn kind_of(rec: &mut Rec<'_, '_>, act: &Act) -> R<&'static str> {
    if let Some(Py::Str(form)) = act.detail.get("form")
        && !form.is_empty()
    {
        if permission_form(rec, form)? {
            return Ok("permission");
        }
        return Ok("form");
    }
    if act.detail.get("form").is_some_and(Py::truthy) {
        return fwd("a form id that isn't text");
    }
    if act.detail.get("reconsideration").is_some_and(Py::truthy) {
        return Ok("findings");
    }
    if act.detail.get("adoption_request").is_some_and(Py::truthy) {
        return Ok("adoption");
    }
    match act.detail.get("expects").and_then(Py::as_str) {
        Some("input") => Ok("input"),
        Some("decision") => Ok("decision"),
        _ => Ok("request"),
    }
}

fn dedup_by_id(rows: Vec<Py>) -> Vec<Py> {
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let key = row
            .get("id")
            .and_then(Py::as_str)
            .unwrap_or("")
            .to_owned();
        if seen.insert(key) {
            out.push(row);
        }
    }
    out
}

fn declared_ref(resolver: &mut Resolver<'_>, rec: &mut Rec<'_, '_>, reference: &Py) -> R<Py> {
    if reference.is_dict()
        && reference.get("kind").and_then(Py::as_str) == Some("record")
        && let Some(id) = reference.get("id").and_then(Py::as_str)
    {
        let mut out = reference.clone();
        out.set("availability", resolver.of(rec, id)?);
        return Ok(out);
    }
    Ok(reference.clone())
}

fn with_relation(mut resolved: Py, relation: &str) -> Py {
    resolved.set("relation", Py::str(relation));
    resolved
}

fn lower_first(s: &str) -> String {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut out: String = first.to_lowercase().collect();
    out.push_str(chars.as_str());
    out
}

/// `mentis.fluid.inspect._about(r, act)`.
fn about_one(resolver: &mut Resolver<'_>, rec: &mut Rec<'_, '_>, act: &Act) -> R<Py> {
    // Python immediately calls `.get` on a truthy detail. Preserve its row-local
    // AttributeError for malformed legacy acts instead of treating the value as `{}`.
    let _ = act.detail_get("form")?;
    let d = &act.detail;
    let kind = kind_of(rec, act)?;
    let by = crate::resumption::status::alias_text(rec, act.actor.as_deref())?
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Somebody".to_owned());

    let form_id = match d.get("form") {
        Some(Py::Str(f)) if !f.is_empty() => Some(f.as_str()),
        _ => None,
    };
    let form_act = match form_id {
        Some(fid) => rec.act(Some(fid))?.filter(|a| a.is(DECISION_FORM)),
        None => None,
    };
    let questions: Vec<Act> = if let (Some(fid), Some(fa)) = (form_id, &form_act) {
        let mut exps: Vec<Act> = match fa.caused_by.as_deref().filter(|c| !c.is_empty()) {
            Some(parent) => rec
                .children(parent)?
                .into_iter()
                .filter(|a| {
                    a.is("expectation-recorded")
                        && a.detail.get("form").and_then(Py::as_str) == Some(fid)
                })
                .collect(),
            None => Vec::new(),
        };
        exps.sort_by_key(|a| match a.detail.get("index") {
            Some(Py::Int(n)) => n.parse::<i64>().unwrap_or(0),
            _ => 0,
        });
        exps
    } else {
        vec![act.clone()]
    };

    let turn = match form_id {
        Some(fid) => form_post(rec, fid)?,
        None => act.turn.clone(),
    };
    let post_words = if let Some(t) = turn.as_deref().filter(|t| !t.is_empty())
        && let Some(e) = rec.entry(t)?
        && is_post(
            e.family.as_deref(),
            e.def_name.as_deref(),
            link_of(rec, t)?.is_some(),
        ) {
        if erased(&e.body) {
            String::new()
        } else if let Some(now) = rec.presented(t)? {
            mentis_ops::post_search::flow_text(&now.body).unwrap_or_default()
        } else {
            String::new()
        }
    } else {
        String::new()
    };
    let lead = line(Some(&post_words));

    let mut subject: Vec<Py> = Vec::new();
    let mut evidence: Vec<Py> = Vec::new();
    let mut context: Vec<Py> = Vec::new();
    let mut operation: Option<Py> = None;

    if let Some(t) = turn.as_deref().filter(|t| !t.is_empty()) {
        context.push(with_relation(resolver.of(rec, t)?, "where it was asked"));
    }

    let mut material: Vec<String> = Vec::new();
    for q in &questions {
        if let Some(Py::List(mats)) = q.detail.get("material") {
            for m in mats {
                if let Some(ms) = m.as_str()
                    && !material.iter().any(|seen| seen == ms)
                {
                    material.push(ms.to_owned());
                }
            }
        }
    }

    let says = match kind {
        "adoption" => {
            let link = match d.get("adoption_request").and_then(Py::as_str) {
                Some(lid) => rec.entry(lid)?,
                None => None,
            };
            for m in &material {
                subject.push(with_relation(
                    resolver.of(rec, m)?,
                    "the record you would adopt",
                ));
                let basis_refs = {
                    let mut scope = rec.scope();
                    shared(mentis_ops::governance::basis_refs_of(
                        &mut scope, m, BASIS_MAX,
                    ))?
                };
                for b in basis_refs {
                    evidence.push(with_relation(
                        resolver.of(rec, &b)?,
                        "what the record rests on",
                    ));
                }
            }
            if let Some(link) = &link
                && let Some(Py::List(replaces)) = link.body.get("replaces")
            {
                for old in replaces {
                    if let Some(old_id) = old.as_str() {
                        context.push(with_relation(
                            resolver.of(rec, old_id)?,
                            "the record it would replace",
                        ));
                    }
                }
            }
            let named = subject.first();
            let kind_word = named
                .and_then(|n| n.get("kind").and_then(Py::as_str))
                .filter(|s| !s.is_empty())
                .unwrap_or("record");
            let label = named
                .and_then(|n| n.get("label").and_then(Py::as_str))
                .filter(|s| !s.is_empty());
            match label {
                Some(label) => {
                    format!("{by} asks you to adopt this {kind_word}: \u{201c}{label}\u{201d}")
                }
                None => format!("{by} asks you to adopt this {kind_word}."),
            }
        }
        "findings" => {
            let rec_obj = d.get("reconsideration");
            if let Some(Py::List(findings)) = rec_obj.and_then(|r| r.get("findings")) {
                for f in findings {
                    if let Some(fid) = f.as_str() {
                        subject.push(with_relation(
                            resolver.of(rec, fid)?,
                            "a finding to decide",
                        ));
                    }
                }
            }
            if let Some(ot) = rec_obj
                .and_then(|r| r.get("originating_turn"))
                .and_then(Py::as_str)
                .filter(|s| !s.is_empty())
            {
                context.push(with_relation(
                    resolver.of(rec, ot)?,
                    "the work they were found during",
                ));
            }
            let n = subject.len();
            if n == 1 {
                format!("{by} asks what should happen to the one thing found along the way.")
            } else {
                format!("{by} asks what should happen to the {n} things found along the way.")
            }
        }
        "permission" => {
            let asked = form_act.as_ref();
            let fd = asked.map(|a| &a.detail);
            let op = fd.and_then(|f| f.get("operation"));
            let mut op_fields: Vec<(String, Py)> = Vec::new();
            for key in [
                "summary",
                "command",
                "cwd",
                "tool",
                "tool_label",
                "resources",
                "workspace",
                "within",
                "outside",
                "why",
                "agent_says",
            ] {
                if let Some(val) = op.and_then(|o| o.get(key))
                    && !matches!(val, Py::None)
                {
                    op_fields.push((key.to_owned(), val.clone()));
                }
            }
            operation = Some(Py::Dict(op_fields));
            if let Some(run) = fd
                .and_then(|f| f.get("run"))
                .and_then(Py::as_str)
                .filter(|s| !s.is_empty())
            {
                context.push(with_relation(resolver.of(rec, run)?, "the run that asks"));
            }
            if let Some(cb) = asked
                .and_then(|a| a.caused_by.as_deref())
                .filter(|s| !s.is_empty())
                && let Some(req) = rec.act(Some(cb))?
                && let Some(req_turn) = req.turn.as_deref().filter(|s| !s.is_empty())
                && turn.as_deref() != Some(req_turn)
            {
                context.push(with_relation(
                    resolver.of(rec, req_turn)?,
                    "the request this run is working on",
                ));
            }
            match op
                .and_then(|o| o.get("summary"))
                .and_then(Py::as_str)
                .filter(|s| !s.is_empty())
            {
                Some(summary) => format!("{by} asks permission to {}.", lower_first(summary)),
                None => format!("{by} asks permission for an operation."),
            }
        }
        "input" => {
            let sid = d.get("response_set").and_then(Py::as_str);
            let form_ref = with_relation(resolver.response_set(rec, sid)?, "the form to fill in");
            let form_post_id = form_ref.get("post").and_then(Py::as_str).map(str::to_owned);
            let block = form_ref
                .get("block")
                .and_then(Py::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            subject.push(form_ref);
            if form_post_id.is_some() && form_post_id == turn {
                context.clear();
            }
            match block {
                Some(b) => format!("{by} waits for you to fill in the form \u{201c}{b}\u{201d}."),
                None => format!("{by} waits for you to fill in a form."),
            }
        }
        _ => {
            for m in &material {
                subject.push(with_relation(resolver.of(rec, m)?, "what this is about"));
            }
            if let Some(req_id) = form_act
                .as_ref()
                .and_then(|fa| fa.caused_by.as_deref())
                .filter(|s| !s.is_empty())
                && let Some(req) = rec.act(Some(req_id))?
                && let Some(req_turn) = req.turn.as_deref().filter(|s| !s.is_empty())
                && turn.as_deref() != Some(req_turn)
            {
                context.push(with_relation(
                    resolver.of(rec, req_turn)?,
                    "the request this work answers",
                ));
            }
            let n = questions.len();
            let expects = d.get("expects").and_then(Py::as_str);
            if kind == "form" && n > 1 {
                format!("{by} asks you to decide {n} questions.")
            } else if expects == Some("decision") {
                let q_text = d
                    .get("question")
                    .and_then(Py::as_str)
                    .filter(|s| !s.is_empty())
                    .or(lead.as_deref())
                    .unwrap_or("see the asking post");
                format!("{by} asks you to decide: {q_text}")
            } else if expects == Some("clarification")
                && let Some(lead_text) = lead.as_deref()
            {
                format!("{by} asks you: {lead_text}")
            } else {
                let exp_word = expects.filter(|s| !s.is_empty()).unwrap_or("reply");
                match lead.as_deref() {
                    Some(lead_text) => format!("{by} waits on you for a {exp_word}: {lead_text}"),
                    None => format!("{by} waits on you for a {exp_word}."),
                }
            }
        }
    };

    for q in &questions {
        if let Some(Py::List(evs)) = q.detail.get("evidence") {
            for ev in evs {
                if let Some(eid) = ev.as_str() {
                    evidence.push(with_relation(
                        resolver.of(rec, eid)?,
                        "recorded as its evidence",
                    ));
                }
            }
        }
    }

    // Collect words for mention extraction in exact Python order.
    let mut words: Vec<Option<&str>> = vec![
        Some(post_words.as_str()),
        form_act.as_ref().and_then(|fa| fa.because.as_deref()),
    ];
    for q in &questions {
        words.push(q.detail.get("question").and_then(Py::as_str));
        words.push(q.because.as_deref());
        if let Some(Py::List(opts)) = q.detail.get("options") {
            for o in opts {
                if o.is_dict() {
                    words.push(o.get("label").and_then(Py::as_str));
                    words.push(o.get("consequence").and_then(Py::as_str));
                    if let Some(Py::List(findings)) = o.get("findings") {
                        for f in findings {
                            if f.is_dict() {
                                words.push(f.get("label").and_then(Py::as_str));
                                words.push(f.get("why").and_then(Py::as_str));
                            }
                        }
                    }
                }
            }
        }
    }
    let placed: std::collections::HashSet<String> = subject
        .iter()
        .chain(&evidence)
        .chain(&context)
        .filter_map(|x| x.get("id").and_then(Py::as_str).map(str::to_owned))
        .collect();
    let mut referenced: Vec<Py> = Vec::new();
    for id in mentions(&words).into_iter().take(MENTIONS_MAX) {
        if !placed.contains(&id) {
            referenced.push(with_relation(
                resolver.of(rec, &id)?,
                "named in the request's words",
            ));
        }
    }

    let q_ids: Vec<String> = questions.iter().map(|q| q.id.clone()).collect();
    let pres_map = {
        let mut scope = rec.scope();
        shared(mentis_ops::needs_you::presentation_fields_of(&mut scope, &q_ids))?
    };
    let mut question_references: Vec<Py> = Vec::with_capacity(questions.len());
    for q in &questions {
        let mut mapping = pyjson::dict([("expectation", Py::str(&q.id))]);
        if let Some(pres) = pres_map.get(&q.id) {
            for k in ["presentation", "presentation_status", "unheld"] {
                if let Some(val) = pres.get(k) {
                    mapping.set(k, val.clone());
                }
            }
        }
        if let Some(meta) = q.detail.get("presentation").filter(|v| v.is_dict()) {
            let primary = match meta.get("primary") {
                Some(p) => declared_ref(resolver, rec, p)?,
                None => Py::None,
            };
            let supporting = match meta.get("supporting") {
                Some(Py::List(items)) => {
                    let mut list = Vec::with_capacity(items.len());
                    for x in items {
                        list.push(declared_ref(resolver, rec, x)?);
                    }
                    Py::List(list)
                }
                _ => Py::List(Vec::new()),
            };
            mapping.set("primary", primary);
            mapping.set("supporting", supporting);
        }
        question_references.push(mapping);
    }

    let mut out = pyjson::dict([
        ("id", Py::str(&act.id)),
        ("kind", Py::str(kind)),
        ("form", d.get("form").cloned().unwrap_or(Py::None)),
        ("question_references", Py::List(question_references)),
        ("says", Py::Str(says)),
        ("asked_by_name", Py::Str(by)),
        ("subject", Py::List(dedup_by_id(subject))),
        ("evidence", Py::List(dedup_by_id(evidence))),
        ("context", Py::List(dedup_by_id(context))),
        ("referenced", Py::List(dedup_by_id(referenced))),
    ]);
    if let Some(op) = operation {
        out.set("operation", op);
    }
    Ok(out)
}

/// `mentis.fluid.inspect.about(st, ids)["about"]`: each requested act as `_about` reads it, in
/// the order asked.
pub(crate) fn about_rows(
    scope: &mut dyn mentis_record::ReadScope,
    brain_root: &std::path::Path,
    ids: &[String],
) -> R<Vec<Py>> {
    let mut rec = Rec::reading(scope, brain_root);
    let mut acts = Vec::with_capacity(ids.len());
    for id in ids {
        let act = if id.starts_with("opr-") {
            rec.act(Some(id))?
        } else {
            None
        };
        acts.push(act);
    }
    let mut resolver = Resolver::indexed();
    let mut out = Vec::with_capacity(ids.len());
    for (id, act) in ids.iter().zip(acts) {
        match act {
            Some(act) if act.is("expectation-recorded") => {
                match about_one(&mut resolver, &mut rec, &act) {
                    Ok(row) => out.push(row),
                    Err(crate::artifacts::Stop::Forward(why)) => out.push(pyjson::dict([
                        ("id", Py::str(id)),
                        (
                            "error",
                            Py::str(if why == "an act whose `detail` isn't an object" {
                                "what this request is about could not be read (AttributeError)"
                            } else {
                                "what this request is about could not be read (TypeError)"
                            }),
                        ),
                    ])),
                    Err(crate::artifacts::Stop::Write(_)) => out.push(pyjson::dict([
                        ("id", Py::str(id)),
                        (
                            "error",
                            Py::str("what this request is about could not be read (RuntimeError)"),
                        ),
                    ])),
                }
            }
            Some(_) => {
                out.push(pyjson::dict([
                    ("id", Py::str(id)),
                    ("error", Py::str("not a request")),
                ]));
            }
            None => {
                out.push(pyjson::dict([
                    ("id", Py::str(id)),
                    ("error", Py::str("the record holds no such act")),
                ]));
            }
        }
    }
    Ok(out)
}

fn link_of(rec: &mut Rec<'_, '_>, id: &str) -> R<Option<Option<String>>> {
    let mut got = None;
    rec.tx.query(LINK_OF, &[Param::Text(id)], &mut |row| {
        got = Some((text_col(row, 0)?, text_col(row, 1)?));
        Ok(Flow::Stop)
    })?;
    Ok(match got {
        Some((Some(_), relation)) => Some(relation),
        _ => None,
    })
}

/// `_where(turn)`.
fn place(rec: &mut Rec<'_, '_>, turn: &str) -> R<Vec<(&'static str, Py)>> {
    let mut scope = rec.scope();
    let homes = shared(mentis_ops::window::reads::homes_of(&mut scope, &[turn]))?;
    let home = homes.get(turn).cloned();
    let (number, name) = match &home {
        Some(h) => {
            let numbers = shared(mentis_ops::window::reads::numbers_of(
                &mut scope,
                &HashMap::from([(turn.to_owned(), h.clone())]),
            ))?;
            let names = mentis_ops::window::reads::names_of(&mut scope, &[h.as_str()])
                .map_err(|_| crate::artifacts::Stop::Forward("a name this can't read"))?;
            (numbers.get(turn).copied(), names.get(h).cloned())
        }
        None => (None, None),
    };
    Ok(vec![
        ("post", Py::str(turn)),
        ("conversation", Py::opt_str(home.as_deref())),
        ("conversation_name", Py::opt_str(name.as_deref())),
        ("number", number.map_or(Py::None, Py::int)),
    ])
}

/// `_post(entry, type_, label)`.
fn post(rec: &mut Rec<'_, '_>, id: &str, body: &Py, author: Option<&str>, ty: &str, label: Option<String>) -> R<Py> {
    let at = place(rec, id)?;
    if erased(body) {
        return Ok(gone(id, "erased", ty, at));
    }
    let Some(now) = rec.presented(id)? else {
        return fwd("a post that isn't there to present");
    };
    if now.deleted {
        return Ok(gone(id, "deleted", ty, at));
    }
    let words = match mentis_ops::post_search::flow_text(&now.body) {
        Ok(w) => w,
        Err(_) => return fwd("a post body this can't read"),
    };
    let said = line(Some(&words));
    let home = at.iter().any(|(k, v)| *k == "conversation" && v.truthy());
    let mut out = pyjson::dict([
        ("id", Py::str(id)),
        ("type", Py::str(ty)),
        ("label", Py::opt_str(label.or(said).as_deref())),
        ("excerpt", Py::opt_str(excerpt(Some(&words)).as_deref())),
        ("by_name", Py::opt_str(crate::resumption::status::alias_text(rec, author)?.as_deref())),
        ("available", Py::Bool(home)),
        ("state", Py::str("ok")),
        (
            "why",
            if home {
                Py::None
            } else {
                Py::str("This post is in no conversation, so it cannot be opened.")
            },
        ),
        ("opens", if home { Py::str("post") } else { Py::None }),
    ]);
    for (k, v) in at {
        out.set(k, v);
    }
    Ok(out)
}

/// `ladder._said(entry)`.
fn said(body: &Py) -> String {
    if let Some(Py::Str(t)) = body.get("text")
        && !strip(t).is_empty()
    {
        return t.clone();
    }
    if let Py::Dict(fields) = body {
        for (_, v) in fields {
            if let Py::Str(s) = v
                && !strip(s).is_empty()
            {
                return strip(s).to_owned();
            }
        }
    }
    String::new()
}

/// `ladder._name(entry)`.
fn named(body: &Py) -> Option<String> {
    match body.get("name") {
        Some(Py::Str(n)) if !strip(n).is_empty() => Some(n.clone()),
        _ => None,
    }
}

fn ok(id: &str, ty: &str, more: Vec<(&str, Py)>, label: Py, opens: Py) -> Py {
    let mut out = pyjson::dict([("id", Py::str(id)), ("type", Py::str(ty))]);
    for (k, v) in more {
        out.set(k, v);
    }
    out.set("label", label);
    out.set("available", Py::Bool(true));
    out.set("state", Py::str("ok"));
    out.set("why", Py::None);
    out.set("opens", opens);
    out
}

/// `_read(ref)`.
fn read(
    rec: &mut Rec<'_, '_>,
    r: &str,
    preloaded_found: Option<&dyn Fn(&str) -> bool>,
) -> R<Py> {
    if r.starts_with("opr-") {
        return act(rec, r, preloaded_found);
    }
    let Some(e) = rec.entry(r)? else {
        return Ok(gone(r, "missing", "unknown", vec![]));
    };
    if e.family.as_deref() == Some("admission") {
        return file(rec, r);
    }
    let link = link_of(rec, r)?;
    if is_post(e.family.as_deref(), e.def_name.as_deref(), link.is_some()) {
        return post(rec, r, &e.body, e.attributed_to.as_deref(), "post", None);
    }
    if erased(&e.body) {
        return Ok(gone(r, "erased", "unknown", vec![]));
    }
    let kind = Py::opt_str(e.def_name.as_deref());
    if let Some(relation) = link {
        let relation = match relation {
            Some(rel) => rel,
            None => "None".into(),
        };
        return Ok(ok(r, "link", vec![("kind", kind)], Py::Str(format!("a link ({relation})")), Py::None));
    }
    let plain = e.family.as_deref() == Some("entry");
    if plain && e.def_name.as_deref() == Some("conversation") {
        let mut scope = rec.scope();
        let names = mentis_ops::window::reads::names_of(&mut scope, &[r])
            .map_err(|_| crate::artifacts::Stop::Forward("a name this can't read"))?;
        let mut out = ok(r, "conversation", vec![], Py::opt_str(names.get(r).map(String::as_str)), Py::str("conversation"));
        // `conversation` sits after `label` in Python's dict
        if let Py::Dict(fields) = &mut out {
            let at = fields.iter().position(|(k, _)| k == "label").map_or(fields.len(), |i| i + 1);
            fields.insert(at, ("conversation".into(), Py::str(r)));
        }
        return Ok(out);
    }
    if plain && e.def_name.as_deref() == Some("participant") {
        let alias = crate::resumption::status::alias_text(rec, Some(r))?;
        return Ok(ok(r, "participant", vec![], Py::opt_str(alias.as_deref()), Py::None));
    }
    let label = named(&e.body).or_else(|| line(Some(&said(&e.body))));
    let knowing = match e.def_name.as_deref() {
        Some(k) => {
            let mut scope = rec.scope();
            shared(mentis_ops::resolve::knowing_of(&mut scope, k))?
        }
        None => None,
    };
    if knowing.is_some() {
        let status = {
            let mut scope = rec.scope();
            shared(mentis_ops::governance::adoption_status_of(&mut scope, r))?
        };
        let mut out = ok(r, "record", vec![("kind", kind)], Py::opt_str(label.as_deref()), Py::str("record"));
        if let Py::Dict(fields) = &mut out {
            let at = fields.iter().position(|(k, _)| k == "label").map_or(fields.len(), |i| i + 1);
            fields.insert(at, ("status".into(), Py::str(status)));
        }
        return Ok(out);
    }
    let label = match label {
        Some(l) => Py::Str(l),
        None => e.body.get("name").cloned().unwrap_or(Py::None),
    };
    Ok(ok(r, "entry", vec![("kind", kind)], label, Py::None))
}

/// `_file(ref)`: `describe(verify=False)`, and a held text file's opening words.
fn file(rec: &mut Rec<'_, '_>, r: &str) -> R<Py> {
    let e = rec.entry(r)?.ok_or(crate::artifacts::Stop::Forward("a file that vanished"))?;
    let body = &e.body;
    let content_held = body.get("content").and_then(Py::as_str) == Some("held");
    let env = match body.get("envelope") {
        Some(v @ Py::Dict(_)) => v.clone(),
        Some(v) if v.truthy() => return fwd("an envelope that isn't an object"),
        _ => Py::Dict(Vec::new()),
    };
    let name = env.get("claimed_name").cloned().unwrap_or(Py::None);
    let (state, digest) = if !content_held {
        ("not-held", None)
    } else if !rec.links_to(r, "purged")?.is_empty() {
        ("purged", None)
    } else {
        let digest = match body.get("locator").and_then(Py::as_str).and_then(|l| l.strip_prefix("sha256:")) {
            Some(d) if crate::artifacts::is_digest(d) => d.to_owned(),
            _ => return fwd("a held file whose digest this doesn't read"),
        };
        let path = rec.blob_path(&digest);
        (if path.is_file() { "held" } else { "held-but-missing" }, Some((digest, path)))
    };
    let held = state == "held";
    let text = match (held, &digest) {
        (true, Some((_, path))) => excerpt_of(path),
        _ => None,
    };
    Ok(pyjson::dict([
        ("id", Py::str(r)),
        ("type", Py::str("file")),
        ("label", if content_held { name.clone() } else { Py::None }),
        ("excerpt", if held { Py::opt_str(text.as_deref()) } else { Py::None }),
        ("available", Py::Bool(held)),
        ("state", Py::str(if held { "ok" } else { state })),
        ("why", if held { Py::None } else { Py::opt_str(why(state).or(why("unreadable"))) }),
        ("opens", if held { Py::str("file") } else { Py::None }),
        (
            "file",
            if held {
                pyjson::dict([
                    ("state", Py::str(state)),
                    ("name", name),
                    ("size", env.get("size").cloned().unwrap_or(Py::None)),
                    ("claimed_media_type", body.get("payload_type").cloned().unwrap_or(Py::None)),
                ])
            } else {
                Py::None
            },
        ),
    ]))
}

/// `_text_of(a)`: the opening of a held file whose bytes are text.
fn excerpt_of(path: &std::path::Path) -> Option<String> {
    use std::io::Read;
    let mut data = vec![0u8; EXCERPT_BYTES];
    let mut f = std::fs::File::open(path).ok()?;
    let mut n = 0;
    while n < data.len() {
        match f.read(&mut data[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(_) => return None,
        }
    }
    data.truncate(n);
    if data.contains(&0) {
        return None;
    }
    let words = match std::str::from_utf8(&data) {
        Ok(w) => w.to_owned(),
        Err(e) => {
            if e.valid_up_to() < data.len().saturating_sub(3) {
                return None;
            }
            std::str::from_utf8(&data[..e.valid_up_to()]).ok()?.to_owned()
        }
    };
    excerpt(Some(&words))
}

/// `_form_post(form)`.
fn form_post(rec: &mut Rec<'_, '_>, form: &str) -> R<Option<String>> {
    let Some(a) = rec.act(Some(form))? else {
        return Ok(None);
    };
    if let Some(t) = a.turn.filter(|t| !t.is_empty()) {
        return Ok(Some(t));
    }
    let attached: Option<Act> = rec
        .children(form)?
        .into_iter()
        .find(|c| c.is(DECISION_FORM_ATTACHED) && c.turn.as_deref().is_some_and(|t| !t.is_empty()));
    Ok(attached.and_then(|a| a.turn))
}

/// `_act(ref)`.
fn act(
    rec: &mut Rec<'_, '_>,
    r: &str,
    preloaded_found: Option<&dyn Fn(&str) -> bool>,
) -> R<Py> {
    let Some(a) = rec.act(Some(r))? else {
        return Ok(gone(r, "missing", "unknown", vec![]));
    };
    if erased(&a.detail) {
        return Ok(gone(r, "erased", "unknown", vec![]));
    }
    let turn = if a.is("expectation-recorded") {
        match a.detail_get("form")? {
            Some(Py::Str(f)) if !f.is_empty() => form_post(rec, f)?,
            Some(v) if v.truthy() => return fwd("a form that isn't an id"),
            _ => a.turn.clone(),
        }
    } else if a.is(DECISION_FORM) {
        form_post(rec, r)?
    } else {
        a.turn.clone()
    };
    let (ty, words) = if a.is("expectation-recorded") {
        // Python asks `operational(about=ref)` for every expectation encountered, including ids
        // discovered only while walking request words, material, and evidence.
        let found = match preloaded_found {
            Some(found) => found(r),
            None => {
                let mut scope = rec.scope();
                found_ids(&mut scope, &[r.to_owned()])?.contains(r)
            }
        };
        let words = match a.detail_get("question")? {
            Some(Py::Str(q)) => Some(q.clone()),
            Some(v) if v.truthy() => return fwd("a question that isn't text"),
            _ => None,
        };
        (if found { "finding" } else { "request" }, words)
    } else if a.is("execution-started") {
        let alias = crate::resumption::status::alias_text(rec, a.actor.as_deref())?;
        return Ok(pyjson::dict([
            ("id", Py::str(r)),
            ("type", Py::str("run")),
            ("label", Py::Str(format!("{}'s run", alias.as_deref().unwrap_or("None")))),
            ("available", Py::Bool(true)),
            ("state", Py::str("ok")),
            ("opens", Py::None),
            ("why", Py::str("Its activity is under Working.")),
        ]));
    } else if a.is(DECISION_FORM) {
        ("request", None)
    } else {
        return Ok(pyjson::dict([
            ("id", Py::str(r)),
            ("type", Py::str("activity")),
            ("label", Py::Str(format!("a record of activity ({})", a.act.replace('-', " ")))),
            ("available", Py::Bool(true)),
            ("state", Py::str("ok")),
            ("opens", Py::None),
            ("why", Py::str("It has no page of its own to open.")),
        ]));
    };
    if let Some(t) = turn.as_deref().filter(|t| !t.is_empty())
        && let Some(e) = rec.entry(t)?
        && is_post(e.family.as_deref(), e.def_name.as_deref(), link_of(rec, t)?.is_some())
    {
        let label = if ty != "finding" { line(words.as_deref()) } else { None };
        let mut out = post(rec, t, &e.body, e.attributed_to.as_deref(), ty, label)?;
        out.set("id", Py::str(r));
        return Ok(out);
    }
    let label = line(words.as_deref()).or_else(|| line(a.because.as_deref()));
    Ok(pyjson::dict([
        ("id", Py::str(r)),
        ("type", Py::str(ty)),
        ("label", Py::opt_str(label.as_deref())),
        ("available", Py::Bool(false)),
        ("state", Py::str("ok")),
        ("why", Py::str("It is on no post, so there is nothing to open.")),
        ("opens", Py::None),
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_and_excerpts_are_cut_as_python_cuts_them() {
        assert_eq!(line(Some("\n## **Title** here\nmore")), Some("Title here".into()));
        assert_eq!(line(Some("   \n- \n")), None);
        let long = "word ".repeat(200);
        let e = excerpt(Some(&long)).unwrap();
        assert!(e.ends_with('\u{2026}') && e.chars().count() <= EXCERPT + 1);
        assert_eq!(excerpt(Some("  short  ")), Some("short".into()));
    }
}
