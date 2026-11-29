//! `conversation/erasure.py`'s `Guard`, the `Store.write_guard` every append asks inside its
//! transaction: nothing is added to a Conversation in Trash except what Trash allows, and nothing
//! at all to a deleted one but its own deletion's bookkeeping. Constants and walk rule for rule.

use std::collections::{BTreeSet, HashMap};

use rusqlite::Connection;

use super::{WriteError, sql};
use crate::pyjson::{self, Py};

const STATE_ACTS: [(&str, &str); 5] = [
    ("conversation-archived", "archived"),
    ("conversation-unarchived", "active"),
    ("conversation-trashed", "trashed"),
    ("conversation-restored", "active"),
    ("conversation-deleted", "deleted"),
];

const OCCURRENCE_KINDS: [&str; 10] = [
    "anchor",
    "reaction",
    "response-set",
    "answer",
    "marked-ready",
    "own-words",
    "interpretation",
    "interpretation-reply",
    "timer-mark",
    "deletion",
];
const VERSION_RELATIONS: [&str; 2] = ["supersedes", "proposes-to-supersede"];
const HANGS_FROM: [&str; 6] = [
    "in-conversation",
    "topic-of",
    "anchors-in",
    "reacts-to",
    "responds-to",
    "in-response-set",
];
const TRASH_ALLOWS: [&str; 5] = [
    "conversation-restored",
    "conversation-deleted",
    "delivery-failed",
    "execution-stop-asked",
    "operation-keyed",
];
const DELETED_ALLOWS: [&str; 3] = [
    "operation-keyed",
    "conversation-erasure-cleanup",
    "conversation-erasure-reapplied",
];

const STATE_QUERY: &str = "SELECT conversation, act FROM operational WHERE seq > ?1 AND act IN \
    ('conversation-archived','conversation-unarchived','conversation-trashed',\
    'conversation-restored','conversation-deleted') ORDER BY seq";

const WALK_QUERY: &str = "SELECT l.link_to, l.link_relation, f.def_name, t.def_name \
    FROM entry l JOIN entry f ON f.id = l.link_from \
    LEFT JOIN entry t ON t.id = l.link_to \
    WHERE l.link_from IN (SELECT value FROM json_each(?1)) \
    AND l.link_relation IS NOT NULL";

/// The guard's view of which Conversations are guarded, caught up from the operational stream.
#[derive(Default)]
pub(crate) struct Guard {
    seen: i64,
    state: HashMap<String, &'static str>,
    /// Set by the sanctioned deletion while it writes its own rows (`Guard.erasing`).
    pub(crate) erasing: bool,
}

/// One row as the guard is handed it (flattened, as it will be stored).
pub(crate) enum Guarded<'a> {
    Entry {
        link_from: Option<&'a str>,
        link_to: Option<&'a str>,
        link_relation: Option<&'a str>,
    },
    Act {
        act: &'a str,
        conversation: Option<&'a str>,
        turn: Option<&'a str>,
        about: &'a str,
    },
    Delivery {
        conversation: Option<&'a str>,
    },
}

fn refuse(cid: &str, state: &str, what: &str) -> WriteError {
    if state == "deleted" {
        return WriteError::NotWritable {
            code: "conversation-deleted",
            conversation: cid.to_owned(),
            refused: what.to_owned(),
            error: "This conversation was permanently deleted. Nothing can be added to it.",
        };
    }
    WriteError::NotWritable {
        code: "conversation-in-trash",
        conversation: cid.to_owned(),
        refused: what.to_owned(),
        error: "This conversation is in Trash. Restore it to add to it.",
    }
}

impl Guard {
    /// `Guard.guarded`: the Conversations in Trash or deleted, read on the writer's connection.
    fn guarded(&mut self, conn: &Connection) -> Result<HashMap<String, &'static str>, WriteError> {
        let top: i64 = conn
            .query_row("SELECT COALESCE(MAX(seq), 0) FROM operational", [], |r| {
                r.get(0)
            })
            .map_err(sql)?;
        if top < self.seen {
            self.seen = 0;
            self.state.clear();
        }
        if top > self.seen {
            let mut st = conn.prepare_cached(STATE_QUERY).map_err(sql)?;
            let mut rows = st.query([self.seen]).map_err(sql)?;
            while let Some(row) = rows.next().map_err(sql)? {
                let cid: Option<String> = row.get(0).map_err(sql)?;
                let act: String = row.get(1).map_err(sql)?;
                if let Some(cid) = cid.filter(|c| !c.is_empty())
                    && let Some((_, state)) = STATE_ACTS.iter().find(|(a, _)| *a == act)
                {
                    self.state.insert(cid, state);
                }
            }
            self.seen = top;
        }
        Ok(self
            .state
            .iter()
            .filter(|(_, s)| matches!(**s, "trashed" | "deleted"))
            .map(|(c, s)| (c.clone(), *s))
            .collect())
    }

    /// `Guard.home`: the guarded Conversation `x` belongs to, followed to a fixed point.
    fn home(
        conn: &Connection,
        x: &str,
        guarded: &HashMap<String, &'static str>,
    ) -> Result<Option<String>, WriteError> {
        if guarded.contains_key(x) {
            return Ok(Some(x.to_owned()));
        }
        if !x.starts_with("ent-") {
            return Ok(None);
        }
        let mut seen = BTreeSet::from([x.to_owned()]);
        let mut frontier = vec![x.to_owned()];
        let mut st = conn.prepare_cached(WALK_QUERY).map_err(sql)?;
        while !frontier.is_empty() {
            let ids = serde_json::to_string(&frontier).expect("ids are JSON");
            let mut next = Vec::new();
            let mut rows = st.query([ids]).map_err(sql)?;
            while let Some(row) = rows.next().map_err(sql)? {
                let to: Option<String> = row.get(0).map_err(sql)?;
                let rel: Option<String> = row.get(1).map_err(sql)?;
                let fkind: Option<String> = row.get(2).map_err(sql)?;
                let tkind: Option<String> = row.get(3).map_err(sql)?;
                let rel = rel.as_deref().unwrap_or_default();
                let follows = HANGS_FROM.contains(&rel)
                    || fkind
                        .as_deref()
                        .is_some_and(|k| OCCURRENCE_KINDS.contains(&k))
                    || (VERSION_RELATIONS.contains(&rel)
                        && (fkind == tkind || fkind.as_deref() == Some("deletion")));
                let Some(to) = to.filter(|_| follows) else {
                    continue;
                };
                if guarded.contains_key(&to) {
                    return Ok(Some(to));
                }
                if seen.insert(to.clone()) {
                    next.push(to);
                }
            }
            frontier = next;
        }
        Ok(None)
    }

    /// `Conversations.ensure_writable(*ids)`: the refusal for the first of these that is, or belongs
    /// to, a Conversation in Trash or deleted (`what` is `"write"`), asked before anything is
    /// written, as the domain asks it first.
    pub(crate) fn ensure_writable(&mut self, conn: &Connection, ids: &[&str]) -> Result<(), WriteError> {
        if self.erasing {
            return Ok(());
        }
        let guarded = self.guarded(conn)?;
        if guarded.is_empty() {
            return Ok(());
        }
        for x in ids.iter().filter(|x| !x.is_empty()) {
            if let Some(cid) = Self::home(conn, x, &guarded)? {
                return Err(refuse(&cid, guarded[&cid], "write"));
            }
        }
        Ok(())
    }

    /// `Guard.__call__` for one row.
    pub(crate) fn check(&mut self, conn: &Connection, row: &Guarded<'_>) -> Result<(), WriteError> {
        if self.erasing {
            return Ok(());
        }
        let guarded = self.guarded(conn)?;
        if guarded.is_empty() {
            return Ok(());
        }
        match row {
            Guarded::Act {
                act,
                conversation,
                turn,
                about,
            } => {
                // `json.loads(about)`, `[]` on a ValueError; then `*(about or [])`
                let about = pyjson::loads(about).unwrap_or(Py::List(Vec::new()));
                let mut ids: Vec<Option<String>> =
                    vec![conversation.map(str::to_owned), turn.map(str::to_owned)];
                if about.truthy() {
                    match &about {
                        Py::List(items) => {
                            for item in items {
                                match item {
                                    Py::Str(s) => ids.push(Some(s.clone())),
                                    // `x in guarded` raises on an unhashable item
                                    Py::List(_) | Py::Dict(_) => {
                                        return Err(WriteError::Unsure {
                                            detail: "an act's `about` holds a value Python's \
                                                     write guard would raise on"
                                                .into(),
                                        });
                                    }
                                    _ => ids.push(None),
                                }
                            }
                        }
                        Py::Dict(items) => ids.extend(items.iter().map(|(k, _)| Some(k.clone()))),
                        Py::Str(s) => ids.extend(s.chars().map(|c| Some(c.to_string()))),
                        _ => {
                            return Err(WriteError::Unsure {
                                detail: "an act's `about` Python's write guard would raise on"
                                    .into(),
                            });
                        }
                    }
                }
                for x in ids.into_iter().flatten().filter(|x| !x.is_empty()) {
                    let Some(cid) = Self::home(conn, &x, &guarded)? else {
                        continue;
                    };
                    let state = guarded[&cid];
                    let allows: &[&str] = if state == "deleted" {
                        &DELETED_ALLOWS
                    } else {
                        &TRASH_ALLOWS
                    };
                    if !allows.contains(act) {
                        return Err(refuse(&cid, state, act));
                    }
                }
            }
            Guarded::Delivery { conversation } => {
                if let Some(cid) = conversation
                    && let Some(state) = guarded.get(*cid)
                {
                    return Err(refuse(cid, state, "delivery"));
                }
            }
            Guarded::Entry {
                link_from,
                link_to,
                link_relation,
            } => {
                for x in [link_to, link_from].into_iter().flatten() {
                    if x.is_empty() {
                        continue;
                    }
                    if let Some(cid) = Self::home(conn, x, &guarded)? {
                        return Err(refuse(
                            &cid,
                            guarded[&cid],
                            link_relation.filter(|r| !r.is_empty()).unwrap_or("entry"),
                        ));
                    }
                }
            }
        }
        Ok(())
    }
}
