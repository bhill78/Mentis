//! `GET /api/pulse` (`web/__init__.py:2564-2600`). The durable half is read here and is never held
//! up by Python; the live half is whatever the snapshot client holds when the pulse asks.
//!
//! The listed differences from Python's answer are `live`, on an answer that isn't fresh
//! (`contracts/live-snapshot.md`), and a pulse asked while a permanent deletion is committing:
//! Python answers it 500, this answers the caller's own `since` as unchanged, reading nothing.

use mentis_ops::OpError;
use mentis_ops::moved::Moved;
use mentis_ops::pulse::{Pulse, PulseArgs};
use mentis_record::RecordError;

use super::query::{Query, from_read_error};
use super::r41::read;
use super::{Ask, Context, Door, Reply, Route};
use crate::conversation_erasure::CommitMark;
use crate::front::answers::json_string;
use crate::front::snapshot::Seen;
use crate::live::{Liveness, pulse_token};

pub const ROUTE: Route = Route {
    name: "pulse",
    door: Door::Api,
    answer,
};

fn answer(context: &Context, ask: &Ask) -> Reply {
    let Some(query) = Query::parse(&ask.query) else {
        return Reply::NotOwned;
    };
    let args = PulseArgs {
        since: query.first("since").map(str::to_owned),
    };
    // Asked before the read: the live half is the front's own, and always fresh.
    let seen = context.snapshots.asked();
    // Taken before the read, so a deletion that ends while it runs still counts.
    let commits = CommitMark::take(&context.brain);
    match read(context, &Pulse, &args, None) {
        // THE LEDGER GATE WHILE A DELETION COMMITS: nothing is read from the gated Brain, and the
        // caller is told nothing moved, so a later pulse reads what committed. A gate with no
        // commit behind it is the refusal it is for every read. (With no `since` the durable half
        // is empty, which the next pulse sees as moved.)
        Err(OpError::Record(RecordError::DeletionsNotHeld { .. })) if commits.overlapped() => {
            answered(shaped(args.since.as_deref().unwrap_or(""), None, &seen))
        }
        Err(error) => from_read_error(error),
        Ok(mut read) => {
            let row = read.rows.pop().expect("a pulse answers one row");
            answered(shaped(&row.durable.to_string(), row.moved.as_ref(), &seen))
        }
    }
}

fn answered(body: String) -> Reply {
    Reply::Answer {
        status: 200,
        content_type: "application/json",
        body: body.into_bytes(),
    }
}

fn shaped(durable: &str, moved: Option<&Option<Moved>>, seen: &Seen) -> String {
    let token = pulse_token(durable, seen.state, seen.hash.as_deref());
    let mut out = format!("{{\"token\": {}", json_string(&token));
    if let Some(moved) = moved {
        out.push_str(", \"moved\": ");
        match moved {
            None => out.push_str("null"),
            Some(moved) => out.push_str(&moved_json(moved)),
        }
    }
    if let Some(mark) = seen.mark() {
        out.push_str(", \"live\": {\"state\": ");
        out.push_str(match mark.state {
            Liveness::Fresh => "\"fresh\"",
            Liveness::Stale => "\"stale\"",
            Liveness::Unavailable => "\"unavailable\"",
        });
        out.push_str(", \"age_ms\": ");
        match mark.age_ms {
            Some(age) => out.push_str(&age.to_string()),
            None => out.push_str("null"),
        }
        out.push('}');
    }
    out.push('}');
    out
}

fn moved_json(moved: &Moved) -> String {
    let list = |items: &[String]| {
        let shown: Vec<String> = items.iter().map(|item| json_string(item)).collect();
        format!("[{}]", shown.join(", "))
    };
    format!(
        "{{\"conversations\": {}, \"executions\": {}, \"governed\": {}, \"people\": {}, \"loose\": {}}}",
        list(&moved.conversations),
        list(&moved.executions),
        moved.governed,
        moved.people,
        moved.loose
    )
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn fresh() -> Seen {
        Seen {
            state: Liveness::Fresh,
            hash: Some("abc".into()),
            age: Some(Duration::from_millis(100)),
        }
    }

    #[test]
    fn a_fresh_pulse_has_python_s_shape() {
        assert_eq!(shaped("1.2.3", None, &fresh()), r#"{"token": "1.2.3/abc"}"#);
        assert_eq!(
            shaped("1.2.3", Some(&None), &fresh()),
            r#"{"token": "1.2.3/abc", "moved": null}"#
        );
        let moved = Moved {
            conversations: vec!["ent-a".into(), "ent-b".into()],
            executions: vec!["run".into()],
            governed: true,
            people: false,
            loose: false,
        };
        assert_eq!(
            shaped("1.2.3", Some(&Some(moved)), &fresh()),
            r#"{"token": "1.2.3/abc", "moved": {"conversations": ["ent-a", "ent-b"], "executions": ["run"], "governed": true, "people": false, "loose": false}}"#
        );
    }

    #[test]
    fn what_isn_t_fresh_says_so_beside_the_token() {
        let stale = Seen {
            state: Liveness::Stale,
            hash: Some("abc".into()),
            age: Some(Duration::from_millis(2500)),
        };
        assert_eq!(
            shaped("1.2.3", None, &stale),
            r#"{"token": "1.2.3/abc", "live": {"state": "stale", "age_ms": 2500}}"#
        );
        let held_but_gone = Seen {
            state: Liveness::Unavailable,
            hash: Some("abc".into()),
            age: Some(Duration::from_millis(12000)),
        };
        assert_eq!(
            shaped("1.2.3", None, &held_but_gone),
            r#"{"token": "1.2.3/unavailable", "live": {"state": "unavailable", "age_ms": 12000}}"#
        );
        let nothing_held = Seen {
            state: Liveness::Unavailable,
            hash: None,
            age: None,
        };
        assert_eq!(
            shaped("1.2.3", None, &nothing_held),
            r#"{"token": "1.2.3/unavailable", "live": {"state": "unavailable", "age_ms": null}}"#
        );
    }
}
