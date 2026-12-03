//! `POST /api/conversations/<id>/participants` on the M2 writer: how an owner brings an agent (or
//! anybody) into a Conversation, and the first thing a Python-free new Brain needs before it can
//! ask one.
//!
//! Python's route (`web._routes`, tail `participants`), step for step: a later version of a
//! Conversation is refused; the alias is stripped and given its `@`; `resolve_participant` answers
//! the same durable Participant or opens a first one, refusing a former, ill-formed or reserved
//! name in its own words (answers, not errors); `join` records that they take part, unless a link
//! already says so. With an operation key the whole of it is once per (author, key)
//! (`anchors.keyed`): the refusals too are what a retry is answered with. All of it is one writer
//! job. Without a key, a join refused because the Conversation is in Trash leaves the Participant
//! `resolve_participant` had already committed, as Python's two transactions do.
//!
//! Anything this can't answer as Python would -- a name outside ASCII (Python names the Unicode
//! character), a body value of another type, a Conversation id that is no Conversation, a version
//! line with a superseded link -- writes nothing and is not owned.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use mentis_record::pyjson::{self, Py, dict};
use mentis_record::write::{EntryRecord, Txn, WriteError, Writer, opkeys};
use mentis_record::{Flow, Param};

use crate::artifacts::{R, Rec, Stop, fwd, text_col};
use crate::leases::is_py_space;
use crate::session_grant::{Named, RENAMED, alias_problem, participants, reserved_as};
use crate::turns::{act_at, definition, link_at};

const PARTICIPANTS_ROUTE: &str = "participants";
const PARTICIPANT: &str = "participant";
const CONVERSATION: &str = "conversation";
const PARTICIPATES_IN: &str = "participates-in";
const SUPERSEDES: &str = "supersedes";
const DELETION: &str = "deletion";
const UNATTRIBUTED: &str = "unattributed-local-request";
/// `participant_names.ALLOWED`.
const ALLOWED: &str = "English letters (A-Z, a-z), digits (0-9), hyphen (-) and underscore (_), \
                       starting with a letter";

/// What the request asked, of a body this reads as Python reads it.
#[derive(Clone, Debug)]
pub struct Asked {
    conversation: String,
    /// Stripped, with its `@`.
    alias: String,
    about: String,
    /// The operation key, when the body's `op` is truthy.
    op: Option<Py>,
    author: Option<Py>,
}

/// `None` where Python would read the body its own way.
pub fn asked(conversation: &str, body: &Py) -> Option<Asked> {
    let Py::Dict(_) = body else {
        return None;
    };
    let alias = match body.get("alias") {
        Some(Py::Str(alias)) => alias.as_str(),
        Some(other) if other.truthy() => return None,
        _ => "",
    };
    let alias = alias.trim_matches(is_py_space);
    let alias = if alias.starts_with('@') {
        alias.to_owned()
    } else {
        format!("@{alias}")
    };
    // A name outside ASCII is refused naming the Unicode character, which Python words.
    if !alias.is_ascii() {
        return None;
    }
    let about = match body.get("about") {
        None => String::new(),
        Some(Py::Str(about)) => about.clone(),
        Some(_) => return None,
    };
    Some(Asked {
        conversation: conversation.to_owned(),
        alias,
        about,
        op: body.get("op").filter(|op| op.truthy()).cloned(),
        author: body.get("author").cloned(),
    })
}

/// How the route answered.
#[derive(Clone, Debug, PartialEq)]
pub enum Decision {
    /// 200 with this body: the Participant, a replay of it, or a refusal in Python's words.
    Answered(Py),
    /// 409, `ConversationNotWritable`.
    NotWritable(Py),
    /// Not this door's: nothing was written.
    Forward(&'static str),
}

/// What the job needs from outside the record.
pub struct World<'a> {
    pub now: f64,
    pub new_id: &'a mut dyn FnMut(&str) -> String,
}

/// `_alias_key`, of an ASCII name.
pub(crate) fn alias_key(alias: &str) -> String {
    alias
        .trim_matches(is_py_space)
        .trim_start_matches('@')
        .to_ascii_lowercase()
}

/// A renamed Participant's current alias and former ones (`_participant_aliases` over
/// `versions.lineage`).
fn names(rec: &mut Rec<'_, '_>, root: &str) -> R<(String, Vec<String>)> {
    let mut chain = vec![root.to_owned()];
    loop {
        let from = chain.last().expect("the root").clone();
        let mut newer = None;
        for (link, by) in rec.links_to(&from, SUPERSEDES)? {
            if !rec.links_to(&link, SUPERSEDES)?.is_empty() {
                return fwd("a version line with a superseded link (history's own walk)");
            }
            newer = by;
        }
        match newer {
            Some(next) if !chain.contains(&next) => chain.push(next),
            _ => break,
        }
    }
    let mut versions = Vec::new();
    for id in &chain {
        if let Some(entry) = rec.entry(id)? {
            versions.push(entry);
        }
    }
    if versions.len() > 1
        && versions
            .last()
            .is_some_and(|last| last.def_name.as_deref() == Some(DELETION))
    {
        versions.pop();
    }
    let mut out = Vec::new();
    for version in &versions {
        match version.body.get("alias") {
            Some(Py::Str(alias)) => out.push(alias.clone()),
            _ => return fwd("a Participant version with no text alias"),
        }
    }
    let Some(current) = out.pop() else {
        return fwd("a Participant with no version");
    };
    out.retain(|alias| !alias.is_empty());
    Ok((current, out))
}

/// The renamed Participant whose former alias this is, with its current one.
pub(crate) fn former(
    rec: &mut Rec<'_, '_>,
    all: &[Named],
    alias: &str,
) -> R<Option<(String, String)>> {
    former_for(rec, all, alias, None)
}

/// [`former`], excluding `for_participant` when it is reclaiming its own former alias.
pub(crate) fn former_for(
    rec: &mut Rec<'_, '_>,
    all: &[Named],
    alias: &str,
    for_participant: Option<&str>,
) -> R<Option<(String, String)>> {
    let ids = Py::List(all.iter().map(|p| Py::str(&p.id)).collect()).dumps();
    let mut renamed = std::collections::HashSet::new();
    rec.tx.query(RENAMED, &[Param::Text(&ids)], &mut |row| {
        if let Some(id) = text_col(row, 0)? {
            renamed.insert(id);
        }
        Ok(Flow::Continue)
    })?;
    let key = alias_key(alias);
    for p in all.iter().filter(|p| renamed.contains(&p.id)) {
        if for_participant == Some(p.id.as_str()) {
            continue;
        }
        let (current, before) = names(rec, &p.id)?;
        if !current.is_ascii() || before.iter().any(|a| !a.is_ascii()) {
            return fwd("a renamed Participant whose names Python folds");
        }
        if alias_key(&current) != key && before.iter().any(|a| alias_key(a) == key) {
            return Ok(Some((p.id.clone(), current)));
        }
    }
    Ok(None)
}

/// `repr(text)` of ASCII text, which every name here is: Python's quote and its escapes.
pub(crate) fn repr(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::from(quote);
    for c in text.chars() {
        match c {
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c if c == '\\' || c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if c.is_ascii_control() => out.push_str(&format!("\\x{:02x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

/// `participant_names.alias_problem(alias)`'s words, for an ASCII alias.
fn problem(alias: &str) -> Option<String> {
    if !alias_problem(alias) {
        return None;
    }
    let bare = alias.strip_prefix('@').unwrap_or(alias);
    if bare.is_empty() {
        return Some("a Participant needs a name".into());
    }
    let mut bad: Vec<char> = Vec::new();
    for c in bare.chars() {
        if !(c.is_ascii_alphanumeric() || c == '_' || c == '-') && !bad.contains(&c) {
            bad.push(c);
        }
    }
    let said = if bad.is_empty() {
        "; it does not start with a letter".to_owned()
    } else {
        let mut shown = Vec::new();
        for &c in bad.iter().take(6) {
            shown.push(match c {
                ' ' => "a space".to_owned(),
                '!'..='~' => repr(c.encode_utf8(&mut [0; 4])),
                // a control character has no Unicode name
                c => format!("U+{:04X}", u32::from(c)),
            });
        }
        format!(
            "; it contains {}{}",
            shown.join(", "),
            if bad.len() > 6 { " and more" } else { "" }
        )
    };
    Some(format!(
        "{} is not a name a Participant may take: after the leading @, a name may use only \
         {ALLOWED}{said}",
        repr(alias)
    ))
}

/// `participant_alias_refusal(alias)`: why no Participant may newly take this alias.
fn new_name_refusal(rec: &mut Rec<'_, '_>, all: &[Named], alias: &str) -> R<Option<Py>> {
    new_name_refusal_for(rec, all, alias, None)
}

/// `participant_alias_refusal(alias, for_participant=...)`: shared by participant creation and
/// renaming.
pub(crate) fn new_name_refusal_for(
    rec: &mut Rec<'_, '_>,
    all: &[Named],
    alias: &str,
    for_participant: Option<&str>,
) -> R<Option<Py>> {
    let hit = reserved_as(alias);
    let problem = problem(alias);
    let mut out = if let Some((participant, now)) = former_for(rec, all, alias, for_participant)? {
        dict([
            (
                "error",
                Py::str(format!("{alias} was renamed {now}; address {now} instead")),
            ),
            ("alias", Py::str(alias)),
            ("participant", Py::str(participant)),
            ("renamed_to", Py::str(now)),
        ])
    } else if let Some(problem) = problem {
        dict([
            ("error", Py::str(problem)),
            ("alias", Py::str(alias)),
            ("allowed", Py::str(ALLOWED)),
        ])
    } else if let Some(hit) = hit {
        return Ok(Some(dict([
            (
                "error",
                Py::str(format!(
                    "{} reads as {}, which is a runtime or model name; a Participant may not be \
                     called by one, because a name is a label for somebody and never chooses \
                     where work runs. Choose another name",
                    repr(alias),
                    repr(hit)
                )),
            ),
            ("alias", Py::str(alias)),
            ("reserved", Py::str(hit)),
        ])));
    } else {
        return Ok(None);
    };
    if let Some(hit) = hit {
        out.set("reserved", Py::str(hit));
    }
    Ok(Some(out))
}

/// `refuse_reserved(participant)`: an existing Participant no longer addressed by that name.
fn existing_refusal(participant: &str, alias: &str) -> Option<Py> {
    let hit = reserved_as(alias);
    let rename = format!("/api/participants/{participant}/rename");
    if alias_problem(alias) {
        let mut out = dict([
            (
                "error",
                Py::str(format!(
                    "{} is no longer a name a Participant may be called by: a name may use only \
                     {ALLOWED}. The owner must rename this Participant before it is addressed by \
                     name again",
                    repr(alias)
                )),
            ),
            ("alias", Py::str(alias)),
            ("participant", Py::str(participant)),
            ("allowed", Py::str(ALLOWED)),
        ]);
        if let Some(hit) = hit {
            out.set("reserved", Py::str(hit));
        }
        out.set("rename", Py::str(rename));
        return Some(out);
    }
    let hit = hit?;
    Some(dict([
        (
            "error",
            Py::str(format!(
                "{alias} is named like the runtime or model {}, which a Participant may no \
                 longer be; the owner must rename this Participant before it is addressed again",
                repr(hit)
            )),
        ),
        ("alias", Py::str(alias)),
        ("participant", Py::str(participant)),
        ("reserved", Py::str(hit)),
        ("rename", Py::str(rename)),
    ]))
}

/// What `bring_in` came to.
enum Brought {
    Answer(Py),
    /// `join` was refused; what `resolve_participant` wrote is already written.
    NotWritable(Py),
}

/// The route's `bring_in`.
fn bring_in(rec: &mut Rec<'_, '_>, world: &mut World<'_>, asked: &Asked) -> R<Brought> {
    let all = participants(rec)?;
    let existed = all.iter().find(|p| p.alias == asked.alias);
    let participant = match existed {
        Some(found) => {
            if let Some(refusal) = existing_refusal(&found.id, &found.alias) {
                return Ok(Brought::Answer(refusal));
            }
            found.id.clone()
        }
        None => {
            if let Some(refusal) = new_name_refusal(rec, &all, &asked.alias)? {
                return Ok(Brought::Answer(refusal));
            }
            let Some((version, _)) = definition(rec, PARTICIPANT)? else {
                return fwd("a Brain without the Participant Kind");
            };
            // `Corpus.establish`'s relation, which a Brain names itself; this writes Python's.
            if definition(rec, "establishes")?.is_none() {
                return fwd("a Brain whose establishing relation is Python's");
            }
            let id = (world.new_id)("ent");
            let written_by = Some(UNATTRIBUTED.to_owned());
            rec.tx.append_entry(&EntryRecord {
                id: id.clone(),
                family: "entry".into(),
                def_name: Some(PARTICIPANT.into()),
                def_version: Some(version),
                body: dict([
                    ("alias", Py::str(&asked.alias)),
                    ("about", Py::str(&asked.about)),
                ]),
                attributed_to: "human".into(),
                written_by: written_by.clone(),
                recorded_at: world.now,
                origin: Some("human".into()),
                link_from: None,
                link_to: None,
                link_relation: None,
                link_relation_version: None,
            })?;
            link_at(
                rec,
                world.now,
                &mut *world.new_id,
                &id,
                &id,
                "establishes",
                "created directly",
                "human",
                &written_by,
            )?;
            id
        }
    };
    let joined = rec
        .links_to(&asked.conversation, PARTICIPATES_IN)?
        .iter()
        .any(|(_, from)| from.as_deref() == Some(participant.as_str()));
    if !joined {
        if let Some(refused) = crate::session_work::not_writable(rec, &asked.conversation)? {
            return Ok(Brought::NotWritable(refused.body));
        }
        link_at(
            rec,
            world.now,
            &mut *world.new_id,
            &participant,
            &asked.conversation,
            PARTICIPATES_IN,
            "takes part",
            "human",
            &None,
        )?;
    }
    Ok(Brought::Answer(dict([
        ("participant", Py::str(participant)),
        ("alias", Py::str(&asked.alias)),
        ("created", Py::Bool(existed.is_none())),
    ])))
}

/// `_attributed(body, field, corpus=corpus)`: who the act is by, or the refusal.
pub(crate) fn attributed_field(
    rec: &mut Rec<'_, '_>,
    value: Option<&Py>,
    field: &str,
) -> R<Result<String, Py>> {
    let given = value.cloned().unwrap_or(Py::None);
    if let Py::Str(who) = &given {
        let who = who.trim_matches(is_py_space);
        if !who.is_empty() {
            return Ok(if rec.entry(who)?.is_some() {
                Ok(who.to_owned())
            } else {
                Err(dict([
                    (
                        "error",
                        Py::str(
                            "the record holds nothing by that id, so it cannot say who this act \
                             is by. An attribution it cannot resolve is traceable to nobody.",
                        ),
                    ),
                    ("field", Py::str(field)),
                    ("given", Py::str(who)),
                ]))
            });
        }
    }
    Ok(Err(dict([
        (
            "error",
            Py::str(format!(
                "this writes to the record, so it needs to say who it is by. Name the \
                 Participant in `{field}`: there is no honest default for who did something."
            )),
        ),
        ("field", Py::str(field)),
        ("given", given),
    ])))
}

/// `_attributed(body, "author")`: who the key is by, or the refusal.
fn attributed(rec: &mut Rec<'_, '_>, author: Option<&Py>) -> R<Result<String, Py>> {
    attributed_field(rec, author, "author")
}

/// What an earlier operation under this key came to (`anchors.prior_outcome`).
fn prior(rec: &mut Rec<'_, '_>, by: &str, op: &str, digest: &str) -> R<Option<Py>> {
    let mut found = None;
    let mut odd = false;
    rec.tx.query(
        crate::agent_post::PRIOR_KEY,
        &[Param::Text(by), Param::Text(op)],
        &mut |row| {
            match text_col(row, 1)?.and_then(|raw| pyjson::loads(&raw)) {
                Some(detail) => found = Some((text_col(row, 0)?.unwrap_or_default(), detail)),
                None => odd = true,
            }
            Ok(Flow::Stop)
        },
    )?;
    if odd {
        return fwd("an operation key's record this can't read");
    }
    let Some((first, detail)) = found else {
        return Ok(None);
    };
    if detail.get("digest").and_then(Py::as_str) != Some(digest) {
        return Ok(Some(dict([
            (
                "error",
                Py::str(
                    "this operation key was already used for a different request; nothing was \
                     written. A new occurrence uses a new key",
                ),
            ),
            ("op", Py::str(op)),
            ("first", Py::str(first)),
        ])));
    }
    let Some(mut result @ Py::Dict(_)) = detail.get("result").cloned() else {
        return fwd("an operation key without its result");
    };
    result.set("replayed", Py::Bool(true));
    Ok(Some(result))
}

/// The whole route inside the writer's transaction. A [`Decision`] that is `Err` rolls back.
fn job(
    tx: &mut Txn<'_>,
    root: &std::path::Path,
    asked: &Asked,
    world: &mut World<'_>,
) -> R<Result<Decision, Decision>> {
    let rec = &mut Rec::new(tx, root);
    if let Some(of) = crate::session_work::version_of(rec, &asked.conversation)? {
        return Ok(Err(Decision::Answered(dict([
            (
                "error",
                Py::str(crate::session_work::version_words(&asked.conversation, &of)),
            ),
            ("conversation", Py::str(&asked.conversation)),
            ("version_of", Py::str(of)),
        ]))));
    }
    if asked.alias == "@" {
        return Ok(Err(Decision::Answered(dict([(
            "error",
            Py::str("a participant needs a name"),
        )]))));
    }
    if !rec.entry(&asked.conversation)?.is_some_and(|e| {
        e.family.as_deref() == Some("entry") && e.def_name.as_deref() == Some(CONVERSATION)
    }) {
        return fwd("a participant for something that is no Conversation");
    }
    let Some(op) = &asked.op else {
        return Ok(Ok(match bring_in(rec, world, asked)? {
            Brought::Answer(answer) => Decision::Answered(answer),
            Brought::NotWritable(refused) => Decision::NotWritable(refused),
        }));
    };
    let by = match attributed(rec, asked.author.as_ref())? {
        Ok(by) => by,
        Err(refusal) => return Ok(Err(Decision::Answered(refusal))),
    };
    let op = match op {
        Py::Str(op) if !op.trim_matches(is_py_space).is_empty() && op.chars().count() <= 200 => op,
        _ => {
            return Ok(Err(Decision::Answered(dict([(
                "error",
                Py::str("an operation key is a non-empty string of at most 200 characters"),
            )]))));
        }
    };
    let digest = opkeys::digest(&dict([
        ("route", Py::str(PARTICIPANTS_ROUTE)),
        ("conversation", Py::str(&asked.conversation)),
        ("alias", Py::str(&asked.alias)),
        ("about", Py::str(&asked.about)),
    ]));
    if let Some(answer) = prior(rec, &by, op, &digest)? {
        return Ok(Err(Decision::Answered(answer)));
    }
    let result = match bring_in(rec, world, asked)? {
        Brought::Answer(result) => result,
        // the key's transaction holds all of it, so the refusal leaves nothing
        Brought::NotWritable(refused) => return Ok(Err(Decision::NotWritable(refused))),
    };
    let about = match &result {
        Py::Dict(items) => items
            .iter()
            .filter_map(|(_, v)| v.as_str().filter(|s| s.starts_with("ent-")))
            .take(8)
            .map(Py::str)
            .collect(),
        _ => Vec::new(),
    };
    act_at(
        rec,
        world.now,
        &mut *world.new_id,
        &by,
        opkeys::KEYED,
        None,
        None,
        None,
        Py::None,
        None,
        about,
        dict([
            ("op", Py::str(op)),
            ("digest", Py::str(digest)),
            ("result", result.clone()),
        ]),
    )?;
    Ok(Ok(Decision::Answered(result)))
}

/// One writer job; what a refusal or a forward decided is carried out beside its rollback.
pub fn run(
    writer: &Writer,
    asked: Asked,
    root: PathBuf,
    now: f64,
    mut new_id: Box<dyn FnMut(&str) -> String + Send>,
) -> Result<Decision, WriteError> {
    let rolled_back: Arc<Mutex<Option<Decision>>> = Arc::default();
    let said = rolled_back.clone();
    let ran = writer.run(move |tx| {
        let mut world = World {
            now,
            new_id: &mut *new_id,
        };
        let undone = match job(tx, &root, &asked, &mut world) {
            Ok(Ok(done)) => return Ok(done),
            Ok(Err(refused)) => refused,
            Err(Stop::Forward(why)) => Decision::Forward(why),
            Err(Stop::Write(error)) => return Err(error),
        };
        *said.lock().unwrap_or_else(PoisonError::into_inner) = Some(undone);
        Err(WriteError::Refused {
            detail: "add participant: nothing to write".into(),
        })
    });
    match rolled_back
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()
    {
        Some(decision) => Ok(decision),
        None => ran,
    }
}
