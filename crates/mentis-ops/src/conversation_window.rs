//! M5's Conversation window: `GET /api/conversations/<cid>?window=...`, whose contract is
//! `docs/rust/M5-conversation-window.md`.
//!
//! **Its cost follows the window, not the history.** One statement reads the Conversation's ordering
//! spine: each Turn's id, time, author and the Turn it answers, without a body. Everything else is
//! read for the Turns the window shows, each as one statement over a `json_each` list, so statements
//! are a constant and bytes follow what is shown.
//!
//! **Python's value for each key, or `pending`.** Each key of a light view is what `_turn_view` and
//! `_placed` say of that Turn in this Conversation, its parts annotated as `annotate_part` annotates
//! them (anchors viewed here, artifacts described once the scope has gone: [`Unfinished::finish`]).
//! A Turn this can't be sure of (a line `presented` can't read, a part that isn't an object, an anchor
//! or artifact whose reading Python has to say) is named in `pending` and left out of `turns`, for the
//! client to read through `/api/turns`.

use std::collections::{HashMap, HashSet};

use mentis_record::{Flow, Id, Param, ReadScope};
use mentis_rules::{Reading, id_list, now_reads_walking_only_what_changed};

use crate::pyjson::{Py, dict, loads};
use crate::views::{ConversationFields, ConversationFieldsArgs, thread_root};
use crate::window::objects::{self, Described};
use crate::window::{Prepared, Window, classify, reads};
use crate::{Budget, OpError, ReadAnswer, ReadOp, ReadRequest};

/// The most roots a window draws, replies a root's page holds, and Turns `ids` names.
pub const MOST: usize = 64;
pub const DEFAULT_SIZE: usize = 20;
pub const DEFAULT_REPLIES: usize = 20;
/// `BATCH_FOLD_SCAN`: how far past what it draws a window looks for roots to draw.
pub const FOLD_SCAN: usize = 400;

/// The ordering spine: every Turn of the Conversation, by `(recorded_at, seq)` as `cv.turns`
/// numbers them, with its author and the Turn its first `replies-to` names (`_reply_chain`). No
/// body. The one read that grows with the Conversation.
const SPINE: &str = "SELECT DISTINCT e.id, e.recorded_at, e.seq, e.attributed_to, \
     (SELECT r.link_to FROM entry r WHERE r.link_from = e.id AND r.link_relation = 'replies-to' \
      ORDER BY r.seq LIMIT 1) \
     FROM entry l JOIN entry e ON e.id = l.link_from \
     WHERE l.link_relation = 'in-conversation' AND l.link_to = ?1 \
       AND e.family = 'entry' AND e.def_name = 'contribution' AND e.link_relation IS NULL \
     ORDER BY e.recorded_at, e.seq";

/// `entry["written_by"]`, which `presented` keeps from the root.
const WRITTEN: &str =
    "SELECT id, written_by FROM entry WHERE id IN (SELECT value FROM json_each(?1))";

/// This op's own statements; the rest are the shared readings it calls.
pub const STATEMENTS: &[&str] = &[SPINE, WRITTEN];

/// The most `classify` calls one side of a fold scan makes: chunks of `need + 8`, doubling, up to
/// `need + FOLD_SCAN` roots.
const SCAN_CHUNKS: u32 = 7;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mode {
    /// The newest `size` drawn roots.
    Recent,
    /// The `size` drawn roots numbered below this.
    Before(u64),
    /// The `size` drawn roots numbered above this.
    After(u64),
    /// The thread of Turn `n`, with `size / 2` drawn roots before it and the rest after.
    Around(u64),
    /// A root's descendants `skip .. skip + replies`, after the root itself when `skip` is 0.
    Thread { root: String, skip: usize },
    /// These Turns, in this order.
    Ids(Vec<String>),
}

impl Mode {
    fn name(&self) -> &'static str {
        match self {
            Mode::Recent => "recent",
            Mode::Before(_) => "before",
            Mode::After(_) => "after",
            Mode::Around(_) => "around",
            Mode::Thread { .. } => "thread",
            Mode::Ids(_) => "ids",
        }
    }
}

#[derive(Clone, Debug)]
pub struct ConversationWindowArgs {
    pub conversation: String,
    pub mode: Mode,
    /// 1 ..= [`MOST`].
    pub size: usize,
    /// 0 ..= [`MOST`].
    pub replies: usize,
    /// A Topic in force (`topic=`): the window pages by its Turns.
    pub topic: Option<String>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ConversationWindow;

/// One Turn of the spine. Its number is its place, from 1.
struct Turn {
    id: String,
    at: Py,
    author: Option<String>,
    /// What its first `replies-to` names, in this Conversation or not.
    parent: Option<String>,
}

/// One Conversation's Turns as a work item reads them (`work_overview._Ctx`): each Turn's number,
/// and how many Turns are under it (`_Ctx.replies`, `thread_replies`), from the one read of its
/// spine.
pub struct TurnPlaces(Spine);

impl TurnPlaces {
    /// The spine of `conversation`, at `scope`'s position.
    pub fn read(scope: &mut dyn ReadScope, conversation: &str) -> Result<TurnPlaces, OpError> {
        Ok(TurnPlaces(Spine::read(scope, conversation)?))
    }

    /// The Turn's number in this Conversation, if it is one of its Turns.
    pub fn number(&self, turn: &str) -> Option<i64> {
        self.0.at.get(turn).map(|i| self.0.number(*i))
    }

    /// How many Turns are under this one, whole (`_subtree`), if it is one of its Turns.
    pub fn replies(&self, turn: &str) -> Option<usize> {
        self.0.at.get(turn).map(|i| self.0.under(*i).len())
    }
}

/// The Conversation's threads, worked out in memory from the spine, as `_threads_of` and
/// `_subtree` work them out from every Turn.
struct Spine {
    turns: Vec<Turn>,
    at: HashMap<String, usize>,
    /// Each Turn's thread root, by place.
    root_of: Vec<usize>,
    /// The Turns directly under each, by place, ascending.
    kids: Vec<Vec<usize>>,
    /// The thread roots, ascending: what the window pages by.
    roots: Vec<usize>,
}

impl Spine {
    fn read(scope: &mut dyn ReadScope, conversation: &str) -> Result<Spine, OpError> {
        let mut turns = Vec::new();
        scope.query(SPINE, &[Param::Text(conversation)], &mut |row| {
            turns.push(Turn {
                id: reads::text(row, 0)?.unwrap_or_default(),
                at: reads::number(row, 1)?,
                author: reads::text(row, 3)?,
                parent: reads::text(row, 4)?,
            });
            Ok(Flow::Continue)
        })?;
        let at: HashMap<String, usize> = turns
            .iter()
            .enumerate()
            .map(|(i, turn)| (turn.id.clone(), i))
            .collect();
        let chain: HashMap<String, String> = turns
            .iter()
            .filter_map(|turn| Some((turn.id.clone(), turn.parent.clone()?)))
            .collect();
        let order: HashMap<&str, usize> = at.iter().map(|(id, i)| (id.as_str(), *i)).collect();
        let root_of: Vec<usize> = turns
            .iter()
            .map(|turn| at[thread_root(&turn.id, &chain, &order)])
            .collect();
        let mut kids = vec![Vec::new(); turns.len()];
        for (i, turn) in turns.iter().enumerate() {
            if let Some(up) = turn.parent.as_ref().and_then(|p| at.get(p))
                && *up != i
            {
                kids[*up].push(i);
            }
        }
        let roots = (0..turns.len()).filter(|i| root_of[*i] == *i).collect();
        Ok(Spine {
            turns,
            at,
            root_of,
            kids,
            roots,
        })
    }

    fn number(&self, i: usize) -> i64 {
        i as i64 + 1
    }

    /// `_subtree`: every Turn under this one, ascending, each once.
    fn under(&self, i: usize) -> Vec<usize> {
        let mut seen: HashSet<usize> = HashSet::from([i]);
        let mut got = Vec::new();
        let mut stack: Vec<usize> = self.kids[i].clone();
        while let Some(r) = stack.pop() {
            if !seen.insert(r) {
                continue;
            }
            got.push(r);
            stack.extend(self.kids[r].iter().copied());
        }
        got.sort_unstable();
        got
    }

    /// `_ancestry` within this Conversation: from the thread's root down to this Turn.
    fn ancestry(&self, i: usize) -> Vec<usize> {
        let mut out = vec![i];
        let mut seen = HashSet::from([i]);
        let mut up = self.turns[i].parent.as_ref().and_then(|p| self.at.get(p));
        while let Some(next) = up {
            if !seen.insert(*next) {
                break;
            }
            out.push(*next);
            up = self.turns[*next]
                .parent
                .as_ref()
                .and_then(|p| self.at.get(p));
        }
        out.reverse();
        out
    }
}

/// Roots walked in one direction from where the window starts, classified in growing chunks until
/// `need` are drawn or `need + FOLD_SCAN` were looked at. Each root looked at, with what `classify`
/// says of it among the others of its chunk; the last one is the `need`-th drawn, if there were so
/// many.
fn scan(
    scope: &mut dyn ReadScope,
    spine: &Spine,
    order: &[usize],
    need: usize,
) -> Result<Vec<(usize, Py)>, OpError> {
    let mut out = Vec::new();
    if need == 0 {
        return Ok(out);
    }
    let cap = order.len().min(need + FOLD_SCAN);
    let mut chunk = need + 8;
    let mut drawn = 0;
    let mut from = 0;
    while from < cap {
        let to = cap.min(from + chunk);
        let ids: Vec<&str> = order[from..to]
            .iter()
            .map(|i| spine.turns[*i].id.as_str())
            .collect();
        let mut folds = classify::classify(scope, &ids)?;
        for i in &order[from..to] {
            let fold = folds.remove(&spine.turns[*i].id).unwrap_or(Py::None);
            let is_drawn = matches!(fold, Py::None);
            out.push((*i, fold));
            if is_drawn {
                drawn += 1;
                if drawn == need {
                    return Ok(out);
                }
            }
        }
        from = to;
        chunk *= 2;
    }
    Ok(out)
}

/// What the window shows, before anything is read of it.
struct Plan {
    /// Units shown, ascending, each drawn (with its reply page) or folded (with what folded it).
    roots: Vec<(usize, Shown)>,
    /// Replies a thread read shows, and what follows them.
    thread: Option<(usize, Vec<usize>, usize)>,
    /// Turns named by `ids`.
    ids: Vec<usize>,
    /// What the window pages by (roots, or a Topic's Turns), ascending.
    units: Vec<usize>,
}

enum Shown {
    Drawn(Vec<usize>),
    Folded(Py),
}

/// `cv.topic_contributions(topic)`'s ids: what is filed under the Topic now, in this Conversation
/// or not. Python asks nothing else of the Topic, so neither does this.
fn filed_under(scope: &mut dyn ReadScope, topic: &str) -> Result<HashSet<String>, OpError> {
    let filings = reads::links_to(scope, reads::ABOUT_TOPIC, &[topic])?;
    Ok(reads::in_force(scope, filings)?
        .into_iter()
        .map(|link| link.from)
        .collect())
}

fn plan(
    scope: &mut dyn ReadScope,
    spine: &Spine,
    args: &ConversationWindowArgs,
    focus: Option<&HashSet<String>>,
) -> Result<Plan, OpError> {
    let n = args.size;
    // `_scope_units`: threads unfocused, the Topic's Turns (each a unit, flat) with one in force.
    let units: Vec<usize> = match focus {
        None => spine.roots.clone(),
        Some(wanted) => (0..spine.turns.len())
            .filter(|i| wanted.contains(&spine.turns[*i].id))
            .collect(),
    };
    let mut plan = Plan {
        roots: Vec::new(),
        thread: None,
        ids: Vec::new(),
        units: Vec::new(),
    };
    // A focused flow draws the Topic's Turns and nothing under them.
    let page = |root: usize| -> Vec<usize> {
        if focus.is_some() {
            return Vec::new();
        }
        spine.under(root).into_iter().take(args.replies).collect()
    };
    let take = |scanned: Vec<(usize, Py)>, plan: &mut Plan| {
        for (i, fold) in scanned {
            let shown = if matches!(fold, Py::None) {
                Shown::Drawn(page(i))
            } else {
                Shown::Folded(fold)
            };
            plan.roots.push((i, shown));
        }
    };
    // Where the units numbered below `number` end in `units`.
    let below = |number: u64| units.partition_point(|i| (spine.number(*i) as u64) < number);
    let above = |number: u64| units.partition_point(|i| (spine.number(*i) as u64) <= number);
    match &args.mode {
        Mode::Recent | Mode::Before(_) => {
            let hi = match args.mode {
                Mode::Before(number) => below(number),
                _ => units.len(),
            };
            let order: Vec<usize> = units[..hi].iter().rev().copied().collect();
            let scanned = scan(scope, spine, &order, n)?;
            take(scanned, &mut plan);
        }
        Mode::After(number) => {
            let lo = above(*number);
            let scanned = scan(scope, spine, &units[lo..], n)?;
            take(scanned, &mut plan);
        }
        Mode::Around(number) => {
            let Some(target) = usize::try_from(*number)
                .ok()
                .and_then(|n| n.checked_sub(1))
                .filter(|i| *i < spine.turns.len())
            else {
                return Err(OpError::NotOwned {
                    why: "around a Turn this Conversation hasn't".into(),
                });
            };
            // Focused, the unit is the Turn, and one outside the Topic is Python's to refuse.
            let root = match focus {
                None => spine.root_of[target],
                Some(_) if units.binary_search(&target).is_ok() => target,
                Some(_) => {
                    return Err(OpError::NotOwned {
                        why: "around a Turn the Topic hasn't".into(),
                    });
                }
            };
            let at = units.partition_point(|i| *i < root);
            let older: Vec<usize> = units[..at].iter().rev().copied().collect();
            let scanned = scan(scope, spine, &older, n / 2)?;
            take(scanned, &mut plan);
            // The unit asked about is drawn whatever folds; a thread with `n` and its ancestors.
            let mut replies = page(root);
            if focus.is_none() {
                for i in spine.ancestry(target) {
                    if i != root && !replies.contains(&i) {
                        replies.push(i);
                    }
                }
            }
            replies.sort_unstable();
            plan.roots.push((root, Shown::Drawn(replies)));
            let newer = &units[at + 1..];
            let scanned = scan(scope, spine, newer, n - n / 2 - 1)?;
            take(scanned, &mut plan);
        }
        Mode::Thread { .. } | Mode::Ids(_) if focus.is_some() => {
            return Err(OpError::NotOwned {
                why: "a thread or ids read under a Topic".into(),
            });
        }
        Mode::Thread { root, skip } => {
            let Some(i) = spine
                .at
                .get(root)
                .copied()
                .filter(|i| spine.root_of[*i] == *i)
            else {
                return Err(OpError::NotOwned {
                    why: "a thread root this Conversation hasn't".into(),
                });
            };
            let under = spine.under(i);
            let from = (*skip).min(under.len());
            let to = under.len().min(from + args.replies);
            plan.thread = Some((i, under[from..to].to_vec(), under.len() - to));
        }
        Mode::Ids(ids) => {
            let mut seen = HashSet::new();
            plan.ids = ids
                .iter()
                .filter_map(|id| spine.at.get(id).copied())
                .filter(|i| seen.insert(*i))
                .collect();
        }
    }
    plan.roots.sort_by_key(|(i, _)| *i);
    plan.units = units;
    Ok(plan)
}

/// What is read for the Turns the window shows, each one statement for all of them.
struct Facts {
    readings: HashMap<Id, Reading>,
    written: HashMap<String, Option<String>>,
    replies: HashMap<String, Vec<String>>,
    topics: HashMap<String, Vec<String>>,
    names: HashMap<String, String>,
    work: HashMap<String, Py>,
    /// `anchors.annotate_part`'s keys for each anchor ref the shown parts name; `None` where Python
    /// has to say.
    anchors: HashMap<String, Option<Vec<(String, Py)>>>,
    /// What stands behind the refs `_artifacts.annotate_part` describes, read ahead of hashing.
    described: Described,
}

/// The current version's parts, if its body is an object with a list of them.
fn parts_of(reading: &Reading) -> Option<Vec<Py>> {
    match loads(&reading.body_json)?.get("parts") {
        Some(Py::List(parts)) => Some(parts.clone()),
        _ => None,
    }
}

/// What `annotate_part` does with this part.
enum Annotate<'p> {
    /// Leaves it as it is.
    AsItIs,
    /// `anchors.annotate_part`, of this ref (`None`: not text, so refused by name).
    Anchor(Option<&'p str>),
    /// `_artifacts.annotate_part`: describes this ref.
    Artifact(&'p str),
}

fn annotation(part: &Py) -> Result<Annotate<'_>, &'static str> {
    if !part.is_dict() {
        return Err("a part that isn't an object");
    }
    let kind = part.get("type").and_then(Py::as_str);
    if kind == Some("anchor") {
        return Ok(Annotate::Anchor(
            part.get("ref")
                .and_then(Py::as_str)
                .filter(|r| !r.is_empty()),
        ));
    }
    if kind == Some("text")
        || !part.get("ref").is_some_and(Py::truthy)
        || matches!(kind, Some("acquired" | "object"))
    {
        return Ok(Annotate::AsItIs);
    }
    // `describe` reads nothing of a ref that isn't text: `unknown`, and the part as it is.
    Ok(match part.get("ref").and_then(Py::as_str) {
        Some(found) => Annotate::Artifact(found),
        None => Annotate::AsItIs,
    })
}

fn read_shown(
    scope: &mut dyn ReadScope,
    spine: &Spine,
    viewed: &[usize],
    stubs: &[usize],
) -> Result<Facts, OpError> {
    let ids: Vec<&str> = viewed.iter().map(|i| spine.turns[*i].id.as_str()).collect();
    let asked: Vec<Id> = ids.iter().map(|id| Id((*id).to_owned())).collect();
    let readings = if asked.is_empty() {
        HashMap::new()
    } else {
        now_reads_walking_only_what_changed(scope, &asked)?
    };

    let mut written = HashMap::with_capacity(ids.len());
    if !ids.is_empty() {
        let list = id_list(ids.iter().copied());
        scope.query(WRITTEN, &[Param::Text(&list)], &mut |row| {
            written.insert(
                reads::text(row, 0)?.unwrap_or_default(),
                reads::text(row, 1)?,
            );
            Ok(Flow::Continue)
        })?;
    }

    // `[x["link"]["from"] for x in corpus.links(relation="replies-to", to=id)]`.
    let mut replies: HashMap<String, Vec<String>> = HashMap::new();
    for link in reads::links_to(scope, reads::REPLIES_TO, &ids)? {
        replies.entry(link.to).or_default().push(link.from);
    }

    // `cv.topics_of(id, cv.conversation_of(id))`: its filings in force, under Topics of its home.
    let filings = reads::links_from(scope, reads::ABOUT_TOPIC, &ids)?;
    let filed = reads::in_force(scope, filings)?;
    let mut topics: HashMap<String, Vec<String>> = HashMap::new();
    if !filed.is_empty() {
        let homes = reads::homes_of(scope, &ids)?;
        let named: Vec<&str> = {
            let mut named: Vec<&str> = filed.iter().map(|link| link.to.as_str()).collect();
            named.sort_unstable();
            named.dedup();
            named
        };
        let topic_homes = reads::first_to(&reads::links_from(scope, reads::TOPIC_OF, &named)?);
        for link in &filed {
            if topic_homes.contains_key(&link.to)
                && topic_homes.get(&link.to) == homes.get(&link.from)
            {
                topics
                    .entry(link.from.clone())
                    .or_default()
                    .push(link.to.clone());
            }
        }
    }

    // `cv.alias` of every author shown and every deletion's author.
    let mut who: Vec<Id> = viewed
        .iter()
        .chain(stubs)
        .filter_map(|i| spine.turns[*i].author.clone())
        .map(Id)
        .collect();
    who.extend(
        readings
            .values()
            .filter_map(|r| r.deleted.as_ref()?.by.clone()),
    );
    who.sort();
    who.dedup();
    let names = crate::lists::aliases_of(scope, &who)?;

    let work = classify::classify_each(scope, &ids)?;

    // What the shown parts name: anchors, viewed now; artifacts, read ahead of their hashing.
    let mut anchor_refs: Vec<String> = Vec::new();
    let mut artifact_refs: Vec<String> = Vec::new();
    for reading in readings.values().filter(|r| !r.python_says) {
        for part in parts_of(reading).unwrap_or_default() {
            match annotation(&part) {
                Ok(Annotate::Anchor(Some(found))) => anchor_refs.push(found.to_owned()),
                Ok(Annotate::Artifact(found)) => artifact_refs.push(found.to_owned()),
                _ => {}
            }
        }
    }
    for refs in [&mut anchor_refs, &mut artifact_refs] {
        refs.sort();
        refs.dedup();
    }
    let named: Vec<&str> = anchor_refs.iter().map(String::as_str).collect();
    let anchors = crate::annotations::anchor_views(scope, &named)?
        .into_iter()
        .map(|(aid, view)| (aid, view.ok()))
        .collect();
    let described = if artifact_refs.is_empty() {
        Described::default()
    } else {
        objects::read_described(scope, &artifact_refs)?
    };
    Ok(Facts {
        readings,
        written,
        replies,
        topics,
        names,
        work,
        anchors,
        described,
    })
}

/// A light view whose artifact parts are still to be described: `(part, ref)` of each.
type Light = (Py, Vec<(usize, String)>);

impl Facts {
    fn alias(&self, who: Option<&str>) -> Py {
        Py::opt_str(who.map(|id| self.names.get(id).map_or(id, String::as_str)))
    }

    /// `_turn_view`'s light keys and `_placed`'s, or why it is `pending`. `in_scope`: the Topic's
    /// Turns when one is in force (`_placed`'s `in_scope`), the Conversation's otherwise.
    fn light(
        &self,
        spine: &Spine,
        i: usize,
        in_scope: Option<&HashSet<String>>,
    ) -> Result<Light, &'static str> {
        let turn = &spine.turns[i];
        let id = turn.id.as_str();
        let reading = self.readings.get(&Id(id.to_owned())).ok_or("no reading")?;
        if reading.python_says {
            return Err("a line `presented` can't read");
        }
        let mut parts = parts_of(reading).ok_or("a body without a list of parts")?;
        let mut described = Vec::new();
        for (k, part) in parts.iter_mut().enumerate() {
            match annotation(part)? {
                Annotate::AsItIs => {}
                Annotate::Artifact(found) => described.push((k, found.to_owned())),
                Annotate::Anchor(found) => {
                    let keys = match found {
                        Some(found) => self
                            .anchors
                            .get(found)
                            .cloned()
                            .flatten()
                            .ok_or("an anchor Python has to view")?,
                        None => vec![
                            ("anchor_view".to_owned(), Py::None),
                            (
                                "anchor_error".to_owned(),
                                Py::str("the record holds no such anchor"),
                            ),
                        ],
                    };
                    for (key, value) in keys {
                        part.set(&key, value);
                    }
                }
            }
        }
        let written_by = self.written.get(id).ok_or("no written_by")?;
        let revision = match &reading.revision {
            None => Py::None,
            Some(r) => dict([
                ("versions", Py::int(r.versions)),
                ("current", Py::str(&r.current.0)),
                ("edited_at", Py::Float(r.edited_at)),
                (
                    "edited_by",
                    Py::opt_str(r.edited_by.as_ref().map(|by| by.0.as_str())),
                ),
            ]),
        };
        let deleted = match &reading.deleted {
            None => Py::None,
            Some(d) => {
                let by = d.by.as_ref().map(|by| by.0.as_str());
                dict([
                    ("record", Py::str(&d.record.0)),
                    ("at", Py::Float(d.at)),
                    ("by", Py::opt_str(by)),
                    ("because", Py::opt_str(d.because.as_deref())),
                    ("by_alias", self.alias(by)),
                ])
            }
        };
        let parent = turn.parent.as_deref();
        let under = spine.under(i);
        let mut faces: Vec<Option<&str>> = Vec::new();
        for r in under.iter().rev() {
            let who = spine.turns[*r].author.as_deref();
            if faces.contains(&who) {
                continue;
            }
            faces.push(who);
            if faces.len() == 3 {
                break;
            }
        }
        let view = dict([
            ("id", Py::str(id)),
            ("number", Py::int(spine.number(i))),
            ("parts", Py::List(parts)),
            ("author", Py::opt_str(turn.author.as_deref())),
            ("author_alias", self.alias(turn.author.as_deref())),
            ("written_by", Py::opt_str(written_by.as_deref())),
            ("at", turn.at.clone()),
            (
                "topics",
                Py::List(
                    self.topics
                        .get(id)
                        .map_or(&[][..], Vec::as_slice)
                        .iter()
                        .map(Py::str)
                        .collect(),
                ),
            ),
            ("answering", Py::opt_str(parent)),
            (
                "replies",
                Py::List(
                    self.replies
                        .get(id)
                        .map_or(&[][..], Vec::as_slice)
                        .iter()
                        .map(Py::str)
                        .collect(),
                ),
            ),
            ("agent_work", self.work.get(id).cloned().unwrap_or(Py::None)),
            ("revision", revision),
            ("deleted", deleted),
            ("root", Py::str(&spine.turns[spine.root_of[i]].id)),
            (
                "answering_number",
                parent
                    .and_then(|p| spine.at.get(p))
                    .map_or(Py::None, |up| Py::int(spine.number(*up))),
            ),
            (
                "parent_in_scope",
                parent.map_or(Py::None, |p| {
                    Py::Bool(match in_scope {
                        Some(wanted) => wanted.contains(p),
                        None => spine.at.contains_key(p),
                    })
                }),
            ),
            ("thread_replies", Py::int(under.len())),
            (
                "thread_repliers",
                Py::List(faces.into_iter().map(Py::opt_str).collect()),
            ),
        ]);
        Ok((view, described))
    }
}

/// The window as read, its artifact parts still to be described: what [`ConversationWindow`]
/// answers, for [`Unfinished::finish`] once the scope has gone.
pub struct Unfinished {
    out: Py,
    turns: Vec<Light>,
    pending: Vec<String>,
    reasons: Vec<(String, &'static str)>,
    described: Described,
}

impl Unfinished {
    /// The answer: each artifact part as `_artifacts.annotate_part` annotates it, its held file
    /// hashed once per file version (`verify="cached"`). A Turn one of whose parts can't be told
    /// this way joins `pending`.
    pub fn finish(self, window: &Window) -> Py {
        self.finish_explained(window).0
    }

    /// [`Unfinished::finish`], and why each `pending` Turn is pending (for measuring).
    pub fn finish_explained(self, window: &Window) -> (Py, Vec<(String, &'static str)>) {
        let Unfinished {
            mut out,
            turns,
            mut pending,
            mut reasons,
            described,
        } = self;
        let mut shown = Vec::with_capacity(turns.len());
        'turns: for (mut view, places) in turns {
            if !places.is_empty() {
                let Some(Py::List(mut parts)) = view.get("parts").cloned() else {
                    unreachable!("a light view has its parts")
                };
                for (k, found) in places {
                    match objects::annotated_artifact(window, &described, &found) {
                        Ok(None) => {}
                        Ok(Some(about)) => parts[k].set("artifact", about),
                        Err(_) => {
                            let id = view.get("id").and_then(Py::as_str).unwrap_or_default();
                            pending.push(id.to_owned());
                            reasons.push((id.to_owned(), "an artifact Python has to describe"));
                            continue 'turns;
                        }
                    }
                }
                view.set("parts", Py::List(parts));
            }
            shown.push(view);
        }
        out.set("turns", Py::List(shown));
        out.set("pending", Py::List(pending.iter().map(Py::str).collect()));
        (out, reasons)
    }
}

impl ReadOp for ConversationWindow {
    const READS_ERASED: bool = true;
    type Args = ConversationWindowArgs;
    type Row = Prepared<Unfinished>;
    const NAME: &'static str = "conversation-window";
    /// The fields form's; a Topic's filings (and whether each is in force); the spine; a fold scan
    /// each side; and the window's shared readings: `presented`, who wrote them, their replies,
    /// their filings (and whether each is in force), their homes and their Topics' homes, aliases,
    /// `classify`, the anchors their parts name and what stands behind their artifacts.
    const BUDGET: Budget = Budget {
        statements: 13
            + 1
            + mentis_rules::STATEMENTS
            + 1
            + 2 * SCAN_CHUNKS * classify::STATEMENTS
            + mentis_rules::CHANGED_STATEMENTS
            + 1
            + 1
            + 1
            + 2
            + 1
            + 1
            + mentis_rules::STATEMENTS
            + classify::STATEMENTS
            + crate::annotations::VIEW_STATEMENTS
            + objects::DESCRIBE_STATEMENTS,
    };

    fn read(
        &self,
        scope: &mut dyn ReadScope,
        request: &ReadRequest<Self::Args>,
    ) -> Result<ReadAnswer<Self::Row>, OpError> {
        let args = &request.args;
        let fields = ConversationFields.read(
            scope,
            &ReadRequest {
                args: ConversationFieldsArgs {
                    conversation: args.conversation.clone(),
                    fields: ["name", "about", "participants", "topics"]
                        .map(str::to_owned)
                        .to_vec(),
                },
                cursor: None,
                limit: None,
                deadline: request.deadline,
            },
        )?;
        let mut out = fields
            .rows
            .into_iter()
            .next()
            .expect("the fields form answers one row")
            .0;
        let focus = match &args.topic {
            None => None,
            Some(topic) => Some(filed_under(scope, topic)?),
        };
        let spine = Spine::read(scope, &args.conversation)?;
        let plan = plan(scope, &spine, args, focus.as_ref())?;

        // What is viewed, in the order `turns` lists it.
        let mut viewed: Vec<usize> = Vec::new();
        let mut stubs: Vec<usize> = Vec::new();
        for (i, shown) in &plan.roots {
            match shown {
                Shown::Drawn(page) => {
                    viewed.push(*i);
                    viewed.extend(page);
                }
                Shown::Folded(_) => stubs.push(*i),
            }
        }
        if let Some((root, page, _)) = &plan.thread {
            if matches!(args.mode, Mode::Thread { skip: 0, .. }) {
                viewed.push(*root);
            }
            viewed.extend(page);
        }
        viewed.extend(&plan.ids);
        let shown = read_shown(scope, &spine, &viewed, &stubs)?;

        let mut turns: Vec<Light> = Vec::with_capacity(viewed.len());
        let mut pending: Vec<String> = Vec::new();
        let mut reasons: Vec<(String, &'static str)> = Vec::new();
        let mut view =
            |i: usize, page: Option<(usize, usize)>| match shown.light(&spine, i, focus.as_ref()) {
                Ok((mut v, places)) => {
                    if let Some((shown, more)) = page {
                        v.set(
                            "reply_page",
                            dict([("shown", Py::int(shown)), ("more", Py::int(more))]),
                        );
                    }
                    turns.push((v, places));
                }
                Err(why) => {
                    pending.push(spine.turns[i].id.clone());
                    reasons.push((spine.turns[i].id.clone(), why));
                }
            };
        let mut folded = Vec::new();
        let mut reached: Vec<usize> = Vec::new();
        for (i, kind) in &plan.roots {
            reached.push(*i);
            match kind {
                Shown::Drawn(page) => {
                    if focus.is_some() {
                        view(*i, None);
                    } else {
                        let all = spine.under(*i).len();
                        view(*i, Some((page.len(), all - page.len())));
                    }
                    for r in page {
                        view(*r, None);
                    }
                    reached.extend(page);
                }
                Shown::Folded(work) => {
                    let turn = &spine.turns[*i];
                    folded.push(dict([
                        ("id", Py::str(&turn.id)),
                        ("number", Py::int(spine.number(*i))),
                        ("at", turn.at.clone()),
                        ("author", Py::opt_str(turn.author.as_deref())),
                        ("author_alias", shown.alias(turn.author.as_deref())),
                        ("agent_work", work.clone()),
                        ("thread_replies", Py::int(spine.under(*i).len())),
                    ]));
                }
            }
        }
        if let Some((root, page, _)) = &plan.thread {
            if matches!(args.mode, Mode::Thread { skip: 0, .. }) {
                view(*root, None);
            }
            reached.push(*root);
            for r in page {
                view(*r, None);
            }
            reached.extend(page);
        }
        for i in &plan.ids {
            view(*i, None);
        }

        let number = |i: &usize| Py::int(spine.number(*i));
        let (first, last) = match (&plan.thread, plan.roots.first(), plan.roots.last()) {
            (Some((root, _, _)), _, _) => (Some(*root), Some(*root)),
            (None, Some((first, _)), Some((last, _))) => (Some(*first), Some(*last)),
            _ => (None, None),
        };
        let newest = reached.iter().max().map_or(0, |i| spine.number(*i));
        let (older, newer) = match (&focus, first, last) {
            // Focused, counted in the Topic's Turns, as Python's batch counts them.
            (Some(_), Some(first), Some(last)) => {
                let lo = plan.units.partition_point(|u| *u < first);
                let hi = plan.units.partition_point(|u| *u <= last);
                (lo as i64, (plan.units.len() - hi) as i64)
            }
            (Some(_), _, _) => (0, 0),
            (None, _, _) => (
                first.map_or(0, |i| spine.number(i) - 1),
                if reached.is_empty() {
                    0
                } else {
                    spine.turns.len() as i64 - newest
                },
            ),
        };
        let mut window = dict([
            ("mode", Py::str(args.mode.name())),
            ("size", Py::int(args.size)),
            ("replies", Py::int(args.replies)),
            ("first", first.as_ref().map_or(Py::None, number)),
            ("last", last.as_ref().map_or(Py::None, number)),
            ("older", Py::int(older)),
            ("newer", Py::int(newer)),
            ("turns_total", Py::int(spine.turns.len())),
        ]);
        if let Some((_, _, more)) = &plan.thread {
            window.set("more", Py::int(*more));
        }
        if let Some(topic) = &args.topic {
            window.set("topic", Py::str(topic));
            window.set("unit", Py::str("turn"));
            window.set("units_total", Py::int(plan.units.len()));
        }
        out.set("window", window);
        out.set("turns", Py::List(Vec::new()));
        out.set("folded", Py::List(folded));
        out.set("pending", Py::List(Vec::new()));
        Ok(ReadAnswer {
            rows: vec![Prepared(Unfinished {
                out,
                turns,
                pending,
                reasons,
                described: shown.described,
            })],
            as_of: scope.position(),
            more: None,
            not_searched: Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_part_annotate_part_leaves_alone_is_shown_as_it_is() {
        let part = |text: &str| loads(text).unwrap();
        for kept in [
            r#"{"type": "text", "text": "hi"}"#,
            r#"{"type": "image"}"#,
            r#"{"type": "image", "ref": ""}"#,
            r#"{"type": "acquired", "ref": "x"}"#,
            r#"{"type": "object", "ref": "ent-1"}"#,
        ] {
            assert!(
                matches!(annotation(&part(kept)), Ok(Annotate::AsItIs)),
                "{kept}"
            );
        }
        for annotated in [
            r#"{"type": "image", "ref": "sha256:ab"}"#,
            r#"{"type": "anchor", "anchor": "x"}"#,
            r#""text""#,
        ] {
            assert!(
                !matches!(annotation(&part(annotated)), Ok(Annotate::AsItIs)),
                "{annotated}"
            );
        }
    }
}
