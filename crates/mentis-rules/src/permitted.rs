//! What a grant may ask, and how a refusal is said: `permitted`, `worker.py:437`, and the words at
//! `web/__init__.py:3046` and `:3055`. **Python's table stays the authority.** A change there fails
//! `tests/front/test_permission_matrix.py`, and this file is held to the same generated matrix by
//! `tests/permitted_matrix.rs`. A rule changes in both or waits.
//!
//! This is rules and words, and the door applies them. It knows nothing of the mirror, or of whose
//! grant is being asked about.

/// `worker.READS`.
const READS: [&str; 13] = [
    "orient",
    "find",
    "resolve",
    "history",
    "kinds",
    "check_rendering",
    "governed",
    "owner_decisions",
    "capabilities",
    "brief",
    "recall",
    "work_overview",
    "participants",
];

/// `worker.SOURCE_READS`.
const SOURCE_READS: [&str; 5] = [
    "sources",
    "source_history",
    "source_links",
    "read_source",
    "search_sources",
];

/// `worker.ASKS`, `LADDER_ACTS` included.
const ASKS: [&str; 21] = [
    "request_decision",
    "request_input",
    "answer",
    "timer",
    "record_discovered_work",
    "return_artifact",
    "read_artifact",
    "await_work",
    "arm_detached",
    "propose_revision",
    "record_verdict",
    "propose_suitability",
    "change_workflow",
    "transfer_coordination",
    "coordinate_work",
    "workspace_objects",
    "record_material",
    "request_adoption",
    "challenge",
    "withdraw_challenge",
    "withdraw_decision",
];

/// `worker.INTERACTS`.
const INTERACTS: [&str; 2] = ["anchor", "react"];

/// `worker.HANDS_OFF`.
const HANDS_OFF: [&str; 1] = ["delegate"];

/// `worker.RESOURCES`.
const RESOURCES: [&str; 3] = ["claim_resource", "release_resource", "resources"];

/// `worker.ORGANISES`.
const ORGANISES: [&str; 6] = [
    "open_topic",
    "open_conversation",
    "summon_participant",
    "propose_material",
    "respond",
    "write_source",
];

/// Operations exposed only when the carried Work's authority names them. They are deliberately
/// absent from ordinary organising authority and from hand-started sessions' default authority.
const GOVERNED: [&str; 2] = ["initiate_release", "submit_job"];

/// WHAT EACH GOVERNED OPERATION ALLOWS, in the owner's words: what Quiet says beside the grant
/// (`GET /api/authority`). Every name in [`GOVERNED`] has its words here, so an operation added
/// there cannot be offered to the owner unexplained (the test below refuses it).
const GOVERNED_ALLOWS: [(&str, &str, &str); 2] = [
    (
        "initiate_release",
        "Deploy releases to TEST",
        "Deploy an existing release to TEST through the release tool, which runs every \
         preflight, drain, switch, smoke and recovery check itself. Never DAY-TO-DAY or \
         production: promoting a release stays yours.",
    ),
    (
        "submit_job",
        "Run jobs on linked machines",
        "Run build, test or verification jobs on your linked machines (execution nodes): a \
         pushed commit is checked out there and the job's steps run.",
    ),
];

/// The governed operations an owner may grant a Work -- (operation, short name, what it allows) --
/// in [`GOVERNED`]'s order. An operation without words is left out (and fails this crate's tests).
pub fn governed() -> Vec<(&'static str, &'static str, &'static str)> {
    GOVERNED
        .into_iter()
        .filter_map(|name| {
            GOVERNED_ALLOWS
                .iter()
                .find(|(op, _, _)| *op == name)
                .copied()
        })
        .collect()
}

/// How an owner-only act is out of a run's reach, as [`OWNER_ONLY`]'s test proves it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OwnerDoor {
    /// Done at this owner route of the server: the one-door rule refuses a worker grant there
    /// (a grant authorises `/api/worker` and nothing else), and no worker operation does it.
    Route(&'static str),
    /// Done with the server's own command line, on the server: no door of Mentis does it.
    Command(&'static str),
    /// Reached through a worker operation that refuses this target to every run
    /// (`initiate_release` with environment `production` is refused before anything starts).
    Refused(&'static str, &'static str),
}

/// WHAT ONLY THE OWNER DOES (delivery correction A2), named act by act beside [`GOVERNED_ALLOWS`]:
/// (the act, where the owner does it, the operations a run may use to propose it, how it is out of
/// a run's reach). A signpost for runs -- told in `orient`, in a run's "# What this run may do"
/// and after a one-door refusal -- and not a security boundary: the trusted-local boundary is
/// unchanged, and nothing here grants, widens or narrows anything. The test below proves that
/// every act listed is refused to a worker grant and that every proposal named is permitted.
/// Python's twin is `worker.OWNER_ONLY`.
pub const OWNER_ONLY: [(&str, &str, &[&str], OwnerDoor); 5] = [
    (
        "establish, adopt or retire governance",
        "the owner's Manage Brain",
        &["request_adoption", "propose_revision"],
        OwnerDoor::Route("/api/entries"),
    ),
    (
        "create a Magnet",
        "the owner's Magnet panel",
        &[],
        OwnerDoor::Route("/fluid/api/arrangements/home/magnets"),
    ),
    (
        "pair an execution node",
        "`mentis-server node pair`, run by the owner on the server",
        &[],
        OwnerDoor::Command("node pair"),
    ),
    (
        "deploy to DAY-TO-DAY or production",
        "the owner's release promotion; `initiate_release`, where granted, reaches TEST only",
        &[],
        OwnerDoor::Refused("initiate_release", "production"),
    ),
    (
        "grant operations to Work",
        "the owner's grant on the request",
        &[],
        OwnerDoor::Route("/api/conversations/c-1/turns"),
    ),
];

/// The operation a run asks the owner with, for any owner-only act.
pub const OWNER_ASK: &str = "request_decision";

/// [`OWNER_ONLY`] as one line, in the words a run is told (Python's `worker.owner_only_line`).
pub fn owner_only_line() -> String {
    let acts: Vec<String> = OWNER_ONLY
        .iter()
        .map(|(act, place, proposals, _)| {
            let named: Vec<String> = proposals.iter().map(|op| format!("`{op}`")).collect();
            if named.is_empty() {
                format!("{act} ({place})")
            } else {
                format!("{act} ({place}; you may propose with {})", named.join(" or "))
            }
        })
        .collect();
    format!(
        "{}. To have one done, ask the owner with `{OWNER_ASK}`.",
        acts.join("; ")
    )
}

/// The acts a `POST /api/entries/<id>/<verb>` does that establish, adopt, place or retire
/// governance -- the owner's Manage Brain route (`web/__init__.py` "The standing acts"). An
/// edit, a deletion, a support or a derivation of an entry is not among them.
const GOVERNANCE_VERBS: [&str; 13] = [
    "establish",
    "establish-replacement",
    "adopt",
    "request-adoption",
    "decline",
    "withdraw-challenge",
    "supersede",
    "propose-supersession",
    "dispute",
    "set-aside",
    "revise",
    "place",
    "unplace",
];

/// One [`OWNER_ONLY`] act in one line, as a refusal names it (delivery correction A2, follow-up
/// FU-3): the act in the list's own words, where the owner does it, how a run may propose it,
/// and the ask. Python's twin is `worker.owner_act_line`.
pub fn owner_act_line(act: &str) -> Option<String> {
    let (act, place, proposals, _) = OWNER_ONLY.iter().find(|(name, ..)| *name == act)?;
    let named: Vec<String> = proposals.iter().map(|op| format!("`{op}`")).collect();
    let propose = if named.is_empty() {
        String::new()
    } else {
        format!("; you may propose with {}", named.join(" or "))
    };
    Some(format!(
        "{act}: the owner does this ({place}){propose}. To have it done, ask the owner with \
         `{OWNER_ASK}`."
    ))
}

/// The owner-only act a request at `method` `path` would itself do, when the path ALONE says so
/// (COORD Q5; review CR4-2): a POST at `/api/entries/<id>/<governance verb>` or at the Magnet
/// creation route is that act and nothing else, so the one-door refusal of a grant there is told
/// the line [`owner_act_line`] says for it. `None` for every other request, whose refusal keeps
/// the pointer alone -- including the owner's routes whose act depends on the body: a POST to
/// `/api/entries` also records a plain note, finding or candidate (without `establish`), and a
/// POST to `/api/conversations/<id>/turns` also says a Turn that grants nothing. The door never
/// reads a body to refuse, so neither can be told apart here, and a wrong act would misdirect
/// the run. Python's twin is `worker.owner_act_at`.
pub fn owner_act_at(method: &str, path: &str) -> Option<String> {
    if method != "POST" {
        return None;
    }
    let path = path.split('?').next().unwrap_or(path);
    let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    let act = match parts.as_slice() {
        ["api", "entries", id, verb] if !id.is_empty() && GOVERNANCE_VERBS.contains(verb) => {
            "establish, adopt or retire governance"
        }
        ["fluid", "api", "arrangements", key, "magnets"] if !key.is_empty() => "create a Magnet",
        _ => return None,
    };
    owner_act_line(act)
}

/// The line for the owner-only act a worker operation refuses itself (`OwnerDoor::Refused`):
/// `initiate_release` to anything but TEST. Python's twin is `worker.owner_act_refused_by`.
pub fn owner_act_refused_by(op: &str) -> Option<String> {
    OWNER_ONLY
        .iter()
        .find(|(_, _, _, door)| matches!(door, OwnerDoor::Refused(name, _) if *name == op))
        .and_then(|(act, ..)| owner_act_line(act))
}

/// `worker.DEEP_DIVE`, `RESUME_INTAKE`, `ATTACH_FOLLOW_UP`, `COORDINATE`.
const DEEP_DIVE: &str = "deep_dive";
const RESUME_INTAKE: &str = "resume_intake";
const ATTACH_FOLLOW_UP: &str = "attach_follow_up";
const COORDINATE: &str = "coordinate";

/// `worker.SESSION_SCOPE`.
const SESSION_SCOPE: &str = "manual-session";

/// `worker.AUTHORITY` (`ORGANISES + (COORDINATE,)`): the `operations` a hand-started session's
/// grant carries (`authority._session_shape`).
pub fn authority() -> Vec<String> {
    ORGANISES
        .into_iter()
        .chain([COORDINATE])
        .map(str::to_owned)
        .collect()
}

/// `worker.SESSION_ACTS`.
const SESSION_ACTS: [&str; 4] = [
    "record_request",
    "record_outcome",
    "take_up",
    "contribute",
];

/// `worker.SESSION_CARRIED`: what only a MARS run identity gives meaning to. Every other carried
/// op is a session's under a request it carries (`worker.SESSION_CARRIED_UNDER`).
const SESSION_CARRIED: [&str; 1] = ["arm_detached"];
/// A governed operation offered conditionally to a hand-started session. The surface grants no
/// execution authority: the writer requires `under` and re-reads that Work's authority in force.
const SESSION_CONDITIONAL: [&str; 1] = ["submit_job"];

/// `magnet.scope.MAY_CALL`: what a Magnet-scoped execution may call, whichever kind it is.
const MAGNET_MAY_CALL: [&str; 18] = [
    "orient",
    "resolve",
    "history",
    "kinds",
    "capabilities",
    "check_rendering",
    "read_artifact",
    "respond",
    "request_decision",
    "request_input",
    "answer",
    "react",
    "anchor",
    "record_discovered_work",
    "return_artifact",
    "claim_resource",
    "release_resource",
    "resources",
];

/// `magnet.scope.PREFIX`: a scope naming a Magnet, and whether its kind is the conversation one,
/// which alone also holds `OUTSIDE_READS` (the source reads).
const MAGNET_PREFIXES: [(&str, bool); 2] = [("magnet:", true), ("magnet-synthesis:", false)];

/// `magnet.scope.parsed(scope)`'s kind: `Some(true)` for a conversation exchange, `Some(false)` for
/// a synthesis, `None` for a scope that is not Magnet-scoped. Whether the id is readable doesn't
/// change what is permitted (a malformed one is still narrowed, and refused per target).
pub fn magnet_kind(scope: &str) -> Option<bool> {
    MAGNET_PREFIXES
        .iter()
        .find(|(prefix, _)| scope.starts_with(prefix))
        .map(|(_, conversation)| *conversation)
}

/// `worker.TRANSIENT_SCOPE`: a Quick Ask's. The mirror holds it (M3), and the door forwards every
/// op of it but `read_artifact`, because `note_deleted_reads` is Python's.
pub const TRANSIENT_SCOPE: &str = "transient-read";

/// `web/__init__.py:3046`: a token held for another corpus.
pub const OTHER_CORPUS_WORDS: &str = "this question needs a live worker grant for this corpus";

/// What every dispatched execution holds, whatever its scope. `worker.FOLLOWS_UP` among it: every
/// run may hand the owner's follow-up to work its own Participant carries, and Python asks the
/// narrower question -- whose work it is -- once the door has forwarded it.
fn base() -> impl Iterator<Item = &'static str> {
    READS
        .into_iter()
        .chain(SOURCE_READS)
        .chain(ASKS)
        .chain(INTERACTS)
        .chain(HANDS_OFF)
        .chain([ATTACH_FOLLOW_UP])
        .chain(RESOURCES)
}

/// `permitted("organising", operations)`, with `None` as `OPERATIONS`.
fn organising(operations: Option<&[&str]>) -> Vec<&'static str> {
    let Some(operations) = operations else {
        return base()
            .chain(ORGANISES)
            .chain([DEEP_DIVE, RESUME_INTAKE])
            .collect();
    };
    let held: Vec<&'static str> = ORGANISES
        .into_iter()
        .filter(|name| operations.contains(name))
        .collect();
    let governed: Vec<&'static str> = GOVERNED
        .into_iter()
        .filter(|name| operations.contains(name))
        .collect();
    let dives = held.contains(&"open_conversation");
    let coordinates = operations.contains(&COORDINATE);
    base()
        .chain(held)
        .chain(governed)
        .chain(dives.then_some(DEEP_DIVE))
        .chain(coordinates.then_some(RESUME_INTAKE))
        .collect()
}

/// `worker.permitted`: the same names in the same order. `None` for `operations` is a grant that
/// doesn't carry any, which isn't the same as an empty list.
pub fn permitted(scope: Option<&str>, operations: Option<&[String]>) -> Vec<&'static str> {
    let names: Option<Vec<&str>> = operations.map(|held| held.iter().map(String::as_str).collect());
    let names = names.as_deref();
    match scope {
        Some(TRANSIENT_SCOPE) => READS
            .into_iter()
            .chain(SOURCE_READS)
            .chain(["read_artifact"])
            .collect(),
        // `AUTHORITY if operations is None else operations`, which isn't `OPERATIONS`: every
        // organising name is held, and the two derived from them follow.
        Some(SESSION_SCOPE) => {
            let authority: Vec<&str> = ORGANISES.into_iter().chain([COORDINATE]).collect();
            organising(Some(names.unwrap_or(&authority)))
                .into_iter()
                .filter(|name| !SESSION_CARRIED.contains(name) && *name != "submit_job")
                .chain(SESSION_CONDITIONAL)
                .chain(SESSION_ACTS)
                .collect()
        }
        // `magnet.scope.narrowed(confined, permitted("organising", operations))`: an
        // intersection, in the request's order, so it widens nothing.
        Some(scope) if magnet_kind(scope).is_some() => {
            let conversation = magnet_kind(scope) == Some(true);
            organising(names)
                .into_iter()
                .filter(|name| {
                    MAGNET_MAY_CALL.contains(name) || (conversation && SOURCE_READS.contains(name))
                })
                .collect()
        }
        Some("intake" | "organising") => organising(names),
        _ => base().collect(),
    }
}

/// Whether Rust can say `repr(text)`: printable ASCII only. Anything else, the door forwards, and
/// Python words it. A quote or a backslash is printable, and [`repr`] says those.
pub fn repr_is_simple(text: &str) -> bool {
    text.bytes().all(|b| (0x20..0x7f).contains(&b))
}

/// `repr(text)`, for text [`repr_is_simple`] accepts.
fn repr(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::with_capacity(text.len() + 2);
    out.push(quote);
    for c in text.chars() {
        if c == '\\' || c == quote {
            out.push('\\');
        }
        out.push(c);
    }
    out.push(quote);
    out
}

/// The refusal at `web/__init__.py:3055`, with `repr` of `op`, of `scope` and of `sorted(allowed)`.
/// `op` and `scope` are ones [`repr_is_simple`] accepts: the door forwards any other.
pub fn not_permitted_words(op: &str, scope: Option<&str>, allowed: &[&str]) -> String {
    let mut sorted = allowed.to_vec();
    sorted.sort_unstable();
    let shown: Vec<String> = sorted.iter().map(|name| repr(name)).collect();
    let op = repr(op);
    let scope = scope.map_or_else(|| "None".to_owned(), repr);
    let may = shown.join(", ");
    format!(
        "{op} is not admissible for this execution. It was dispatched with scope {scope}, which \
         may [{may}]. If the work needs someone else's role, hand it to them with `delegate`; if \
         it needs anything else listed here, return the need. This is the record telling you what \
         this run may not do -- not a malfunction, and not a reason to reach the record another \
         way. You run as the owner, so other routes exist; taking one because this said no would \
         record this as the owner's own act, under an author nobody observed. Report what you \
         could not do."
    )
}

/// `json.dumps(words)`.
fn json_text(words: &str) -> String {
    let mut out = String::with_capacity(words.len() + 2);
    out.push('"');
    for c in words.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            ' '..='~' => out.push(c),
            _ => {
                let mut units = [0u16; 2];
                for unit in c.encode_utf16(&mut units) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
        }
    }
    out.push('"');
    out
}

/// The whole 403 body of the door's "not admissible" refusal: [`not_permitted_words`] and the fields
/// Python's door raises it with (`web._routes`, `NotPermitted(op=, boundary="scope", why=, recovery=,
/// who=)`), as `mentis.refusal.body` answers a structured refusal. Same preconditions as the words.
pub fn not_permitted_body(op: &str, scope: Option<&str>, allowed: &[&str]) -> String {
    let words = not_permitted_words(op, scope, allowed);
    let why = format!(
        "{} is not among the operations scope {} admits",
        repr(op),
        scope.map_or_else(|| "None".to_owned(), repr)
    );
    let mut recovery = Vec::new();
    if allowed.contains(&"contribute") {
        recovery.push("contribute(kind, text): a hand-started session keeps what it found without a request");
    }
    if allowed.contains(&"delegate") {
        recovery.push("delegate the work to whoever's role it is");
    }
    recovery.push("return the need in your answer");
    let recovery: Vec<String> = recovery.into_iter().map(json_text).collect();
    // `op or None`.
    let op = if op.is_empty() { "null".to_owned() } else { json_text(op) };
    format!(
        "{{\"error\": {}, \"kind\": \"PermissionError\", \"refusal\": {{\"op\": {op}, \
         \"boundary\": \"scope\", \"why\": {}, \"recovery\": [{}], \"who\": {}}}}}",
        json_text(&words),
        json_text(&why),
        recovery.join(", "),
        json_text("the owner, by asking for the work under a request that grants it"),
    )
}

/// The 403's body, `web/__init__.py:7104`. `NotPermitted` is a `PermissionError`, and that `except`
/// says the base class's name whichever was raised, so both refusals carry this `kind`.
pub fn refused_body(words: &str) -> String {
    format!(
        "{{\"error\": {}, \"kind\": \"PermissionError\"}}",
        json_text(words)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_repr_quotes_as_python_s_does() {
        assert_eq!(repr("plain"), "'plain'");
        assert_eq!(repr("it's"), "\"it's\"");
        assert_eq!(repr("say \"x\""), "'say \"x\"'");
        assert_eq!(repr("it's \"x\""), "'it\\'s \"x\"'");
        assert_eq!(repr("a\\b"), "'a\\\\b'");
    }

    #[test]
    fn only_printable_ascii_is_simple() {
        assert!(repr_is_simple("it's \"a\\b\" ~"));
        assert!(repr_is_simple(""));
        assert!(!repr_is_simple("caf\u{e9}"));
        assert!(!repr_is_simple("a\nb"));
        assert!(!repr_is_simple("\u{7f}"));
    }

    #[test]
    fn a_refusal_s_body_is_python_s_shape() {
        assert_eq!(
            refused_body(OTHER_CORPUS_WORDS),
            "{\"error\": \"this question needs a live worker grant for this corpus\", \
             \"kind\": \"PermissionError\"}"
        );
        assert_eq!(
            refused_body("a\"b\\c\u{e9}"),
            "{\"error\": \"a\\\"b\\\\c\\u00e9\", \"kind\": \"PermissionError\"}"
        );
    }

    #[test]
    fn release_is_only_on_a_carried_work_s_explicit_authority() {
        let plain = permitted(Some("organising"), Some(&["coordinate".into()]));
        assert!(!plain.contains(&"initiate_release"));
        let release = permitted(
            Some("organising"),
            Some(&["coordinate".into(), "initiate_release".into()]),
        );
        assert!(release.contains(&"initiate_release"));
        assert!(!permitted(Some(SESSION_SCOPE), None).contains(&"initiate_release"));
        assert!(!permitted(Some("worker"), None).contains(&"initiate_release"));
    }

    /// batch E (E-1): the owner is offered every governed operation, each with what it allows.
    #[test]
    fn every_governed_operation_says_what_it_allows() {
        let offered = governed();
        assert_eq!(
            offered.iter().map(|(op, _, _)| *op).collect::<Vec<_>>(),
            GOVERNED.to_vec()
        );
        assert!(
            offered
                .iter()
                .all(|(_, name, allows)| !name.is_empty() && allows.len() > 40)
        );
    }

    /// rev2 F1: a node job runs commands on a node, so it is held only on the Work's explicit
    /// authority, never by every dispatched run or a hand-started session.
    #[test]
    fn a_node_job_is_only_on_a_carried_work_s_explicit_authority() {
        assert!(!permitted(Some("worker"), None).contains(&"submit_job"));
        assert!(!permitted(Some("organising"), Some(&["respond".into()])).contains(&"submit_job"));
        assert!(!permitted(Some("organising"), None).contains(&"submit_job"));
        assert!(permitted(Some(SESSION_SCOPE), None).contains(&"submit_job"));
        assert!(
            permitted(Some("organising"), Some(&["submit_job".into()])).contains(&"submit_job")
        );
    }

    /// Every grant a run can be minted with: each scope, with no operations, every organising and
    /// governed operation, and the default.
    fn every_run_grant() -> Vec<Vec<&'static str>> {
        let all: Vec<String> = ORGANISES
            .into_iter()
            .chain([COORDINATE])
            .chain(GOVERNED)
            .map(str::to_owned)
            .collect();
        let mut out = Vec::new();
        for scope in [
            None,
            Some("worker"),
            Some("organising"),
            Some("intake"),
            Some(SESSION_SCOPE),
            Some(TRANSIENT_SCOPE),
            Some("magnet:ent-m"),
            Some("magnet-synthesis:ent-m"),
        ] {
            out.push(permitted(scope, None));
            out.push(permitted(scope, Some(&[])));
            out.push(permitted(scope, Some(&all)));
        }
        out
    }

    /// Delivery correction A2: every owner-only act is out of every run grant's reach, and every
    /// proposal path it names -- and the ask -- is permitted to the plainest worker grant. The
    /// acts are tried through the real native front with a worker grant, and the proposals run
    /// through their real handlers, in `mentis-server/tests/owner_only_front.rs` (CR2-3).
    #[test]
    fn every_owner_only_act_is_refused_to_a_run_and_every_proposal_is_permitted() {
        let worker = permitted(Some("worker"), None);
        assert!(worker.contains(&OWNER_ASK));
        for (act, place, proposals, door) in OWNER_ONLY {
            assert!(!act.is_empty() && !place.is_empty());
            for op in proposals {
                assert!(worker.contains(op), "{act}: proposal {op} is not permitted");
            }
            match door {
                // One door: a run's grant authorises `/api/worker` and nothing else, so a route
                // of the owner's is refused to it there (`front::connection::door_refuses`, tested
                // in mentis-server), and no operation of that door is named like it.
                OwnerDoor::Route(path) => {
                    assert_ne!(path, "/api/worker", "{act}");
                    assert!(path.starts_with("/api/") || path.starts_with("/fluid/api/"), "{act}");
                }
                OwnerDoor::Command(command) => {
                    let op = command.replace(' ', "_");
                    assert!(every_run_grant().iter().all(|held| !held.contains(&op.as_str())), "{act}");
                }
                // The operation may be granted, and it refuses the target itself
                // (`front::release::checked`, tested in mentis-server).
                OwnerDoor::Refused(op, target) => {
                    assert!(GOVERNED.contains(&op), "{act}");
                    assert!(!target.is_empty());
                }
            }
        }
        // No run grant holds an operation that establishes, places or adopts anything, creates a
        // Magnet, pairs a node or grants authority: the names the owner's doors use are not
        // worker operations.
        for held in every_run_grant() {
            for op in [
                "establish", "adopt", "place", "retire", "create_magnet", "magnet_create",
                "pair", "node_pair", "promote", "deploy", "grant", "grant_authority",
            ] {
                assert!(!held.contains(&op), "{op} in {held:?}");
            }
        }
    }

    /// FU-3, narrowed by CR4-2: a one-door refusal of a request whose path alone says it would do
    /// an owner-only act names that act in the list's own words; any other request gets no act
    /// (its refusal keeps the pointer), the owner's body-dependent routes included.
    /// The governance line is pinned in both twins (`test_continuation_authority.py`).
    #[test]
    fn a_refused_owner_act_is_named_in_the_list_s_own_words() {
        assert_eq!(
            owner_act_line("establish, adopt or retire governance").as_deref(),
            Some(
                "establish, adopt or retire governance: the owner does this (the owner's Manage \
                 Brain); you may propose with `request_adoption` or `propose_revision`. To have \
                 it done, ask the owner with `request_decision`."
            )
        );
        assert_eq!(
            owner_act_line("create a Magnet").as_deref(),
            Some(
                "create a Magnet: the owner does this (the owner's Magnet panel). To have it \
                 done, ask the owner with `request_decision`."
            )
        );
        assert!(owner_act_line("an act nobody listed").is_none());
        for (act, _, _, door) in OWNER_ONLY {
            let line = owner_act_line(act).unwrap();
            assert!(line.starts_with(&format!("{act}: the owner does this (")), "{line}");
            assert!(!line.contains('\n'));
            match door {
                // The owner's own route, posted to, names the act where the path alone is the
                // act (the Magnet creation route); read, it never does. The two routes whose act a
                // body decides (`/api/entries` also records a plain note, finding or candidate; a
                // Turn need not grant) name none: the door does not read bodies (CR4-2).
                OwnerDoor::Route(path) => {
                    let body_decides = ["/api/entries", "/api/conversations/c-1/turns"].contains(&path);
                    let expected = if body_decides { None } else { Some(line.as_str()) };
                    assert_eq!(owner_act_at("POST", path).as_deref(), expected, "{act}");
                    assert_eq!(owner_act_at("POST", &format!("{path}?x=1")).as_deref(), expected, "{act}");
                    assert_eq!(owner_act_at("GET", path), None, "{act}");
                }
                OwnerDoor::Command(_) => {}
                OwnerDoor::Refused(op, _) => {
                    assert_eq!(owner_act_refused_by(op).as_deref(), Some(line.as_str()), "{act}");
                }
            }
        }
        // The owner's routes on real records.
        let governance = owner_act_line("establish, adopt or retire governance").unwrap();
        for path in [
            "/api/entries/ent-0123456789ab/adopt",
            "/api/entries/ent-0123456789ab/place",
            "/api/entries/ent-0123456789ab/establish",
            "/api/entries/ent-0123456789ab/supersede",
            "/api/entries/ent-0123456789ab/revise",
        ] {
            assert_eq!(owner_act_at("POST", path).as_deref(), Some(governance.as_str()), "{path}");
        }
        assert_eq!(
            owner_act_at("POST", "/fluid/api/arrangements/arr-7/magnets").as_deref(),
            owner_act_line("create a Magnet").as_deref()
        );
        // Not an owner-only act by its path alone: the pointer alone. Among them the owner's two
        // body-dependent routes (CR4-2): a POST to `/api/entries` may record a plain note, finding
        // or governance candidate, and a POST to a Conversation's turns may grant nothing.
        for (method, path) in [
            ("POST", "/api/entries"),
            ("POST", "/api/entries?x=1"),
            ("POST", "/api/conversations/c-9f3a/turns"),
            ("POST", "/api/conversations/c-9f3a/turns?x=1"),
            ("GET", "/api/pulse"),
            ("GET", "/api/entries/ent-0123456789ab"),
            ("POST", "/api/conversations"),
            ("POST", "/api/entries/ent-0123456789ab/edit"),
            ("POST", "/api/entries/ent-0123456789ab/delete"),
            ("POST", "/fluid/api/arrangements/home"),
            ("POST", "/fluid/api/arrangements/home/magnets/mag-1/remove"),
            ("POST", "/api/worker"),
            ("GET", "/api/conversations/c-9f3a/turns"),
        ] {
            assert_eq!(owner_act_at(method, path), None, "{method} {path}");
        }
        assert!(owner_act_refused_by("submit_job").is_none());
    }

    #[test]
    fn the_owner_only_line_names_each_act_where_the_owner_does_it() {
        let line = owner_only_line();
        for (act, place, proposals, _) in OWNER_ONLY {
            assert!(line.contains(act) && line.contains(place), "{line}");
            for op in proposals {
                assert!(line.contains(&format!("`{op}`")), "{line}");
            }
        }
        assert!(!line.contains('\n'));
        assert!(line.ends_with("ask the owner with `request_decision`."));
        // Pinned in both twins (`tests/test_continuation_authority.py::OWNER_ONLY_LINE`).
        assert_eq!(
            line,
            "establish, adopt or retire governance (the owner's Manage Brain; you may propose with \
             `request_adoption` or `propose_revision`); create a Magnet (the owner's Magnet panel); \
             pair an execution node (`mentis-server node pair`, run by the owner on the server); deploy \
             to DAY-TO-DAY or production (the owner's release promotion; `initiate_release`, where \
             granted, reaches TEST only); grant operations to Work (the owner's grant on the request). \
             To have one done, ask the owner with `request_decision`."
        );
    }
}
