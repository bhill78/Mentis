//! The conversation interaction operations (`anchor`, `react`) on the M2 writer.
//!
//! An Anchor names an exact place in a Turn (version or text-range) and asserts nothing.
//! A Reaction attaches a token to an anchor, optionally superseding an earlier reaction.
//! Both are keyed on the M2 writer, check authority and `_where` caller boundaries,
//! and commit in one transaction.

use mentis_record::pyjson::{self, Py};
use mentis_record::write::EntryRecord;
use mentis_record::{Flow, Param, Value};

use crate::artifacts::{Entry, Grant, R, Rec, fwd, repr};
use crate::leases::{Answer, is_py_space, plain_refusal, structured_with_message};
use crate::session_grant::SESSION_SCOPE;
use crate::turns::{
    CONVERSATION, CONTRIBUTION, SUPERSEDES, Who, World, act, admitted, definition, link, links_from, rendering, who,
};

const REACTION_CHANGES: &str =
    "SELECT about FROM operational WHERE actor = ?1 AND act = 'reaction-changed' ORDER BY seq";

pub const STATEMENTS: [&str; 1] = [REACTION_CHANGES];

fn py_dict_eq(a: &Py, b: &Py) -> bool {
    match (a, b) {
        (Py::Dict(da), Py::Dict(db)) => {
            if da.len() != db.len() {
                return false;
            }
            for (k, v) in da {
                match b.get(k) {
                    Some(bv) if py_dict_eq(v, bv) => continue,
                    _ => return false,
                }
            }
            true
        }
        (Py::List(la), Py::List(lb)) => {
            la.len() == lb.len() && la.iter().zip(lb).all(|(x, y)| py_dict_eq(x, y))
        }
        _ => a == b,
    }
}

pub(crate) fn anchor(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
) -> R<Answer> {
    if !admitted(rec, grant, "anchor")? {
        return fwd("anchor not admitted by the authority in force");
    }
    let w = who(grant)?;
    let session = grant.scope == SESSION_SCOPE;

    let Some(vid) = args.get("version").and_then(Py::as_str) else {
        return Ok(plain_refusal("the record holds no such Turn version".into()));
    };
    if vid.is_empty() {
        return Ok(plain_refusal("the record holds no such Turn version".into()));
    }

    let Some(ver) = rec.entry(vid)? else {
        return Ok(plain_refusal("the record holds no such Turn version".into()));
    };
    if ver.family.as_deref() != Some("entry") {
        return Ok(plain_refusal("the record holds no such Turn version".into()));
    }
    if ver.def_name.as_deref() != Some("contribution") {
        return Ok(plain_refusal(format!("{vid} is not a contribution")));
    }

    // Find Turn root by walking backward along SUPERSEDES links.
    let mut root = vid.to_owned();
    let mut seen = vec![root.clone()];
    loop {
        let mut older = None;
        for (_, to) in links_from(rec, &root, SUPERSEDES)? {
            older = Some(to);
        }
        match older {
            Some(o) if !seen.contains(&o) => {
                seen.push(o.clone());
                root = o;
            }
            _ => break,
        }
    }

    // Check if Turn root or vid is deleted:
    if let Some(now_root) = rec.presented(&root)? {
        if now_root.deleted {
            if vid != root {
                return Ok(plain_refusal(
                    "that is an earlier version of an item that was later deleted. The item has no current standing or effect, and nothing is written onto any version of it; if its content is wanted again, write it again as new material".into(),
                ));
            } else {
                return Ok(plain_refusal("the item this link or act names was deleted".into()));
            }
        }
    }

    let Some(typ) = args.get("type").and_then(Py::as_str) else {
        return Ok(plain_refusal("an anchor's type is 'version' or 'text-range'".into()));
    };

    if typ == "region" || typ == "artifact" {
        return Ok(plain_refusal(format!(
            "a '{typ}' anchor is reserved and not offered yet; this slice anchors a whole version or a range of text"
        )));
    }

    let sel: Py;
    let excerpt_val: Py;
    let mut utf16_val: Option<Py> = None;
    let mut raw_excerpt: Option<String> = None;

    if typ == "version" {
        sel = pyjson::dict([
            ("type", Py::str("version")),
            ("version", Py::str(vid)),
        ]);
        excerpt_val = Py::None;
    } else if typ == "text-range" {
        let parts = match ver.body.get("parts") {
            Some(Py::List(p)) => p,
            _ => &[][..],
        };
        let Some(part_idx) = (match args.get("part") {
            Some(Py::Int(i)) => i.parse::<i64>().ok(),
            _ => None,
        }) else {
            return Ok(plain_refusal("that version has no such part".into()));
        };
        if part_idx < 0 || (part_idx as usize) >= parts.len() {
            return Ok(plain_refusal("that version has no such part".into()));
        }
        let part = &parts[part_idx as usize];
        if part.get("type").and_then(Py::as_str) != Some("text") {
            return Ok(plain_refusal(
                "only a text part can be anchored by range in this slice".into(),
            ));
        }
        let text = part.get("text").and_then(Py::as_str).unwrap_or("");

        let start_raw = match args.get("start") {
            Some(Py::Int(i)) => i.parse::<i64>().ok(),
            _ => None,
        };
        let end_raw = match args.get("end") {
            Some(Py::Int(i)) => i.parse::<i64>().ok(),
            _ => None,
        };
        let (Some(start_num), Some(end_num)) = (start_raw, end_raw) else {
            return Ok(plain_refusal("start and end are integers".into()));
        };

        let unit = match args.get("unit") {
            Some(Py::Str(u)) => u.as_str(),
            _ => return Ok(plain_refusal("unit is 'codepoint', or 'utf16' as a browser counts".into())),
        };
        if unit != "codepoint" && unit != "utf16" {
            return Ok(plain_refusal("unit is 'codepoint', or 'utf16' as a browser counts".into()));
        }

        let (start, end) = if unit == "utf16" {
            let s = match utf16_to_codepoint(text, start_num) {
                Ok(s) => s,
                Err(e) => return Ok(plain_refusal(e)),
            };
            let e = match utf16_to_codepoint(text, end_num) {
                Ok(e) => e,
                Err(e) => return Ok(plain_refusal(e)),
            };
            (s, e)
        } else {
            if start_num < 0 || end_num < 0 {
                return Ok(plain_refusal(
                    "the range is not inside this one text part (a range is non-empty and may not cross parts)".into(),
                ));
            }
            (start_num as usize, end_num as usize)
        };

        let total_chars = text.chars().count();
        if start >= end || end > total_chars {
            return Ok(plain_refusal(
                "the range is not inside this one text part (a range is non-empty and may not cross parts)".into(),
            ));
        }

        if !check_grapheme_boundaries(text, start, end)? {
            return Ok(plain_refusal(
                "the range edge splits a user-perceived character".into(),
            ));
        }

        let excerpt: String = text.chars().skip(start).take(end - start).collect();
        if let Some(expected) = args.get("expected_excerpt").and_then(Py::as_str) {
            if expected != excerpt {
                return Ok(plain_refusal(
                    "the excerpt you saw does not match the stored text at that range; nothing was anchored".into(),
                ));
            }
        }

        let u_start = codepoint_to_utf16(text, start);
        let u_end = codepoint_to_utf16(text, end);
        utf16_val = Some(pyjson::dict([
            ("start", Py::int(u_start)),
            ("end", Py::int(u_end)),
        ]));

        sel = pyjson::dict([
            ("type", Py::str("text-range")),
            ("version", Py::str(vid)),
            ("part", Py::int(part_idx)),
            ("start", Py::int(start)),
            ("end", Py::int(end)),
            ("unit", Py::str("codepoint")),
        ]);
        excerpt_val = Py::str(&excerpt);
        raw_excerpt = Some(excerpt);
    } else {
        return Ok(plain_refusal("an anchor's type is 'version' or 'text-range'".into()));
    }

    let conv = links_from(rec, &root, "in-conversation")?
        .into_iter()
        .next()
        .map(|(_, to)| to);

    if let Err(refusal) = check_where(rec, grant, conv.as_deref(), session, &w, "anchor")? {
        return Ok(refusal);
    }

    let mut existing_aid: Option<String> = None;
    let mut existing_entry: Option<Entry> = None;
    for (_, from_aid) in rec.links_to(&root, "anchors-in")? {
        if let Some(aid) = from_aid {
            if let Some(a_entry) = rec.entry(&aid)? {
                if a_entry.body.get("selector").map_or(false, |s| py_dict_eq(s, &sel)) {
                    existing_aid = Some(aid);
                    existing_entry = Some(a_entry);
                    break;
                }
            }
        }
    }

    let aid: String;
    let created: bool;
    let aid_by: String;
    let aid_at: f64;

    if let Some(eaid) = existing_aid {
        aid = eaid;
        created = false;
        let ee = existing_entry.unwrap();
        aid_by = ee.attributed_to.unwrap_or_else(|| w.actor.clone());
        aid_at = ee.recorded_at;
    } else {
        aid = (world.new_id)("ent");
        created = true;
        aid_by = w.actor.clone();
        aid_at = world.now;

        let version = definition(rec, "anchor")?.map(|(v, _)| v).unwrap_or(1);
        rec.tx.append_entry(&EntryRecord {
            id: aid.clone(),
            family: "entry".into(),
            def_name: Some("anchor".into()),
            def_version: Some(version),
            body: pyjson::dict([("selector", sel.clone())]),
            attributed_to: w.actor.clone(),
            written_by: w.wrote.clone(),
            recorded_at: world.now,
            origin: None,
            link_from: None,
            link_to: None,
            link_relation: None,
            link_relation_version: None,
        })?;

        link(
            rec,
            world,
            &aid,
            &root,
            "anchors-in",
            "anchored",
            &w.actor,
            &w.wrote,
        )?;

        let run = grant.execution.as_ref().map(|_| (&grant.execution, &grant.runtime));
        act(
            rec,
            world,
            &w.actor,
            "anchor-created",
            conv.as_deref(),
            Some(&root),
            run,
            Py::None,
            w.parent.as_deref(),
            vec![Py::str(&aid), Py::str(vid)],
            pyjson::dict([]),
        )?;
    }

    let root_entry = rec.entry(&root)?;
    let author_val = match &root_entry {
        Some(e) => e.attributed_to.as_deref().map_or(Py::None, Py::str),
        None => Py::None,
    };
    let current_version = rec.presented(&root)?
        .map(|n| n.current)
        .unwrap_or_else(|| root.clone());
    let version_is_current = current_version == vid;

    let mut out = pyjson::dict([
        ("ok", Py::Bool(true)),
        ("anchor", Py::str(&aid)),
        ("created", Py::Bool(created)),
        ("turn", Py::str(&root)),
        ("conversation", conv.map_or(Py::None, Py::str)),
        ("selector", sel),
        ("by", Py::str(&aid_by)),
        ("at", Py::Float(aid_at)),
        ("author", author_val),
        ("deleted", Py::Bool(false)),
        ("version_is_current", Py::Bool(version_is_current)),
        ("current_version", Py::str(&current_version)),
        ("excerpt", excerpt_val),
    ]);

    if let Some(u) = utf16_val {
        out.set("utf16", u);
    }

    if let Some(excerpt) = raw_excerpt {
        if !version_is_current {
            let whole_words = rec.presented_flow_text(&root)?.unwrap_or_default();
            let occurrences = whole_words.matches(&excerpt).count();
            out.set(
                "likeness_in_current",
                pyjson::dict([
                    ("occurrences", Py::int(occurrences)),
                    ("is_identity", Py::Bool(false)),
                ]),
            );
        }
    }

    Ok(Answer {
        status: 200,
        body: out,
    })
}

pub(crate) fn react(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
) -> R<Answer> {
    if !admitted(rec, grant, "react")? {
        return fwd("react not admitted by the authority in force");
    }
    let w = who(grant)?;
    let session = grant.scope == SESSION_SCOPE;

    let Some(aid) = args.get("anchor").and_then(Py::as_str) else {
        return Ok(plain_refusal("the record holds no such anchor".into()));
    };
    if aid.is_empty() {
        return Ok(plain_refusal("the record holds no such anchor".into()));
    }

    let Some(anchor_entry) = rec.entry(aid)? else {
        return Ok(plain_refusal("the record holds no such anchor".into()));
    };
    if anchor_entry.family.as_deref() != Some("entry") {
        return Ok(plain_refusal("the record holds no such anchor".into()));
    }
    if anchor_entry.def_name.as_deref() != Some("anchor") {
        return Ok(plain_refusal(format!("{aid} is not an anchor")));
    }

    let root_links = links_from(rec, aid, "anchors-in")?;
    let Some((_, root)) = root_links.into_iter().next() else {
        return Ok(plain_refusal("that anchor is in no Turn".into()));
    };

    let conv = links_from(rec, &root, "in-conversation")?
        .into_iter()
        .next()
        .map(|(_, to)| to);

    if let Err(refusal) = check_where(rec, grant, conv.as_deref(), session, &w, "react")? {
        return Ok(refusal);
    }

    if let Some(now_root) = rec.presented(&root)? {
        if now_root.deleted {
            return Ok(plain_refusal("the item this link or act names was deleted".into()));
        }
    }

    let Some(tok_str) = args.get("token").and_then(Py::as_str) else {
        return Ok(plain_refusal("a reaction carries the token its actor chose".into()));
    };
    let token = tok_str.trim_matches(is_py_space);
    if token.is_empty() {
        return Ok(plain_refusal("a reaction carries the token its actor chose".into()));
    }
    if token.chars().count() > 32 || token.contains('\n') {
        return Ok(plain_refusal(
            "a reaction is a token of at most 32 characters on one line; to say something, reply".into(),
        ));
    }

    let changes = match args.get("changes") {
        Some(Py::Str(c)) if !c.trim_matches(is_py_space).is_empty() => Some(c.trim_matches(is_py_space)),
        _ => None,
    };

    if let Some(ch) = changes {
        let Some(old) = rec.entry(ch)? else {
            return Ok(plain_refusal("the record holds no such reaction".into()));
        };
        if old.family.as_deref() != Some("entry") {
            return Ok(plain_refusal("the record holds no such reaction".into()));
        }
        if old.def_name.as_deref() != Some("reaction") {
            return Ok(plain_refusal(format!("{ch} is not a reaction")));
        }

        if old.body.get("about").and_then(Py::as_str) != Some(aid) {
            return Ok(plain_refusal(
                "a change names an earlier reaction on THIS anchor".into(),
            ));
        }

        let occurrences = links_from(rec, ch, "reacts-to")?;
        if !occurrences.iter().any(|(_, to)| to == aid) {
            return Ok(plain_refusal(
                "a change names an earlier reaction made on THIS anchor; that entry is material of the reaction Kind that reacts to nothing (a generic revision or entry), not a reaction occurrence".into(),
            ));
        }

        if old.attributed_to.as_deref() != Some(&w.actor) {
            return Ok(plain_refusal(
                "only the actor who reacted can change that reaction".into(),
            ));
        }

        let changes_map = reaction_changes(rec, &w.actor)?;
        if changes_map.contains_key(ch) {
            return Ok(plain_refusal(
                "that reaction was already changed or withdrawn; change the current one".into(),
            ));
        }

        if let Some(now_ch) = rec.presented(ch)? {
            if now_ch.deleted {
                return Ok(plain_refusal(
                    "that reaction was already changed or withdrawn; change the current one".into(),
                ));
            }
        }
    }

    let rid = (world.new_id)("ent");
    let version = definition(rec, "reaction")?.map(|(v, _)| v).unwrap_or(1);
    rec.tx.append_entry(&EntryRecord {
        id: rid.clone(),
        family: "entry".into(),
        def_name: Some("reaction".into()),
        def_version: Some(version),
        body: pyjson::dict([
            ("about", Py::str(aid)),
            ("token", Py::str(token)),
        ]),
        attributed_to: w.actor.clone(),
        written_by: w.wrote.clone(),
        recorded_at: world.now,
        origin: None,
        link_from: None,
        link_to: None,
        link_relation: None,
        link_relation_version: None,
    })?;

    link(
        rec,
        world,
        &rid,
        aid,
        "reacts-to",
        "reacted",
        &w.actor,
        &w.wrote,
    )?;

    let because_str = match args.get("because") {
        Some(Py::Str(b)) if !b.is_empty() => Some(b.as_str()),
        _ => None,
    };

    if let Some(ch) = changes {
        link(
            rec,
            world,
            &rid,
            ch,
            SUPERSEDES,
            because_str.unwrap_or("changed reaction"),
            &w.actor,
            &w.wrote,
        )?;
    }

    let act_name = if changes.is_some() {
        "reaction-changed"
    } else {
        "reaction-recorded"
    };

    let mut about = vec![Py::str(&rid), Py::str(aid)];
    if let Some(ch) = changes {
        about.push(Py::str(ch));
    }

    let run = grant.execution.as_ref().map(|_| (&grant.execution, &grant.runtime));
    act(
        rec,
        world,
        &w.actor,
        act_name,
        conv.as_deref(),
        Some(&root),
        run,
        because_str.map_or(Py::None, Py::str),
        w.parent.as_deref(),
        about,
        pyjson::dict([]),
    )?;

    let mut out = pyjson::dict([
        ("ok", Py::Bool(true)),
        ("reaction", Py::str(&rid)),
        ("anchor", Py::str(aid)),
        ("token", Py::str(token)),
    ]);
    if let Some(ch) = changes {
        out.set("changes", Py::str(ch));
    }

    Ok(Answer {
        status: 200,
        body: out,
    })
}

pub(crate) fn deep_dive(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
) -> R<Answer> {
    if !admitted(rec, grant, "deep_dive")? {
        return fwd("deep_dive not admitted by the authority in force");
    }
    let w = who(grant)?;
    let session = grant.scope == SESSION_SCOPE;

    let Some(aid) = args.get("anchor").and_then(Py::as_str) else {
        return Ok(plain_refusal("the record holds no such anchor".into()));
    };
    if aid.is_empty() {
        return Ok(plain_refusal("the record holds no such anchor".into()));
    }

    let Some(anchor_entry) = rec.entry(aid)? else {
        return Ok(plain_refusal("the record holds no such anchor".into()));
    };
    if anchor_entry.family.as_deref() != Some("entry") {
        return Ok(plain_refusal("the record holds no such anchor".into()));
    }
    if anchor_entry.def_name.as_deref() != Some("anchor") {
        return Ok(plain_refusal(format!("{aid} is not an anchor")));
    }

    let root_links = links_from(rec, aid, "anchors-in")?;
    let Some((_, root)) = root_links.into_iter().next() else {
        return Ok(plain_refusal("that anchor is in no Turn".into()));
    };

    let parent = links_from(rec, &root, "in-conversation")?
        .into_iter()
        .next()
        .map(|(_, to)| to);

    if let Err(refusal) = check_where(rec, grant, parent.as_deref(), session, &w, "deep_dive")? {
        return Ok(refusal);
    }

    if let Some(now_root) = rec.presented(&root)? {
        if now_root.deleted {
            return Ok(plain_refusal("the item this link or act names was deleted".into()));
        }
    }

    let Some(why_raw) = args.get("why").and_then(Py::as_str) else {
        return Ok(plain_refusal("a deep dive says why separate exploration is being opened".into()));
    };
    let why = why_raw.trim_matches(is_py_space);
    if why.is_empty() {
        return Ok(plain_refusal("a deep dive says why separate exploration is being opened".into()));
    }

    let custom_name = args
        .get("name")
        .and_then(Py::as_str)
        .map(|s| s.trim_matches(is_py_space))
        .filter(|s| !s.is_empty());
    let name = match custom_name {
        Some(n) => n.to_string(),
        None => {
            let char_count = why.chars().count();
            if char_count <= 60 {
                format!("Deep dive: {why}")
            } else {
                let prefix: String = why.chars().take(59).collect();
                format!("Deep dive: {prefix}\u{2026}")
            }
        }
    };

    let Some((conv_version, _)) = definition(rec, CONVERSATION)? else {
        return fwd("a Brain without the Conversation Kind");
    };

    let child = (world.new_id)("ent");
    rec.tx.append_entry(&EntryRecord {
        id: child.clone(),
        family: "entry".into(),
        def_name: Some(CONVERSATION.into()),
        def_version: Some(conv_version),
        body: pyjson::dict([
            ("name", Py::str(&name)),
            ("about", Py::str(why)),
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
        &child,
        &child,
        "establishes",
        "created directly",
        &w.actor,
        &w.wrote,
    )?;

    link(
        rec,
        world,
        &w.actor,
        &child,
        "participates-in",
        "takes part",
        &w.actor,
        &w.wrote,
    )?;

    link(
        rec,
        world,
        &child,
        aid,
        "opened-from",
        why,
        &w.actor,
        &w.wrote,
    )?;

    let Some((contrib_version, _)) = definition(rec, CONTRIBUTION)? else {
        return fwd("a Brain without the Contribution Kind");
    };

    let opening = (world.new_id)("ent");
    let parts = vec![
        pyjson::dict([
            ("type", Py::str("anchor")),
            ("ref", Py::str(aid)),
        ]),
        pyjson::dict([
            ("type", Py::str("text")),
            ("text", Py::str(why)),
        ]),
    ];

    rec.tx.append_entry(&EntryRecord {
        id: opening.clone(),
        family: "entry".into(),
        def_name: Some(CONTRIBUTION.into()),
        def_version: Some(contrib_version),
        body: pyjson::dict([
            ("parts", Py::List(parts)),
            ("addressed_to", Py::List(Vec::new())),
        ]),
        attributed_to: w.actor.clone(),
        written_by: w.wrote.clone(),
        recorded_at: world.now,
        origin: None,
        link_from: None,
        link_to: None,
        link_relation: None,
        link_relation_version: None,
    })?;

    link(
        rec,
        world,
        &opening,
        &child,
        "in-conversation",
        "said here",
        &w.actor,
        &w.wrote,
    )?;

    let parent_py = parent.as_deref().map(Py::str).unwrap_or(Py::None);
    act(
        rec,
        world,
        &w.actor,
        "conversation-opened",
        Some(&child),
        Some(&opening),
        Some((&grant.execution, &grant.runtime)),
        Py::str(why),
        w.parent.as_deref(),
        vec![parent_py.clone(), Py::str(aid)],
        pyjson::dict([
            ("opened_from", Py::str(aid)),
            ("parent", parent_py.clone()),
        ]),
    )?;

    act(
        rec,
        world,
        &w.actor,
        "turn-said",
        Some(&child),
        Some(&opening),
        Some((&grant.execution, &None)),
        Py::str("the reason this deep dive was opened"),
        w.parent.as_deref(),
        Vec::new(),
        Py::Dict(Vec::new()),
    )?;

    let rendering = rendering(rec, world, why)?;

    Ok(Answer {
        status: 200,
        body: pyjson::dict([
            ("ok", Py::Bool(true)),
            ("conversation", Py::str(&child)),
            ("opening_turn", Py::str(&opening)),
            ("anchor", Py::str(aid)),
            ("parent", parent_py),
            ("name", Py::str(&name)),
            ("note", Py::str(
                "a fresh Conversation: nothing of the one the anchor is in was carried into it. Its origin is the anchor and your reason.",
            )),
            ("rendering", rendering),
        ]),
    })
}

fn reaction_changes(rec: &mut Rec<'_, '_>, actor: &str) -> R<std::collections::HashMap<String, String>> {
    let mut out = std::collections::HashMap::new();
    rec.tx.query(REACTION_CHANGES, &[Param::Text(actor)], &mut |row| {
        if let Some(Py::List(about)) = match row.value(0)? {
            Value::Null => None,
            v => v.text().and_then(pyjson::loads),
        } {
            if about.len() >= 3 {
                if let (Some(new_id), Some(old_id)) = (about[0].as_str(), about[2].as_str()) {
                    out.insert(old_id.to_owned(), new_id.to_owned());
                }
            }
        }
        Ok(Flow::Continue)
    })?;
    Ok(out)
}

fn utf16_to_codepoint(text: &str, offset: i64) -> Result<usize, String> {
    if offset < 0 {
        return Err("a UTF-16 offset is not negative".into());
    }
    let offset = offset as usize;
    let mut units = 0;
    for (i, ch) in text.chars().enumerate() {
        if units == offset {
            return Ok(i);
        }
        units += ch.len_utf16();
        if units > offset {
            return Err(format!(
                "UTF-16 offset {offset} falls inside a surrogate pair (code point {i})"
            ));
        }
    }
    if units == offset {
        return Ok(text.chars().count());
    }
    Err(format!("UTF-16 offset {offset} is past the end of the text"))
}

fn codepoint_to_utf16(text: &str, offset: usize) -> usize {
    text.chars().take(offset).map(|c| c.len_utf16()).sum()
}

fn check_grapheme_boundaries(text: &str, start: usize, end: usize) -> R<bool> {
    if text.is_ascii() {
        let bytes = text.as_bytes();
        for &edge in &[start, end] {
            if edge > 0 && edge < bytes.len() && bytes[edge - 1] == b'\r' && bytes[edge] == b'\n' {
                return Ok(false);
            }
        }
        return Ok(true);
    }
    let chars: Vec<char> = text.chars().collect();
    for &edge in &[start, end] {
        if edge > 0 && edge < chars.len() {
            let prev = chars[edge - 1];
            let next = chars[edge];
            if prev == '\r' && next == '\n' {
                return Ok(false);
            }
            if unicode_normalization::char::is_combining_mark(next) {
                return Ok(false);
            }
            if prev == '\u{200D}' || next == '\u{200D}' {
                return Ok(false);
            }
            if ('\u{1F3FB}'..='\u{1F3FF}').contains(&next) {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

pub(crate) fn check_where(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    conv: Option<&str>,
    session: bool,
    w: &Who,
    op: &'static str,
) -> R<Result<(), Answer>> {
    let Some(asked) = conv else {
        return Ok(Ok(()));
    };
    if let Some(here) = w.here.as_deref() {
        if asked == here {
            return Ok(Ok(()));
        }
    }
    let Some(dest) = rec.entry(asked)? else {
        let repr_asked = repr(asked)?;
        return Ok(Err(plain_refusal(format!("{repr_asked} is not a Conversation in this record"))));
    };
    if dest.def_name.as_deref() != Some(CONVERSATION) {
        let repr_asked = repr(asked)?;
        return Ok(Err(plain_refusal(format!("{repr_asked} is not a Conversation in this record"))));
    }

    let mine = if session {
        rec.of_execution(grant.execution.as_deref().unwrap_or(""))?
            .into_iter()
            .filter(|a| a.is("conversation-opened"))
            .filter_map(|a| a.conversation)
            .collect::<Vec<_>>()
    } else {
        rec.children(w.parent.as_deref().unwrap_or(""))?
            .into_iter()
            .filter(|a| a.is("conversation-opened"))
            .filter_map(|a| a.conversation)
            .collect::<Vec<_>>()
    };

    if mine.iter().any(|c| c == asked) {
        return Ok(Ok(()));
    }

    let here_desc = match w.here.as_deref() {
        Some(h) => repr(h)?,
        None => "None".to_owned(),
    };
    let repr_asked = repr(asked)?;
    let why = format!("{repr_asked} is not a Conversation this execution was dispatched into or opened itself");
    let message = format!(
        "this execution was dispatched into {here_desc} and may act there, or in a Conversation it opened itself under this request. {repr_asked} is neither. Open one, or return the need."
    );
    Ok(Err(structured_with_message(
        op,
        "place",
        why,
        vec![
            "name the Conversation you were dispatched into (or none)".to_owned(),
            "open_conversation(name) and act there".to_owned(),
            "return the need in your answer".to_owned(),
        ],
        Some("whoever may act in that Conversation, by doing it themselves or handing you work there".to_owned()),
        message,
    )))
}
