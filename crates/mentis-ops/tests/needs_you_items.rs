//! `GET /fluid/api/needs-you/items` with things waiting on the owner, byte for byte with Python's
//! `needs_you_items` (with the cursor each route gives it): decision forms grouped as one item
//! with every question's `expectation_state`, a form on no post, a decision asked as its own post,
//! an input, plain requests with their runs, failures and delegations, live handles that name a
//! request and ones that name none, a reassigned request -- and a record that names no owner, on
//! all three Needs You reads. An answer that has to show live state is not given without any.

#[path = "../../mentis-rules/tests/support/mod.rs"]
mod support;

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use mentis_ops::needs_you::{NeedsYou, NeedsYouArgs, NeedsYouMode};
use mentis_ops::overlay::{ActiveExecution, Overlay, RunObservations};
use mentis_ops::pyjson::Py;
use mentis_ops::working_views::Registry;
use mentis_ops::{OpError, ReadClass, ReadRequest};
use mentis_record::{Brain, BrainOpener, Position};
use serde_json::Value;

const PYTHON: &str = r###"
import json, sys
from types import SimpleNamespace
import mentis.api as api
from mentis.conversation import text
from mentis.fluid import home

owned, unowned = sys.argv[1], sys.argv[2]
corpus = api.open_corpus(owned)
cv = api.brain(corpus).conversations
from mentis.conversation.owner import _owner
owner = _owner(cv)
agent = cv.resolve_participant("@asker", about="asks the owner things")
helper = cv.resolve_participant("@helper", about="carries work")
cid = cv.open_conversation("What needs you — café")
for who in (owner, agent, helper):
    cv.join(who, cid)
other = cv.open_conversation("Elsewhere")
cv.join(owner, other); cv.join(agent, other)

def act(by, name, cause=None, **kw):
    return cv.record_act(actor=by, act=name, conversation=kw.pop("conversation", cid),
                         caused_by=cause, **kw)

first = cv.say(cid, owner, [text("Look into it.")])
work = cv.expect(first, of=agent, kind="result", by=owner, conversation=cid)

# A plain request, with its runs, a failure and a delegation under it.
long = "## **Please** confirm " + "the very long title " * 12 + "\n\nand more"
post = cv.say(cid, agent, [text(long)])
plain = cv.expect(post, of=owner, kind="result", by=agent, conversation=cid, caused_by=work,
                  because="Only you can say.", requires=["judgement"],
                  material=[first], detail={"options": ["a", "b"], "extra": {"n": 1.5, "z": None}})
ended = act(agent, "execution-started", plain, execution="exec-ended", runtime="claude")
act(agent, "result-returned", ended, execution="exec-ended", runtime="claude")
act(agent, "execution-started", plain, execution="exec-open", runtime="codex",
    detail={"requested_model": "m"})
act(agent, "delivery-failed", plain, because="could not reach it")
child = cv.expect(post, of=helper, kind="result", by=agent, conversation=cid, caused_by=plain)
act(agent, "work-delegated", plain, about=[child])

# A form on a post: three questions, one answered; the other two are one item.
asked = cv.say(cid, agent, [text("\n\n- Choose the next plan.")])
form = act(agent, "decision-form", work, turn=asked, because="Recorded context.",
           detail={"questions": 3, "on": asked})
questions = [
    cv.expect(asked, of=owner, kind="decision", by=agent, conversation=cid, caused_by=work,
              because="Context %d" % i,
              detail={"form": form, "index": i, "question": "Question %d?" % i,
                      "options": [{"label": "A", "consequence": "a"},
                                  {"label": "B", "consequence": "b"}]})
    for i in range(3)]
act(owner, "decision-answered", questions[1], turn=asked,
    detail={"reply": asked, "option": 1, "label": "B"})
act(owner, "expectation-met", questions[1], turn=asked)

# A form on no post yet.
loose = act(agent, "decision-form", work, detail={"questions": 1, "on": None})
cv.expect(None, of=owner, kind="decision", by=agent, conversation=cid, caused_by=work,
          detail={"form": loose, "index": 0, "question": "Where?",
                  "options": [{"label": "Here"}, {"label": "There"}]})

# A decision asked as its own post.
own = cv.say(cid, agent, [text("# Ship it?")])
cv.expect(own, of=owner, kind="decision", by=agent, conversation=cid, caused_by=work,
          because="A choice.", detail={"options": ["yes", "no"]})

# Requests with no Turn: only what addresses THAT request answers it. The owner's replies elsewhere,
# a response (`expectation-met`) and a withdrawal close it; an unrelated reply never does.
chat = cv.say(cid, agent, [text("Anything new?")])
cv.say(cid, owner, [text("Unrelated answer.")], replies_to=chat)
stays = cv.expect(None, of=owner, kind="decision", by=agent, conversation=cid, caused_by=work,
                  because="Stays owed after an unrelated reply.", detail={"options": ["x", "y"]})
resolved = cv.expect(None, of=owner, kind="decision", by=agent, conversation=cid, caused_by=work,
                     because="Resolved explicitly.", detail={"options": ["x", "y"]})
act(owner, "expectation-met", resolved, because="done")
withdrawn = cv.expect(None, of=owner, kind="decision", by=agent, conversation=cid, caused_by=work,
                      because="Withdrawn.", detail={"options": ["x", "y"]})
act(owner, "expectation-met", withdrawn, because="not needed", detail={"withdrawn": True})

# An input: its set, one mark made before the wait and one by somebody else.
fill = cv.say(cid, agent, [text("Fill this in.")])
rs = corpus.write(kind="response-set", attributed_to=agent, body={
    "post": fill, "version": fill, "part": 0, "block": "facts", "type": "form",
    "mode": "shared", "holder": None})
early = corpus.write(kind="marked-ready", attributed_to=owner, body={"answers": []})
corpus.write(body={"reason": "in the set"}, attributed_to=owner,
             link={"from": early, "to": rs, "relation": "in-response-set"})
inp = cv.expect(fill, of=owner, kind="input", by=agent, conversation=cid, caused_by=work,
                detail={"response_set": rs, "block": "facts", "part": 0,
                        "ready_before": [early], "requester": owner})
theirs = corpus.write(kind="marked-ready", attributed_to=helper, body={"answers": ["x"]})
corpus.write(body={"reason": "in the set"}, attributed_to=helper,
             link={"from": theirs, "to": rs, "relation": "in-response-set"})

# Reassigned to the owner, in another Conversation; and one taken away again.
elsewhere = cv.say(other, agent, [text("Whose is this?")])
moved = cv.expect(elsewhere, of=helper, kind="result", by=agent, conversation=other)
cv.assign(moved, owner, by=agent)
gone = cv.expect(elsewhere, of=owner, kind="result", by=agent, conversation=other)
cv.assign(gone, helper, by=agent)

live = [
    {"reference": "exec-open", "participant": agent, "conversation": cid, "runtime": "codex",
     "persona": None, "for_expectation": plain},
    {"reference": "live-named", "participant": agent, "conversation": other, "runtime": "claude",
     "persona": None, "for_expectation": questions[0]},
    {"reference": "live-unnamed", "participant": owner, "conversation": cid, "runtime": "claude",
     "persona": None, "for_expectation": None},
    {"reference": "live-elsewhere", "participant": owner, "conversation": "conv-none",
     "runtime": "claude", "persona": None, "for_expectation": None},
]
cv.active_executions = lambda conversation=None: [SimpleNamespace(**row) for row in live]
st = SimpleNamespace(corpus=corpus, cv=cv)
items = home.needs_you_items(st, at="CURSOR")
corpus.close()

# A record that names no owner.
empty = api.create_corpus(unowned)
ecv = api.brain(empty).conversations
somebody = ecv.resolve_participant("@somebody", about="no owner")
ec = ecv.open_conversation("Nobody's")
ecv.join(somebody, ec)
epost = ecv.say(ec, somebody, [text("Hello.")])
assert _owner(ecv) is None
est = SimpleNamespace(corpus=empty, cv=ecv)
nobody = {
    "items": json.dumps(home.needs_you_items(est, at="CURSOR")),
    "page": json.dumps(home.needs_you(est, before=None, limit=30, at="CURSOR")),
    "on": json.dumps(home.needs_you_on(est, epost, at="CURSOR")),
}
empty.close()
print(json.dumps({"items": json.dumps(items), "turnless": [stays, resolved, withdrawn], "live": live, "nobody": nobody, "post": epost,
                  "count": len(items["items"]),
                  "asks": sum(len(i["asks"]) for i in items["items"])}))
"###;

struct World {
    owned: PathBuf,
    unowned: PathBuf,
    said: Value,
}

fn world() -> &'static World {
    static WORLD: OnceLock<World> = OnceLock::new();
    WORLD.get_or_init(|| {
        let owned = support::changed_seed(env!("CARGO_TARGET_TMPDIR").as_ref(), "needs-you-items");
        let unowned = owned.with_file_name("unowned");
        let _ = std::fs::remove_dir_all(&unowned);
        let done = support::python()
            .arg("-c")
            .arg(PYTHON)
            .arg(&owned)
            .arg(&unowned)
            .output()
            .expect("Python starts");
        assert!(
            done.status.success(),
            "{}",
            String::from_utf8_lossy(&done.stderr)
        );
        let said = serde_json::from_slice(&done.stdout).unwrap();
        World {
            owned,
            unowned,
            said,
        }
    })
}

fn held(live: Vec<ActiveExecution>) -> Overlay {
    Overlay::from_decoded_poll_for_server(
        Some(Arc::new(live)),
        Some(Arc::new(RunObservations::default())),
        Some(Position {
            entry: u64::MAX,
            operational: u64::MAX,
            delivery: u64::MAX,
        }),
    )
}

fn read(brain: &Path, args: NeedsYouArgs) -> Result<Py, OpError> {
    let reader = Brain::open(brain).unwrap();
    let request = ReadRequest {
        args,
        cursor: None,
        limit: Some(30),
        deadline: Instant::now() + Duration::from_secs(30),
    };
    let mut answer = mentis_ops::run(&NeedsYou, &reader, ReadClass::Foreground, &request)?;
    let mut value = answer.rows.pop().unwrap().0;
    value.set("cursor", Py::str("CURSOR"));
    Ok(value)
}

fn args(mode: NeedsYouMode, overlay: Overlay) -> NeedsYouArgs {
    NeedsYouArgs {
        mode,
        views: Arc::new(Registry::new(1)),
        overlay,
    }
}

#[test]
fn what_asks_the_owner_is_python_s_item_by_item_with_every_question_s_state() {
    let world = world();
    let live: Vec<ActiveExecution> = serde_json::from_value(world.said["live"].clone()).unwrap();
    assert!(
        world.said["count"].as_u64().unwrap() >= 6 && world.said["asks"].as_u64().unwrap() >= 7,
        "{}",
        world.said
    );
    let got = read(&world.owned, args(NeedsYouMode::Items, held(live)))
        .unwrap_or_else(|e| panic!("answered here, not forwarded: {e:?}"));
    assert_eq!(got.dumps(), world.said["items"].as_str().unwrap());
}

#[test]
fn a_request_with_no_turn_is_answered_only_by_what_addresses_it() {
    let world = world();
    let ids: Vec<&str> = world.said["turnless"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    let items = world.said["items"].as_str().unwrap();
    assert!(items.contains(&format!("\"{}\"", ids[0])), "an unrelated reply must not answer it");
    assert!(!items.contains(&format!("\"{}\"", ids[1])), "an explicit resolution closes it");
    assert!(!items.contains(&format!("\"{}\"", ids[2])), "a withdrawal closes it");
}

#[test]
fn without_live_state_an_answer_that_shows_it_is_not_given() {
    let world = world();
    let got = read(&world.owned, NeedsYouArgs::new(NeedsYouMode::Items));
    assert!(matches!(got, Err(OpError::NotOwned { .. })), "{got:?}");
}

#[test]
fn a_record_that_names_no_owner_says_unknown_as_python_does() {
    let world = world();
    let post = world.said["post"].as_str().unwrap().to_owned();
    for (name, mode) in [
        ("items", NeedsYouMode::Items),
        ("page", NeedsYouMode::Page { before: None }),
        ("on", NeedsYouMode::On { post }),
    ] {
        let got = read(&world.unowned, args(mode, held(Vec::new())))
            .unwrap_or_else(|e| panic!("{name}: {e:?}"));
        assert_eq!(
            got.dumps(),
            world.said["nobody"][name].as_str().unwrap(),
            "{name}"
        );
    }
}
