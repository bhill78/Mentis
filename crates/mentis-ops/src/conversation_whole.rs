//! The whole read of a Conversation, `GET /api/conversations/<id>` with `batch=` and no
//! `window=`: Fluid's facts (`batch=0`) and its flows (`batch=N`, `before`, `after`, `around`,
//! `topic`).
//!
//! It is the other pieces put together, each by the op that serves it alone, and the flow: the
//! batch of units the read pages by (threads, or a Topic's Turns), each Turn as [`crate::views`]
//! shows it and placed as `_placed` places it. Python's reads, statement for statement, are scoped
//! to this Conversation, and so are these; nothing grows with unrelated history.

use std::collections::{HashMap, HashSet};

use mentis_record::{Flow, Id, Param, ReadScope};
use mentis_rules::now_reads;

use crate::annotations::ConversationOrigin;
use crate::conversation_live::{
    ConversationInstructions, ConversationLinked, ConversationLinkedArgs, ConversationOwed,
    ConversationOwedArgs, response_rows,
};
use crate::overlay::Overlay;
use crate::pyjson::{Py, dict};
use crate::python;
use crate::stored::python_says;
use crate::views::{
    ConversationFields, ConversationFieldsArgs, ViewRow, flowing, py_body, thread_root,
    turn_in_flow,
};
use crate::window::collections::PyRow;
use crate::window::{Window, classify, reads};
use crate::{Budget, OpError, ReadAnswer, ReadOp, ReadRequest};

/// `DEFAULT_BATCH`: how much a Conversation opens with.
const DEFAULT_BATCH: usize = 20;
/// `BATCH_FOLD_SCAN`: how far a batch may reach past what folds.
const FOLD_SCAN: usize = 400;
/// `WHOLE_OMITTED_WORDS`: how the whole read says what `turns` leaves out.
const WHOLE_OMITTED_WORDS: &str = "`turns` holds this batch's units only: each thread's first \
     post (or, with a Topic, its posts). Replies, results included, are nested: each unit's \
     `thread_replies` counts them, GET /api/conversations/<id>/thread/<root> reads them, and a \
     result is also named under the asking post's `expectations[].answered_by`. Older units are \
     read with ?batch=<n>&before=<before>, newer with ?batch=<n>&after=<after>, every unit with \
     ?batch=all.";
/// The Turns a batch's statement budget is sized for (a test bound, never a limit at run time).
const MOST_SHOWN: usize = 512;

const TURNS: &str = "SELECT DISTINCT e.id, e.recorded_at, e.seq FROM entry l JOIN entry e \
    ON e.id = l.link_from WHERE l.link_relation = 'in-conversation' AND l.link_to = ?1 \
    AND e.family = 'entry' AND e.def_name = 'contribution' AND e.link_relation IS NULL \
    ORDER BY e.recorded_at, e.seq";
/// The statements specific to this read, for the door-wide plan guard.
pub const STATEMENTS: [&str; 1] = [TURNS];

#[derive(Clone, Debug)]
pub struct ConversationWholeArgs {
    pub conversation: String,
    /// The query's values, as sent: `topic`, `batch`, `before`, `after`, `around`.
    pub topic: Option<String>,
    pub batch: Option<String>,
    pub before: Option<String>,
    pub after: Option<String>,
    pub around: Option<String>,
    pub overlay: Overlay,
}

#[derive(Clone, Copy, Default)]
pub struct ConversationWhole<'w> {
    pub window: Option<&'w Window>,
}

/// Which units a batch delivers.
struct Asked {
    lo: usize,
    hi: usize,
    mode: &'static str,
    size: Option<usize>,
}

fn digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

fn count(text: &str) -> Result<usize, OpError> {
    // Python's integers have no end; no Conversation has a billion units.
    text.parse::<usize>()
        .ok()
        .filter(|n| *n <= 1_000_000_000)
        .ok_or_else(|| python_says("a count past any Conversation"))
}

/// `_unfolded_lo`: `lo` moved back until the batch holds `size` units the view will draw.
fn unfolded_lo(
    scope: &mut dyn ReadScope,
    units: &[&str],
    lo: usize,
    hi: usize,
    size: Option<usize>,
) -> Result<usize, OpError> {
    let Some(size) = size else {
        return Ok(lo);
    };
    if lo == 0 || hi <= lo {
        return Ok(lo);
    }
    let floor = lo.saturating_sub(FOLD_SCAN);
    let folds = classify::classify(scope, &units[floor..hi])?;
    let mut drawn = 0;
    for at in (floor..hi).rev() {
        if !folds.get(units[at]).is_some_and(Py::truthy) {
            drawn += 1;
            if drawn >= size {
                return Ok(lo.min(at));
            }
        }
    }
    Ok(floor)
}

/// `_batch_asked`: the batch, or the words that refuse it.
fn batch_asked(
    scope: &mut dyn ReadScope,
    args: &ConversationWholeArgs,
    units: &[&str],
    numbers: &HashMap<&str, usize>,
) -> Result<Result<Asked, Py>, OpError> {
    let size = match args.batch.as_deref() {
        None => Some(DEFAULT_BATCH),
        Some(raw) if python::strip(raw).eq_ignore_ascii_case("all") => None,
        Some(raw) => {
            let text = python::strip(raw);
            if !digits(text) {
                let shown = python::repr(raw)
                    .ok_or_else(|| python_says("a batch this cannot quote as Python does"))?;
                return Ok(Err(dict([
                    (
                        "error",
                        Py::str(format!(
                            "batch={shown} is not a count of units; give a whole number, 0, \
                             or 'all'"
                        )),
                    ),
                    ("batch", Py::str(raw)),
                ])));
            }
            Some(count(text)?)
        }
    };
    let asked: Vec<(&str, &str)> = [
        ("before", args.before.as_deref()),
        ("after", args.after.as_deref()),
        ("around", args.around.as_deref()),
    ]
    .into_iter()
    .filter_map(|(name, value)| value.map(|value| (name, value)))
    .collect();
    if asked.len() > 1 {
        let mut out = dict([(
            "error",
            Py::str("a batch sits before, after or around one unit, never more than one of those"),
        )]);
        for (name, value) in asked {
            out.set(name, Py::str(value));
        }
        return Ok(Err(out));
    }
    let total = units.len();
    let Some(&(name, value)) = asked.first() else {
        let mut lo = size.map_or(0, |size| total.saturating_sub(size));
        lo = unfolded_lo(scope, units, lo, total, size)?;
        return Ok(Ok(Asked {
            lo,
            hi: total,
            mode: if size.is_none() { "all" } else { "recent" },
            size,
        }));
    };
    let text = python::strip(value);
    let at = if digits(text) {
        // A number names the unit that has it.
        let number = count(text)?;
        units
            .iter()
            .position(|unit| numbers.get(unit) == Some(&number))
    } else {
        units.iter().position(|unit| *unit == text)
    };
    let Some(at) = at else {
        let mut out = dict([(
            "error",
            Py::str(format!(
                "{text} is not in this view, so there is no batch at it"
            )),
        )]);
        out.set(name, Py::str(value));
        return Ok(Err(out));
    };
    let n = size.unwrap_or(DEFAULT_BATCH);
    Ok(Ok(match name {
        "before" => {
            let lo = at.saturating_sub(n);
            Asked {
                lo: unfolded_lo(scope, units, lo, at, Some(n))?,
                hi: at,
                mode: "before",
                size: Some(n),
            }
        }
        "after" => Asked {
            lo: at + 1,
            hi: total.min(at + 1 + n),
            mode: "after",
            size: Some(n),
        },
        _ => {
            let lo = at.saturating_sub(n / 2);
            let hi = total.min(lo + n);
            Asked {
                lo: hi.saturating_sub(n),
                hi,
                mode: "around",
                size: Some(n),
            }
        }
    }))
}

impl From<ViewRow> for Py {
    fn from(row: ViewRow) -> Py {
        row.0
    }
}

impl From<PyRow> for Py {
    fn from(row: PyRow) -> Py {
        row.0
    }
}

/// One piece's only row.
fn piece<Op>(
    op: &Op,
    scope: &mut dyn ReadScope,
    args: Op::Args,
    deadline: std::time::Instant,
) -> Result<Py, OpError>
where
    Op: ReadOp,
    Op::Row: Into<Py>,
{
    let request = ReadRequest {
        args,
        cursor: None,
        limit: None,
        deadline,
    };
    op.read(scope, &request)?
        .rows
        .into_iter()
        .next()
        .map(Into::into)
        .ok_or_else(|| python_says("a piece with no answer"))
}

/// A piece's value under `key`.
fn taken(piece: &Py, key: &str) -> Result<Py, OpError> {
    piece
        .get(key)
        .cloned()
        .ok_or_else(|| python_says("a piece without its value"))
}

impl ReadOp for ConversationWhole<'_> {
    const READS_ERASED: bool = true;
    type Args = ConversationWholeArgs;
    type Row = ViewRow;
    const NAME: &'static str = "conversation-whole";
    /// The pieces', the flow's spine and fold scan, and a Turn view for each Turn shown.
    const BUDGET: Budget = Budget {
        statements: 1_000 + MOST_SHOWN as u32 * 600 * 2,
    };

    fn read(
        &self,
        scope: &mut dyn ReadScope,
        request: &ReadRequest<Self::Args>,
    ) -> Result<ReadAnswer<ViewRow>, OpError> {
        let args = &request.args;
        let deadline = request.deadline;
        // The flow's expectations and `owed` ask for many of the same states.
        let _shared = crate::expectation_states::Shared::hold();
        let conversation = args.conversation.as_str();
        let fields = piece(
            &ConversationFields,
            scope,
            ConversationFieldsArgs {
                conversation: conversation.to_owned(),
                fields: ["name", "about", "participants", "topics"]
                    .map(str::to_owned)
                    .to_vec(),
            },
            deadline,
        )?;
        // `conv["body"]["about"]` raises where it is missing; the fields form says null.
        let id = Id(conversation.to_owned());
        let said = now_reads(scope, std::slice::from_ref(&id))?
            .remove(&id)
            .ok_or_else(|| python_says("a Conversation that went"))?;
        if py_body(&said.body_json)?.get("about").is_none() {
            return Err(python_says("a Conversation with no about"));
        }

        let mut turns = Vec::new();
        scope.query(TURNS, &[Param::Text(conversation)], &mut |row| {
            turns.push(reads::text(row, 0)?.unwrap_or_default());
            Ok(Flow::Continue)
        })?;
        let ids: Vec<&str> = turns.iter().map(String::as_str).collect();
        let order: HashMap<&str, usize> =
            ids.iter().enumerate().map(|(at, id)| (*id, at)).collect();
        let numbers: HashMap<&str, usize> = ids
            .iter()
            .enumerate()
            .map(|(at, id)| (*id, at + 1))
            .collect();
        let chain = reads::first_to(&reads::links_from(scope, reads::REPLIES_TO, &ids)?);

        // THE TOPIC FIRST, THEN THE BATCH. An empty `topic=` is no focus.
        let focus = args.topic.as_deref();
        let wanted: Option<HashSet<String>> = match focus.filter(|topic| !topic.is_empty()) {
            None => None,
            Some(topic) => {
                let filed = reads::links_to(scope, reads::ABOUT_TOPIC, &[topic])?;
                Some(
                    reads::in_force(scope, filed)?
                        .into_iter()
                        .map(|link| link.from)
                        .collect(),
                )
            }
        };
        let (units, unit): (Vec<&str>, &str) = match &wanted {
            Some(wanted) => (
                ids.iter()
                    .copied()
                    .filter(|id| wanted.contains(*id))
                    .collect(),
                "turn",
            ),
            None => (
                ids.iter()
                    .copied()
                    .filter(|id| thread_root(id, &chain, &order) == *id)
                    .collect(),
                "thread",
            ),
        };
        let asked = match batch_asked(scope, args, &units, &numbers)? {
            Ok(asked) => asked,
            Err(refusal) => {
                return Ok(ReadAnswer {
                    rows: vec![ViewRow(refusal)],
                    as_of: scope.position(),
                    more: None,
                    not_searched: vec![],
                });
            }
        };
        let chosen = units.get(asked.lo..asked.hi).unwrap_or(&[]);

        // `_subtree`, for the Turns shown: every Turn under each, in the Conversation's order.
        let mut kids: HashMap<&str, Vec<&str>> = HashMap::new();
        for id in &ids {
            if let Some(up) = chain.get(*id).map(String::as_str)
                && up != *id
                && order.contains_key(up)
            {
                kids.entry(up).or_default().push(id);
            }
        }
        let mut under: HashMap<&str, Vec<&str>> = HashMap::new();
        let mut walked = 0usize;
        for tid in chosen {
            let mut seen: HashSet<&str> = HashSet::from([*tid]);
            let mut stack: Vec<&str> = kids.get(tid).cloned().unwrap_or_default();
            let mut got = Vec::new();
            while let Some(next) = stack.pop() {
                if !seen.insert(next) {
                    continue;
                }
                got.push(next);
                stack.extend(kids.get(next).into_iter().flatten());
            }
            walked += got.len();
            if walked > 200_000 {
                return Err(python_says("a batch with too many Turns under it"));
            }
            got.sort_by_key(|id| order.get(id).copied());
            under.insert(tid, got);
        }
        let below: Vec<&str> = {
            let mut all: Vec<&str> = under.values().flatten().copied().collect();
            all.sort_unstable();
            all.dedup();
            all
        };
        let heads = if below.is_empty() {
            HashMap::new()
        } else {
            reads::heads(scope, &below)?
        };

        let here: Vec<String> = chosen.iter().map(|id| (*id).to_owned()).collect();
        let ranked: HashMap<String, i64> = ids
            .iter()
            .enumerate()
            .map(|(at, id)| ((*id).to_owned(), at as i64 + 1))
            .collect();
        let flow = flowing(scope, conversation, &here, ranked, &args.overlay)?;
        let mut delivered = Vec::with_capacity(chosen.len());
        let mut first = Py::None;
        let mut last = Py::None;
        for tid in chosen {
            let mut view = turn_in_flow(scope, tid, &args.overlay, self.window, &flow)?;
            if delivered.is_empty() {
                first = Py::int(numbers[tid]);
            }
            last = Py::int(numbers[tid]);
            let parent = chain.get(*tid).map(String::as_str);
            view.set("root", Py::str(thread_root(tid, &chain, &order)));
            view.set(
                "answering_number",
                parent
                    .and_then(|parent| numbers.get(parent))
                    .map_or(Py::None, |number| Py::int(*number)),
            );
            view.set(
                "parent_in_scope",
                parent.map_or(Py::None, |parent| {
                    Py::Bool(match &wanted {
                        Some(wanted) => wanted.contains(parent),
                        None => order.contains_key(parent),
                    })
                }),
            );
            let descendants = under.get(tid).map_or(&[][..], Vec::as_slice);
            view.set("thread_replies", Py::int(descendants.len()));
            let mut faces: Vec<Option<&str>> = Vec::new();
            for descendant in descendants.iter().rev() {
                let who = heads
                    .get(*descendant)
                    .and_then(|head| head.attributed_to.as_deref());
                if !faces.contains(&who) {
                    faces.push(who);
                    if faces.len() == 3 {
                        break;
                    }
                }
            }
            view.set(
                "thread_repliers",
                Py::List(faces.into_iter().map(Py::opt_str).collect()),
            );
            delivered.push(view);
        }

        let linked = ConversationLinked {
            window: self.window,
        };
        let linked_args = ConversationLinkedArgs {
            conversation: conversation.to_owned(),
            overlay: args.overlay.clone(),
        };
        let linked = match &wanted {
            None => piece(&linked, scope, linked_args, deadline)?,
            Some(wanted) => linked.within(scope, &linked_args, wanted)?.into(),
        };
        let origin = piece(
            &ConversationOrigin,
            scope,
            conversation.to_owned(),
            deadline,
        )?;
        let instructions = piece(
            &ConversationInstructions,
            scope,
            conversation.to_owned(),
            deadline,
        )?;
        // `awaiting` and `failures` are two filters of one read of the Turns' addressees.
        let [awaiting, failures] = response_rows(scope, conversation)?;
        let owed = piece(
            &ConversationOwed,
            scope,
            ConversationOwedArgs {
                conversation: conversation.to_owned(),
                overlay: args.overlay.clone(),
            },
            deadline,
        )?;

        let shown = delivered.len();
        // WHAT `turns` DOES NOT HOLD (`_whole_omitted`): Turns under the batch's units that are not
        // units of it, and the units on either side, each with the query that reads it.
        let nested = {
            let listed: HashSet<&str> = chosen.iter().copied().collect();
            let mut under_shown: HashSet<&str> = HashSet::new();
            for tid in chosen {
                for kid in under.get(tid).map_or(&[][..], Vec::as_slice) {
                    if !listed.contains(kid) {
                        under_shown.insert(kid);
                    }
                }
            }
            under_shown.len()
        };
        let older = asked.lo;
        let newer = units.len() as i64 - asked.hi as i64;
        let omitted = dict([
            ("nested_replies", Py::int(nested)),
            ("older_units", Py::int(older)),
            ("newer_units", Py::int(newer)),
            ("before", if older > 0 { first.clone() } else { Py::None }),
            ("after", if newer > 0 { last.clone() } else { Py::None }),
            ("batch", asked.size.map_or(Py::None, Py::int)),
            ("how", Py::str(WHOLE_OMITTED_WORDS)),
        ]);
        let out = dict([
            ("id", Py::str(conversation)),
            ("name", taken(&fields, "name")?),
            ("about", taken(&fields, "about")?),
            ("origin", taken(&origin, "origin")?),
            ("participants", taken(&fields, "participants")?),
            ("topics", taken(&fields, "topics")?),
            ("instructions", taken(&instructions, "instructions")?),
            ("turns", Py::List(delivered)),
            ("turns_total", Py::int(ids.len())),
            ("linked", taken(&linked, "linked")?),
            ("linked_total", taken(&linked, "linked_total")?),
            ("focus_topic", Py::opt_str(focus)),
            ("awaiting", Py::List(awaiting)),
            ("owed", taken(&owed, "owed")?),
            ("failures", Py::List(failures)),
            (
                "batch",
                dict([
                    ("unit", Py::str(unit)),
                    ("shown", Py::int(shown)),
                    ("units_total", Py::int(units.len())),
                    ("older", Py::int(asked.lo)),
                    ("newer", Py::int(units.len() as i64 - asked.hi as i64)),
                    ("first", first),
                    ("last", last),
                    ("size", asked.size.map_or(Py::None, Py::int)),
                    ("mode", Py::str(asked.mode)),
                ]),
            ),
            ("omitted", omitted),
        ]);
        Ok(ReadAnswer {
            rows: vec![ViewRow(out)],
            as_of: scope.position(),
            more: None,
            not_searched: vec![],
        })
    }
}
