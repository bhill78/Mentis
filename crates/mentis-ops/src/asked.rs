//! `runs.asked_with` (M1): who a run wore and how far it may go, read from the record by the run's
//! start act, its request's lineage and the acts each request caused. Every statement is an indexed
//! search: an act by its id, the acts one act caused, a Turn's `work-discovered` acts, an entry by
//! its id, and the owner. Nothing is stored; nothing here is authority (the permission policy
//! decides on the record, and this only presents what it would read).
//!
//! - **Persona**: the one the run's grant carried (`detail.persona`, else `detail.authority.persona`
//!   on its start act), else the newest assignment of its request naming one; then that Persona
//!   entry's `name`, and `persona_from` where the request recorded the same Persona.
//! - **generation** (`operational.discovery`): how many findings (`is_finding`) lie on the way up
//!   the request's lineage.
//! - **follow_up** (`operational.follow_up_for`): Task Gravity in force, the original request's,
//!   with the owner's later words down the lineage.
//! - **consent** (`operational.consent.of_run`): [`crate::consent`].

use mentis_record::{Flow, Param, ReadScope};

use crate::acts::Act;
use crate::consent::Kids;
use crate::pyjson::{self, Py, dict};
use crate::stored::python_says;
use crate::working::act_by_id;
use crate::{OpError, act_columns};

pub(crate) static NONE: Py = Py::None;
static EMPTY: Py = Py::Dict(Vec::new());

/// `json.loads` of a stored value, as a value to read from.
pub(crate) fn loaded(text: &str) -> Result<Py, OpError> {
    pyjson::loads(text).ok_or_else(|| python_says("a stored value this can't hold"))
}

/// An act's `detail`, decoded.
pub(crate) fn detail_of(act: &Act) -> Result<Py, OpError> {
    loaded(act.detail()?.text())
}

/// `value or {}`, to `.get` from: anything truthy that isn't a dict is Python's to answer.
pub(crate) fn or_dict(value: &Py) -> Result<&Py, OpError> {
    match value {
        Py::Dict(_) => Ok(value),
        other if !other.truthy() => Ok(&EMPTY),
        _ => Err(python_says("a value read as a dict that isn't one")),
    }
}

/// `d.get(name)`, `None` where it is absent.
pub(crate) fn get<'a>(value: &'a Py, name: &str) -> &'a Py {
    value.get(name).unwrap_or(&NONE)
}

/// `name in d`, for a dict.
pub(crate) fn has(value: &Py, name: &str) -> bool {
    value.get(name).is_some()
}

/// A Python number, for `==`: `True == 1 == 1.0`.
fn number(value: &Py) -> Option<f64> {
    match value {
        Py::Bool(b) => Some(f64::from(u8::from(*b))),
        Py::Int(digits) => digits.parse().ok(),
        Py::Float(f) => Some(*f),
        _ => None,
    }
}

/// Python's `==` on values `json.loads` makes.
pub(crate) fn py_eq(a: &Py, b: &Py) -> bool {
    match (a, b) {
        (Py::Int(x), Py::Int(y)) => x == y,
        (Py::None, Py::None) => true,
        (Py::Str(x), Py::Str(y)) => x == y,
        (Py::List(x), Py::List(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(x, y)| py_eq(x, y))
        }
        (Py::Dict(x), Py::Dict(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(key, value)| b.get(key).is_some_and(|other| py_eq(value, other)))
        }
        _ => match (number(a), number(b)) {
            (Some(x), Some(y)) => x == y,
            _ => false,
        },
    }
}

/// `needle in container` for a text needle, as Python answers it of what `json.loads` makes. A
/// number, `True` or `False` raises, so that is Python's to answer.
pub(crate) fn py_in(container: &Py, needle: &str) -> Result<bool, OpError> {
    match container {
        Py::List(items) => Ok(items.iter().any(|item| item.as_str() == Some(needle))),
        Py::Dict(_) => Ok(has(container, needle)),
        Py::Str(text) => Ok(text.contains(needle)),
        Py::None => Err(python_says("`in` asked of None")),
        _ => Err(python_says("`in` asked of a number")),
    }
}

/// `about in (a.get("about") or ())`.
fn about_names(act: &Act, needle: &str) -> Result<bool, OpError> {
    let about = loaded(act.about()?.text())?;
    if !about.truthy() {
        return Ok(false);
    }
    py_in(&about, needle)
}

/// `_lineage` (and `discovery`'s and `follow_up_for`'s walk, which is the same one): the request
/// and every request above it by `caused_by`, origin last, one act by its id a step. Iterative and
/// as deep as the record is; a request met again ends the walk, as Python's `seen` ends it.
pub(crate) fn lineage(scope: &mut dyn ReadScope, expectation: &str) -> Result<Vec<Act>, OpError> {
    let mut out: Vec<Act> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut cur = Some(expectation.to_owned());
    while let Some(id) = cur.filter(|id| !id.is_empty()) {
        if !seen.insert(id.clone()) {
            break;
        }
        let Some(act) = act_by_id(scope, &id)? else {
            break;
        };
        if !act.is("expectation-recorded") {
            break;
        }
        cur = act.caused_by.clone();
        out.push(act);
    }
    Ok(out)
}

/// A Turn's `work-discovered` acts whose stored `about` holds this text, by
/// `idx_operational_turn`: `operational(turn=, act=, about=)`'s statement.
pub const DISCOVERED_ON_TURN: &str = concat!(
    "SELECT ",
    act_columns!(),
    " FROM operational WHERE turn = ?1 AND +act = 'work-discovered' AND instr(about, ?2) > 0 \
     ORDER BY seq"
);

/// `Conversations.is_finding`: was this request kept as discovered work?
pub(crate) fn is_finding(scope: &mut dyn ReadScope, request: &Act) -> Result<bool, OpError> {
    let Some(turn) = request
        .turn
        .as_deref()
        .filter(|turn| !turn.is_empty() && request.is("expectation-recorded"))
    else {
        return Ok(false);
    };
    let quoted = Py::str(request.id.as_str()).dumps();
    let mut acts = Vec::new();
    scope.query(
        DISCOVERED_ON_TURN,
        &[Param::Text(turn), Param::Text(&quoted)],
        &mut |row| {
            acts.push(Act::read(row, 0)?);
            Ok(Flow::Continue)
        },
    )?;
    for act in &acts {
        if about_names(act, &request.id)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `discovery(cv, expectation)["generation"]`, over the lineage already read.
pub(crate) fn generation(scope: &mut dyn ReadScope, lineage: &[Act]) -> Result<u64, OpError> {
    let mut found = 0;
    for level in lineage {
        if is_finding(scope, level)? {
            found += 1;
        }
    }
    Ok(found)
}

/// One entry's Kind and body, by its id. `None` where there is no such entry.
pub const ENTRY_BODY: &str =
    "SELECT def_name, body FROM entry WHERE id = ?1 ORDER BY seq LIMIT 1";

fn entry_body(
    scope: &mut dyn ReadScope,
    id: &str,
) -> Result<Option<(Option<String>, String)>, OpError> {
    let mut out = None;
    scope.query(ENTRY_BODY, &[Param::Text(id)], &mut |row| {
        if let Some(body) = crate::acts::text(row, 1)? {
            out = Some((crate::acts::text(row, 0)?, body));
        }
        Ok(Flow::Stop)
    })?;
    Ok(out)
}

/// An entry's body as Python's readers are handed it. An erased body is handed in a shape of its
/// Kind's, which is Python's to give.
pub(crate) fn body_of(scope: &mut dyn ReadScope, id: &str) -> Result<Option<Py>, OpError> {
    let Some((kind, raw)) = entry_body(scope, id)? else {
        return Ok(None);
    };
    Ok(Some(crate::erased_shape(
        kind.as_deref(),
        &raw,
        loaded(&raw)?,
    )))
}

/// The Persona a run wore, its name, and where the request said it came from.
fn persona(
    scope: &mut dyn ReadScope,
    kids: &mut Kids,
    start: &Py,
    exp: Option<&str>,
    request: Option<&Act>,
) -> Result<(Py, Py, Py), OpError> {
    let d = or_dict(get(start, "detail"))?;
    let mut persona = match get(d, "persona") {
        found if found.truthy() => found.clone(),
        _ => get(or_dict(get(d, "authority"))?, "persona").clone(),
    };
    if !persona.truthy()
        && let Some(exp) = exp
    {
        let mut assigned = kids.of(scope, exp)?.to_vec();
        // `sorted(key=at, reverse=True)`: newest first, and of equal times the earlier stays first
        assigned.sort_by(|a, b| b.at.total_cmp(&a.at));
        persona = Py::None;
        for act in assigned.iter().filter(|act| act.is("expectation-assigned")) {
            let detail = detail_of(act)?;
            let named = get(or_dict(&detail)?, "persona");
            if named.truthy() {
                persona = named.clone();
                break;
            }
        }
    }
    let mut name = Py::None;
    if persona.truthy() {
        // `_c.read([persona])` of anything but text finds nothing or raises, and either is None
        if let Py::Str(id) = &persona
            && let Some(body) = body_of(scope, id)?
        {
            name = match &body {
                Py::Dict(_) => get(&body, "name").clone(),
                other if !other.truthy() => Py::None,
                _ => Py::None,
            };
        }
    }
    let from = match request {
        Some(request) if persona.truthy() => {
            let rd = detail_of(request)?;
            let rd = or_dict(&rd)?;
            if py_eq(get(rd, "persona"), &persona) {
                get(rd, "persona_from").clone()
            } else {
                Py::None
            }
        }
        _ => Py::None,
    };
    Ok((persona, name, from))
}

const ASK: &str = "ask";
const UNRESTRICTED: &str = "unrestricted";

/// `follow_up_value(raw)`, with `ValueError` read as `"ask"` as every reader here reads it.
fn follow_up_value(raw: &Py) -> Py {
    match raw {
        Py::None => Py::str(ASK),
        Py::Str(said) if said == ASK => Py::str(ASK),
        Py::Str(said) if said == UNRESTRICTED => Py::str(UNRESTRICTED),
        Py::Dict(_) => match get(raw, "depth") {
            Py::Int(digits) if !digits.starts_with('-') && digits != "0" => {
                dict([("depth", Py::Int(digits.clone()))])
            }
            _ => Py::str(ASK),
        },
        _ => Py::str(ASK),
    }
}

/// `_owner_words(cv, request, owner, inherited, origin=origin)`. Every later word is a replacement
/// (none is recorded as a narrowing), so the newest in write order stands.
fn owner_words(
    scope: &mut dyn ReadScope,
    kids: &mut Kids,
    request: &Act,
    owner: &str,
    inherited: Py,
    origin: bool,
) -> Result<Py, OpError> {
    let mut eff = inherited;
    let detail = detail_of(request)?;
    let detail = or_dict(&detail)?;
    if !origin && request.actor.as_deref() == Some(owner) && has(detail, "follow_up") {
        eff = follow_up_value(get(detail, "follow_up"));
    }
    // `owner_continuations` and `follow_ups` are both the acts this request caused, and both are
    // ordered by write order: one read, in that order.
    let mut later: Option<Py> = None;
    for act in kids.of(scope, &request.id)?.to_vec() {
        if act.is("expectation-recorded") && act.actor.as_deref() == Some(owner) {
            let cd = detail_of(&act)?;
            let cd = or_dict(&cd)?;
            if has(cd, "follow_up") {
                later = Some(get(cd, "follow_up").clone());
            }
        } else if act.is("follow-up-attached") {
            let ad = detail_of(&act)?;
            let asked = get(or_dict(&ad)?, "request");
            let req = match asked {
                Py::Str(id) if !id.is_empty() => act_by_id(scope, id)?,
                other if !other.truthy() => None,
                _ => return Err(python_says("a follow-up's request that isn't text")),
            };
            if let Some(req) = req.filter(|req| req.actor.as_deref() == Some(owner)) {
                let rd = detail_of(&req)?;
                let rd = or_dict(&rd)?;
                if has(rd, "follow_up") {
                    later = Some(get(rd, "follow_up").clone());
                }
            }
        }
    }
    if let Some(raw) = later {
        eff = follow_up_value(&raw);
    }
    Ok(eff)
}

/// `follow_up_for(cv, expectation)` over the lineage already read (origin last).
pub(crate) fn follow_up_for(
    scope: &mut dyn ReadScope,
    kids: &mut Kids,
    lineage: &[Act],
    owner: Option<&str>,
) -> Result<Py, OpError> {
    if lineage.is_empty() {
        return Ok(Py::str(ASK));
    }
    let mut eff = Py::None;
    for (i, level) in lineage.iter().rev().enumerate() {
        if i == 0 {
            let detail = detail_of(level)?;
            eff = follow_up_value(get(or_dict(&detail)?, "follow_up"));
        }
        if let Some(owner) = owner {
            eff = owner_words(scope, kids, level, owner, eff, i == 0)?;
        }
    }
    Ok(eff)
}

/// `consent.of_request(cv, expectation)`: the consent one request's work stands under.
pub fn request_consent(scope: &mut dyn ReadScope, expectation: &str) -> Result<Py, OpError> {
    let lineage = lineage(scope, expectation)?;
    let owner = crate::window::classify::owner_of(scope)?;
    crate::consent::of_request_dict(scope, &mut Kids::default(), &lineage, owner.as_deref())
}

/// `asked_with(cv, start)`: the run's Persona, Task Gravity and consent, from the record. `start`
/// is the run's start act.
pub fn asked_with(scope: &mut dyn ReadScope, start: &Act) -> Result<Py, OpError> {
    asked_with_reading(scope, &mut Kids::default(), start)
}

/// [`asked_with`], with the acts each act caused shared across one answer's rows.
pub fn asked_with_reading(
    scope: &mut dyn ReadScope,
    kids: &mut Kids,
    start: &Act,
) -> Result<Py, OpError> {
    let start_py = dict([("detail", detail_of(start)?)]);
    let exp = start.caused_by.as_deref().filter(|exp| !exp.is_empty());
    let request = match exp {
        Some(exp) => act_by_id(scope, exp)?,
        None => None,
    };
    let (persona, name, from) = persona(scope, kids, &start_py, exp, request.as_ref())?;
    let lineage = match exp {
        Some(exp) => lineage(scope, exp)?,
        None => Vec::new(),
    };
    let generation = generation(scope, &lineage)?;
    let owner = crate::window::classify::owner_of(scope)?;
    let follow_up = follow_up_for(scope, kids, &lineage, owner.as_deref())?;
    let consent = if start.id.is_empty() {
        Py::None
    } else {
        crate::consent::of_run(scope, kids, start, &lineage, owner.as_deref())?
    };
    Ok(dict([
        ("persona", persona),
        ("persona_name", name),
        ("persona_from", from),
        ("follow_up", follow_up),
        ("generation", Py::int(generation)),
        ("consent", consent),
    ]))
}
