//! The agent organizing write (`summon_participant`) on the M2 writer.
//!
//! Brings a Participant into a Conversation: mints a durable Participant if the alias is new,
//! joins them to the Conversation (`participates-in`), and records the `participant-summoned` act.
//! Authority is checked at the door (`admitted`), and the participant entry/links/act and op key
//! commit in one transaction.

use mentis_record::pyjson::{self, Py};
use mentis_record::write::EntryRecord;

use crate::artifacts::{Grant, R, Rec, fwd, repr};
use crate::leases::{Answer, plain_refusal, structured};
use crate::session_grant::{alias_problem, participants, reserved, reserved_as};
use crate::turns::{CONVERSATION, World, act, admitted, link, who};

fn structured_refusal(
    op: &str,
    boundary: &str,
    msg: String,
    why: String,
    recovery: Vec<String>,
    who: Option<String>,
) -> Answer {
    Answer {
        status: 403,
        body: pyjson::dict([
            ("error", Py::str(msg)),
            ("kind", Py::str("PermissionError")),
            (
                "refusal",
                pyjson::dict([
                    ("op", Py::str(op)),
                    ("boundary", Py::str(boundary)),
                    ("why", Py::str(why)),
                    (
                        "recovery",
                        Py::List(recovery.into_iter().map(Py::str).collect()),
                    ),
                    ("who", who.map_or(Py::None, Py::str)),
                ]),
            ),
        ]),
    }
}

pub(crate) fn summon_participant(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
) -> R<Answer> {
    if !admitted(rec, grant, "summon_participant")? {
        return fwd("summon_participant not admitted by the authority in force");
    }
    let w = who(grant)?;
    let session = grant.scope == crate::session_grant::SESSION_SCOPE;

    let parent: Option<String>;
    let here: Option<String>;
    if session {
        let carried = match crate::session_work::carried(rec, args, "summon_participant", &w.actor)? {
            Ok(c) => c,
            Err(refusal) => return Ok(refusal),
        };
        let Some((c_parent, c_conv)) = carried else {
            return Ok(structured(
                "summon_participant",
                "coordination",
                "summon_participant coordinates work, and a hand-started session coordinates only under a request it recorded; this call names none in `under`".into(),
                vec![
                    "record_request(conversation, text, authorized_by) for the work you were asked to do, then call summon_participant(..., under=<its expectation>)".into(),
                    "contribute(kind=\"proposed-work\", text) to propose the work to the owner instead".into(),
                ],
                Some("the owner, by asking for the work (a recorded request carries `coordinate` for this session)".into()),
            ));
        };
        parent = Some(c_parent);
        here = c_conv;
    } else {
        parent = w.parent;
        here = w.here;
    }

    let alias_arg = match args.get("alias") {
        None | Some(Py::None) => "",
        Some(Py::Str(s)) => s.as_str(),
        Some(_) => return fwd("an alias Python diagnoses"),
    };
    let trimmed_alias = alias_arg.trim_matches(crate::leases::is_py_space);
    if trimmed_alias.is_empty() {
        return Ok(plain_refusal("summoning somebody needs an alias".into()));
    }
    let bare = trimmed_alias.trim_start_matches('@');
    let alias = format!("@{bare}");

    // Look for existing participant case-insensitively
    let all = participants(rec)?;
    let existing = all.iter().find(|p| p.alias.eq_ignore_ascii_case(&alias));

    if let Some(existing_p) = existing {
        if alias_problem(&existing_p.alias) || reserved(&existing_p.alias) {
            return fwd("a reserved participant Python diagnoses");
        }
    } else if let Some(hit) = reserved_as(&alias) {
        let alias_repr = repr(&alias)?;
        let hit_repr = repr(hit)?;
        let msg = format!(
            "{alias_repr} reads as {hit_repr}, which is a runtime or model name; a Participant may not be called by one, because a name is a label for somebody and never chooses where work runs. Choose another name"
        );
        return Ok(plain_refusal(msg));
    } else if alias_problem(&alias) {
        return fwd("an alias problem Python diagnoses");
    }

    // Determine destination conversation
    let destination = match args.get("conversation").and_then(Py::as_str).map(|s| s.trim_matches(crate::leases::is_py_space)).filter(|s| !s.is_empty()) {
        None => {
            if session {
                let Some(h) = here else {
                    return Ok(structured_refusal(
                        "summon_participant",
                        "place",
                        "this session carries no request and so has no Conversation of its own: open one with `open_conversation` and name it".into(),
                        "this session carries no request and so has no Conversation of its own".into(),
                        vec![
                            "open_conversation(name), then name it in `conversation`".into(),
                            "pass `under=<a request you recorded>` to act in its Conversation".into(),
                        ],
                        None,
                    ));
                };
                h
            } else {
                let Some(h) = here else {
                    return fwd("a non-session grant with no Conversation");
                };
                h
            }
        }
        Some(asked) => {
            if Some(asked) == here.as_deref() {
                asked.to_owned()
            } else {
                let asked_repr = repr(asked)?;
                let Some(dest) = rec.entry(asked)? else {
                    return Ok(plain_refusal(format!("{asked_repr} is not a Conversation in this record")));
                };
                if dest.def_name.as_deref() != Some(CONVERSATION) {
                    return Ok(plain_refusal(format!("{asked_repr} is not a Conversation in this record")));
                }
                let mine = if session {
                    rec.of_execution(grant.execution.as_deref().unwrap_or(""))?
                        .into_iter()
                        .filter(|a| a.is("conversation-opened"))
                        .filter_map(|a| a.conversation)
                        .collect::<Vec<_>>()
                } else {
                    rec.children(parent.as_deref().unwrap_or(""))?
                        .into_iter()
                        .filter(|a| a.is("conversation-opened"))
                        .filter_map(|a| a.conversation)
                        .collect::<Vec<_>>()
                };
                if !mine.iter().any(|c| c == asked) {
                    let here_desc = match here.as_deref() {
                        Some(h) => repr(h)?,
                        None => "None".to_owned(),
                    };
                    let msg = format!(
                        "this execution was dispatched into {here_desc} and may act there, or in a Conversation it opened itself under this request. {asked_repr} is neither. Open one, or return the need."
                    );
                    let why = format!("{asked_repr} is not a Conversation this execution was dispatched into or opened itself");
                    return Ok(structured_refusal(
                        "summon_participant",
                        "place",
                        msg,
                        why,
                        vec![
                            "name the Conversation you were dispatched into (or none)".into(),
                            "open_conversation(name) and act there".into(),
                            "return the need in your answer".into(),
                        ],
                        Some("whoever may act in that Conversation, by doing it themselves or handing you work there".into()),
                    ));
                }
                asked.to_owned()
            }
        }
    };

    let (pid, final_alias) = if let Some(existing_p) = existing {
        (existing_p.id.clone(), existing_p.alias.clone())
    } else {
        let about = match args.get("about") {
            None | Some(Py::None) => "",
            Some(Py::Str(about)) => about.as_str(),
            Some(_) => return fwd("a Participant about value Python diagnoses"),
        };
        let Some((version, _)) = crate::turns::definition(rec, "participant")? else {
            return fwd("a Brain without the Participant Kind");
        };
        let new_pid = (world.new_id)("ent");
        rec.tx.append_entry(&EntryRecord {
            id: new_pid.clone(),
            family: "entry".into(),
            def_name: Some("participant".into()),
            def_version: Some(version),
            body: pyjson::dict([
                ("alias", Py::str(&alias)),
                ("about", Py::str(about)),
            ]),
            attributed_to: w.actor.clone(),
            written_by: w.wrote.clone(),
            recorded_at: world.now,
            origin: Some("human".into()),
            link_from: None,
            link_to: None,
            link_relation: None,
            link_relation_version: None,
        })?;
        link(
            rec,
            world,
            &new_pid,
            &new_pid,
            "establishes",
            "created directly",
            &w.actor,
            &w.wrote,
        )?;
        (new_pid, alias)
    };

    link(
        rec,
        world,
        &pid,
        &destination,
        "participates-in",
        "takes part",
        &w.actor,
        &w.wrote,
    )?;

    act(
        rec,
        world,
        &w.actor,
        "participant-summoned",
        Some(&destination),
        None,
        Some((&grant.execution, &grant.runtime)),
        Py::None,
        parent.as_deref(),
        vec![Py::str(&pid)],
        pyjson::dict([("found", Py::Bool(existing.is_some()))]),
    )?;

    Ok(Answer {
        status: 200,
        body: pyjson::dict([
            ("ok", Py::Bool(true)),
            ("participant", Py::str(&pid)),
            ("alias", Py::str(&final_alias)),
            ("conversation", Py::str(&destination)),
            ("already_existed", Py::Bool(existing.is_some())),
        ]),
    })
}
