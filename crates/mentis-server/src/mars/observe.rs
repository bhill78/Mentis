//! DELIVERY OBSERVABILITY (design O1, amendments A-1 and A-8): what a run was planned to be given,
//! what bytes were actually handed to MARS, and how the record says so -- without changing one
//! byte of any prompt.
//!
//! Three records per run, append-only, none rewriting a hashed act:
//! 1. the PLAN, `delivery_plan` in the start act's detail, written before the session opens;
//! 2. the SENT RECEIPT, a `prompt-sent` act appended right after the `session/prompt` request was
//!    written to the MARS transport without error ([`receipt_hook`], called once the link's writer
//!    has written and flushed it);
//! 3. the OUTCOME, the run's end act as before, which also carries the receipt's digest
//!    (`sent_digest`, kept in memory, so a failed receipt write shows as "prompt-sent missing,
//!    end act has digest") and what the run retrieved through Mentis's tools (`retrieval`).
//!
//! RETENTION (A-8): everything recorded here is a digest, a size, an id, a fixed label, a count or
//! a reason code. No prompt text, no headings, no condition text (a condition is its placement
//! link id, digest and length; the text stays in the Brain's link), no question (its digest).
//! `met_by` is bounded to 10 words of at most 32 characters, as the delivery table already holds.

use mentis_ops::compose::{Composition, Delivery, Level, Piece, reasons};
use mentis_record::pyjson::{self, Py};
use mentis_record::write::{ActRecord, Writer};
use serde_json::{Value, json};

use super::admission::Authored;
use super::manifest::{Manifest, sha256_hex};

/// The act a sent prompt is receipted by.
pub const PROMPT_SENT: &str = "prompt-sent";

/// What assembly knew of the prompt, handed to the lifecycle beside the strings it sends.
#[derive(Clone, Debug, Default)]
pub struct Observed {
    /// The full prompt's spans, `None` where it was not assembled with them.
    pub full: Option<Manifest>,
    /// The continuation's spans, where there is a continuation.
    pub continuation: Option<Manifest>,
    /// The `delivery_plan` for the start act.
    pub plan: Option<Py>,
    /// The governing ids the run's grant carries as `delivered` -- what the composition sent says
    /// governs it, the same in the full prompt and the continuation (delivery correction R1/R3).
    /// Kept on the `prompt-sent` receipt, so the record shows the grant's `delivered` came from
    /// the composition whose sending it receipts (A-1).
    pub delivered: Vec<String>,
}

/// Where a component came from, as a fixed word.
fn origin(component: &mentis_ops::compose::Component) -> &'static str {
    if component.activity.as_deref().is_some_and(|a| !a.is_empty()) {
        "activity"
    } else if matches!(component.tier, Some("adopted" | "experience")) {
        "knowledge"
    } else if component.source_kind.ends_with("orientation") {
        "orientation"
    } else if component.scope == "invocation:persona" {
        "persona"
    } else if component.scope.starts_with("persona:") {
        "persona-carried"
    } else if component.scope == "invocation:named" {
        "named"
    } else if component.scope.starts_with("conversation:") {
        "conversation"
    } else if component.scope == "whole-brain" {
        "whole-brain"
    } else {
        "other"
    }
}

/// The code for each reason `condense` states (`mentis_ops::compose::reasons`, the producer's
/// own constants, so a reworded reason changes both or neither; review CR4-3). A recorded `why`
/// opens with the reason: a stated-reference `why` goes on with `STATED_SUFFIX`, and an
/// unrecognised level's with the level itself. Everything in `reasons::ALL` is here, and
/// `every_reason_the_composition_states_has_a_named_code` proves it.
const REASON_CODES: [(&str, &str); 13] = [
    (reasons::STEP_CARRIED, "step-carried"),
    (reasons::NOT_GOVERNING, "not-governing"),
    (reasons::PERSONA_WORN, "persona"),
    (reasons::NAMED, "named"),
    (reasons::KNOWN, "known"),
    (reasons::PLACEMENT_NONE, "placement-none"),
    (reasons::PLACEMENT_FULL, "placement-full"),
    (reasons::PLACEMENT_REFERENCE, "placement-reference"),
    // F4 (lane F): overlap is evidence, never proof; the condition is stated complete.
    (reasons::NOT_ESTABLISHED, "applicability-not-established"),
    // The stated-reference reasons (`Delivery::stated`): a placement that cannot be read as
    // declared goes by reference, and the line says why.
    (reasons::CONDITION_NOT_TEXT, "condition-not-text"),
    (reasons::CONDITIONAL_EMPTY, "conditional-empty"),
    (reasons::LEVEL_UNRECOGNISED, "level-unrecognised"),
    (reasons::LEVEL_NOT_TEXT, "level-not-text"),
];

/// The preserved build's wording (CUR+O), kept so its records still read. Nothing states these
/// any more; they are openings of sentences that were recorded.
const PRESERVED_REASON_CODES: [(&str, &str); 4] = [
    ("placed conditional, but no condition", "conditional-empty"),
    ("its condition is longer than", "condition-too-long"),
    ("the question meets its condition", "condition-met"),
    ("placed conditional, and nothing says", "conditional"),
];

/// Why a level was decided, as a reason code (the stated sentence stays in the delivery table).
/// Every reason `condense` states has a code here (FU-2; [`REASON_CODES`]): a conditional entry's
/// "applicability not established" (F4, `NOT_ESTABLISHED`) and each reason a placement that
/// cannot be read goes by reference with that stated. `other` is only a reason this table has
/// never seen.
fn level_reason(delivery: &Delivery) -> &'static str {
    let why = delivery.why.as_str();
    if delivery.level == Level::Reference && !delivery.projects.is_empty() {
        return "other-projects";
    }
    REASON_CODES
        .iter()
        .chain(PRESERVED_REASON_CODES.iter())
        .find(|(opening, _)| why.starts_with(opening))
        .map_or("other", |(_, code)| code)
}

/// A withheld row's reason, as a code.
fn withheld_reason(why: &str) -> &'static str {
    if why == "not in this record" {
        "not-in-record"
    } else if why == "superseded" {
        "superseded"
    } else if why.contains("conversations are named") {
        "conversation-contents"
    } else if why.contains("earlier contributions not included") {
        "orientation-contributions"
    } else {
        "other"
    }
}

/// The leading count in a withheld reason ("12 earlier contributions ..."), where it has one.
fn leading_count(why: &str) -> Option<i64> {
    let digits: String = why.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

/// `met_by` bounded as every record keeps it (A-8): `compose::bounded_met_by`.
fn bounded_words(words: &[String]) -> Py {
    mentis_ops::compose::bounded_met_by(words)
}

/// The composition part of a run's `delivery_plan`: per composed component what it is, where it
/// came from, the level it crosses at and why (code), what it rendered as (characters and
/// digest, and the group of the shared reference line), the withheld rows, the conflict count,
/// whether the knowledge channel was read, and the cuts composition makes at their source.
pub fn plan_components(composition: &Composition, deliveries: &[Delivery], pieces: &[Piece]) -> Py {
    let mut components = Vec::new();
    let mut links = Vec::new();
    let mut first_line_cuts = 0;
    let mut references = Vec::new();
    for ((c, d), piece) in composition.components.iter().zip(deliveries).zip(pieces) {
        let mut row = pyjson::dict([
            ("id", Py::opt_str(c.source_id.as_deref())),
            ("kind", Py::str(&c.source_kind)),
            ("scope", Py::str(&c.scope)),
            ("origin", Py::str(origin(c))),
            ("level", Py::str(d.level.name())),
            ("level_why", Py::str(level_reason(d))),
            ("level_why_sha256", Py::str(sha256_hex(&d.why))),
            ("rendered_chars", Py::int(piece.text.chars().count())),
            ("rendered_sha256", Py::str(sha256_hex(&piece.text))),
        ]);
        if let Some(group) = piece.group {
            row.set("group", Py::str(group));
        }
        if let Some(tier) = c.tier {
            row.set("tier", Py::str(tier));
        }
        if let Some(activity) = c.activity.as_deref() {
            row.set("activity", Py::str(activity));
        }
        if let Some(condition) = d.condition.as_deref().filter(|c| !c.is_empty()) {
            row.set(
                "condition",
                pyjson::dict([
                    ("link", Py::opt_str(d.link.as_deref())),
                    ("chars", Py::int(condition.chars().count())),
                    ("sha256", Py::str(sha256_hex(condition))),
                ]),
            );
        }
        if let Some(link) = d.link.as_deref() {
            row.set("placement_link", Py::str(link));
            if !links.iter().any(|known: &String| known == link) {
                links.push(link.to_owned());
            }
        }
        if !d.met_by.is_empty() {
            row.set("met_by", bounded_words(&d.met_by));
        }
        if !d.projects.is_empty() {
            row.set(
                "projects",
                Py::List(d.projects.iter().map(Py::str).collect()),
            );
        }
        components.push(row);
        let offered = matches!(c.tier, Some("adopted" | "experience"));
        if offered
            && c.source_id.is_some()
            && mentis_ops::python::first_line(&c.text, 160) != mentis_ops::python::strip(&c.text)
        {
            first_line_cuts += 1;
        }
        if let (Some(id), Level::Conditional | Level::Reference) = (c.source_id.as_deref(), d.level)
        {
            references.push(pyjson::dict([
                ("id", Py::str(id)),
                ("via", Py::str(d.level.name())),
                ("read", Py::str("resolve")),
                // Not checked against this recipient's grant here: what its tools may resolve
                // is decided at the door when it asks.
                ("accessible", Py::str("unknown")),
            ]));
        }
    }
    let mut withheld = Vec::new();
    let mut orientation_contributions = 0;
    for row in &composition.withheld {
        let why = row.get("why").and_then(Py::as_str).unwrap_or_default();
        let reason = withheld_reason(why);
        if reason == "orientation-contributions" {
            orientation_contributions += leading_count(why).unwrap_or(0);
        }
        let mut kept = pyjson::dict([
            ("kind", row.get("kind").cloned().unwrap_or(Py::None)),
            ("id", row.get("id").cloned().unwrap_or(Py::None)),
            ("reason", Py::str(reason)),
            ("why_sha256", Py::str(sha256_hex(why))),
        ]);
        if let Some(scope) = row.get("scope") {
            kept.set("scope", scope.clone());
        }
        if let Some(successor) = row.get("superseded_by") {
            kept.set("superseded_by", successor.clone());
        }
        if let Some(count) = leading_count(why) {
            kept.set("count", Py::int(count));
        }
        withheld.push(kept);
    }
    pyjson::dict([
        ("components", Py::List(components)),
        ("withheld", Py::List(withheld)),
        ("conflicts", Py::int(composition.conflicts.len())),
        (
            "knowledge_unread",
            Py::Bool(composition.knowledge_unread.is_some()),
        ),
        (
            "placement_links",
            Py::List(links.iter().map(Py::str).collect()),
        ),
        (
            "cuts",
            pyjson::dict([
                ("knowledge_first_line", Py::int(first_line_cuts)),
                // Counted where each orientation post line is made (`orientation.rs`).
                (
                    "orientation_lines",
                    Py::int(composition.orientation_lines_cut),
                ),
                (
                    "orientation_contributions",
                    Py::int(orientation_contributions),
                ),
            ]),
        ),
        ("references", Py::List(references)),
    ])
}

/// The record ids a block of the prompt names on its own lines (`- <id> ...`), each with whether
/// the block itself says it is not available; ids only, nothing of the lines.
fn listed(block: &str, via: &str) -> Vec<Py> {
    let mut out = Vec::new();
    for line in block.lines() {
        let Some(rest) = line.strip_prefix("- ") else {
            continue;
        };
        let id: String = rest
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .collect();
        if !(id.starts_with("ent-") || id.starts_with("opr-")) {
            continue;
        }
        let gone = rest.contains("NOT AVAILABLE") || rest.contains(": DELETED since");
        out.push(pyjson::dict([
            ("id", Py::str(id)),
            ("via", Py::str(via)),
            ("read", Py::str("resolve")),
            (
                "accessible",
                if gone {
                    Py::Bool(false)
                } else {
                    Py::str("unknown")
                },
            ),
        ]));
    }
    out
}

fn note_digest(text: &str) -> Py {
    if text.is_empty() {
        return Py::None;
    }
    pyjson::dict([
        ("chars", Py::int(text.chars().count())),
        ("sha256", Py::str(sha256_hex(text))),
    ])
}

/// A run's `delivery_plan`: what it was composed to be given, decided before its session opens.
/// `composed` is the governance composition (a composition that fails refuses the start, F5, so
/// there is no other mode); `question` the words governance was composed for (recorded as a
/// digest); `cuts` what prompt assembly shortened.
pub fn delivery_plan(
    composed: &super::governance::Composed,
    authored: &Authored,
    question: &str,
    prompt: &super::prompt::Composition,
) -> Py {
    let mut plan = composed.plan.clone();
    plan.set("mode", Py::str("composed"));
    // The cuts prompt assembly made, beside composition's, each counted where it is made (see
    // impl\O\CUT-AUDIT.md): the posts block's and the reply target's openings by admission
    // (`Noted`), null only where that note was not read.
    let mut cuts = plan.get("cuts").cloned().unwrap_or(Py::Dict(Vec::new()));
    if let Py::Dict(made) = &prompt.cuts {
        for (name, value) in made {
            cuts.set(name, value.clone());
        }
    }
    for (name, counted) in [
        ("posts_openings", authored.noted.posts_openings),
        ("reply_target_opening", authored.noted.reply_target_opening),
    ] {
        cuts.set(name, counted.map_or(Py::None, Py::int));
    }
    if cuts.get("orientation_lines").is_none() {
        cuts.set("orientation_lines", Py::None);
    }
    plan.set("cuts", cuts);
    let mut references = plan
        .get("references")
        .and_then(Py::as_list)
        .map(<[Py]>::to_vec)
        .unwrap_or_default();
    references.extend(listed(&authored.replying, "reply_target"));
    // From the lineage items the section was rendered from, each with its own route (CR-7).
    references.extend(authored.noted.above_refs.iter().cloned());
    references.extend(listed(&authored.posts, "posts"));
    references.extend(authored.offered_refs.iter().map(|r| {
        pyjson::dict([
            ("id", Py::str(r)),
            ("via", Py::str("offered")),
            ("read", Py::str("read_artifact")),
            // Listed by the door's own admission function for this run's request.
            ("accessible", Py::Bool(true)),
        ])
    }));
    plan.set("references", Py::List(references));
    plan.set(
        "notes",
        pyjson::dict([
            ("reply_target", note_digest(&authored.replying)),
            ("above", note_digest(&authored.above)),
            ("objects", note_digest(&authored.objects)),
            ("posts", note_digest(&authored.posts)),
            ("offered", note_digest(&authored.offered)),
        ]),
    );
    plan.set(
        "inputs",
        pyjson::dict([
            ("question_sha256", Py::str(sha256_hex(question))),
            (
                "repository_sha256",
                authored.repository.as_ref().map_or(Py::None, |repository| {
                    Py::str(sha256_hex(&repository.dumps()))
                }),
            ),
            ("persona", Py::opt_str(authored.persona.as_deref())),
            (
                "governed",
                Py::List(authored.governed.iter().map(Py::str).collect()),
            ),
            (
                "resumed_from",
                Py::opt_str(authored.resumed_from.as_deref()),
            ),
            ("managed", Py::Bool(authored.managed.is_some())),
        ]),
    );
    // WHAT EACH PAYLOAD IS MADE OF, as assembled (before the lifecycle adds its notes): labels
    // only. A continuation re-sends no governance (O4); its own `prompt-sent` says what went.
    plan.set(
        "payloads",
        pyjson::dict([
            (
                "full",
                Py::List(
                    prompt
                        .full_manifest
                        .labels()
                        .into_iter()
                        .map(Py::str)
                        .collect(),
                ),
            ),
            (
                "continuation",
                prompt.continuation_manifest.as_ref().map_or(Py::None, |m| {
                    Py::List(m.labels().into_iter().map(Py::str).collect())
                }),
            ),
        ]),
    );
    plan
}

/// What the run's transport is given to call once the `session/prompt` request is handed over:
/// it appends the `prompt-sent` act and answers the receipt summary the end act keeps.
pub type SentHook = Box<dyn FnOnce(&str) -> Value + Send + 'static>;

/// The digest of the exact text sent: SHA-256 of its UTF-8, bytes and characters.
pub fn sent_digest(sent: &str) -> Value {
    json!({
        "sha256": sha256_hex(sent),
        "bytes": sent.len(),
        "chars": sent.chars().count(),
    })
}

/// The receipt hook for one run's one prompt: `payload` is `full` or `continuation`.
pub fn receipt_hook(
    writer: Writer,
    start: &ActRecord,
    payload: &'static str,
    manifest: Option<Manifest>,
    model: Option<String>,
    node: String,
    delivered: Vec<String>,
) -> SentHook {
    let start = start.clone();
    Box::new(move |sent: &str| {
        let manifest_ok = manifest.as_ref().is_some_and(|m| m.tiles(sent));
        let mut summary = sent_digest(sent);
        summary["payload"] = json!(payload);
        summary["manifest_ok"] = json!(manifest_ok);
        summary["labels"] = json!(manifest.as_ref().map(Manifest::labels));
        let detail = pyjson::dict([
            ("run", Py::str(&start.id)),
            ("payload", Py::str(payload)),
            (
                "sha256",
                Py::str(summary["sha256"].as_str().unwrap_or_default()),
            ),
            ("bytes", Py::int(sent.len())),
            ("chars", Py::int(sent.chars().count())),
            (
                "manifest",
                manifest.as_ref().map_or(Py::None, Manifest::to_py),
            ),
            ("manifest_ok", Py::Bool(manifest_ok)),
            ("model", Py::opt_str(model.as_deref())),
            ("runtime", Py::opt_str(start.runtime.as_deref())),
            ("node", Py::str(&node)),
            (
                "delivered",
                Py::List(delivered.iter().map(Py::str).collect()),
            ),
            (
                "boundary",
                Py::str("session/prompt written to the MARS transport (line, newline, flush)"),
            ),
        ]);
        let record = ActRecord {
            id: fresh_operation_id(),
            at: now(),
            actor: "mentis".into(),
            act: PROMPT_SENT.into(),
            conversation: start.conversation.clone(),
            execution: start.execution.clone(),
            runtime: start.runtime.clone(),
            caused_by: Some(start.id.clone()),
            about: Some(Py::List(vec![Py::str(&start.id)])),
            detail: Some(detail),
            ..ActRecord::default()
        };
        // Deliberately synchronous, as the managed delivery audit is: once this returns, the
        // receipt is committed or its failure is in the summary the end act keeps.
        match writer.run(move |tx| tx.append_act(&record)) {
            Ok(_) => summary["receipt"] = json!("written"),
            Err(error) => {
                summary["receipt"] = json!("failed");
                summary["receipt_error"] = json!(error.to_string());
            }
        }
        summary
    })
}

/// A-1: COMMIT THE DELIVERED SOURCES FROM THE COMPOSITION WHOSE RECEIPT WAS WRITTEN. `receipt`
/// runs only after the transport's completed write; the grant takes `delivered` only when that
/// receipt says `written`. A receipt that failed leaves the grant with what it held before the
/// send. The summary says which (`delivered_committed`), for the end act that keeps it.
pub fn committing(
    receipt: SentHook,
    delivery: Option<crate::front::native_grants::Delivery>,
    delivered: Vec<String>,
) -> SentHook {
    Box::new(move |sent: &str| {
        let mut summary = receipt(sent);
        let committed = summary.get("receipt").and_then(Value::as_str) == Some("written")
            && delivery.is_some_and(|delivery| delivery.commit(delivered));
        summary["delivered_committed"] = json!(committed);
        summary
    })
}

fn fresh_operation_id() -> String {
    let uuid =
        crate::session_grant::uuid4().unwrap_or_else(|_| format!("{:032x}", now().to_bits()));
    format!("opr-{}", uuid.replace('-', ""))
}

fn now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |since| since.as_secs_f64())
}

#[cfg(test)]
mod tests {
    use super::{PRESERVED_REASON_CODES, REASON_CODES, level_reason};
    use mentis_ops::compose::{Delivery, Level, reasons};

    fn decided(level: Level, why: &str, projects: &[&str]) -> Delivery {
        Delivery {
            level,
            condition: None,
            why: why.into(),
            met_by: Vec::new(),
            link: None,
            projects: projects.iter().map(|p| (*p).to_owned()).collect(),
            stated: None,
        }
    }

    /// FU-2, guarded against drift by CR4-3: every reason `condense` states for a level is one of
    /// the producer's own constants (`mentis_ops::compose::reasons::ALL`), and each maps to a
    /// named code, so no row of a FIX delivery plan reads `other` unless its reason is genuinely
    /// new. The mapper is read from the same constants, so rewording one in `condense.rs` moves
    /// both; a reason added there without a code fails here. Python records sentences, not codes.
    #[test]
    fn every_reason_the_composition_states_has_a_named_code() {
        // Every reason the producer can state has one code, and no code is left for a reason that
        // is not stated any more (the preserved build's openings are kept apart, as such).
        let coded: Vec<&str> = REASON_CODES.iter().map(|(reason, _)| *reason).collect();
        assert_eq!(coded, reasons::ALL, "the mapper's reasons are the producer's, in its order");
        for reason in reasons::ALL {
            assert!(!reason.is_empty() && !reason.ends_with(reasons::STATED_SUFFIX), "{reason}");
            assert!(reasons::ALL.iter().filter(|r| reason.starts_with(**r)).count() == 1,
                "{reason} opens like another reason, so a `starts_with` match could go wrong");
            assert_ne!(level_reason(&decided(Level::Full, reason, &[])), "other", "{reason}");
        }
        for (reason, _) in PRESERVED_REASON_CODES {
            assert!(!reasons::ALL.iter().any(|stated| stated.starts_with(reason)), "{reason}");
        }
        // Each code by name, as the producer states its reason.
        let expected = [
            (reasons::STEP_CARRIED, "step-carried"),
            (reasons::NOT_GOVERNING, "not-governing"),
            (reasons::PERSONA_WORN, "persona"),
            (reasons::NAMED, "named"),
            (reasons::KNOWN, "known"),
            (reasons::PLACEMENT_NONE, "placement-none"),
            (reasons::PLACEMENT_FULL, "placement-full"),
            (reasons::PLACEMENT_REFERENCE, "placement-reference"),
            (reasons::NOT_ESTABLISHED, "applicability-not-established"),
        ];
        for (reason, code) in expected {
            assert_eq!(level_reason(&decided(Level::Full, reason, &[])), code, "{reason}");
        }
        // The stated-reference reasons, as `Delivery::stated` really records them (the reason
        // and `STATED_SUFFIX`): a non-text condition, an empty one, a level that is not text, and
        // an unknown level, whose reason the producer follows with the level's repr.
        for (reason, code) in [
            (reasons::CONDITION_NOT_TEXT.to_owned(), "condition-not-text"),
            (reasons::CONDITIONAL_EMPTY.to_owned(), "conditional-empty"),
            (reasons::LEVEL_NOT_TEXT.to_owned(), "level-not-text"),
            (format!("{} ('loud')", reasons::LEVEL_UNRECOGNISED), "level-unrecognised"),
            (format!("{} (3)", reasons::LEVEL_UNRECOGNISED), "level-unrecognised"),
        ] {
            let stated = Delivery::stated(reason.clone());
            assert_eq!(stated.level, Level::Reference);
            assert_eq!(stated.stated.as_deref(), Some(reason.as_str()));
            assert_eq!(stated.why, format!("{reason}{}", reasons::STATED_SUFFIX));
            assert_eq!(level_reason(&stated), code, "{reason}");
        }
        // The preserved build's wording still reads.
        for (opening, code) in PRESERVED_REASON_CODES {
            let why = format!("{opening}, and the rest of the recorded sentence");
            assert_eq!(level_reason(&decided(Level::Conditional, &why, &[])), code, "{why}");
        }
        // Written for other projects: the code comes from the projects named, whatever the words.
        assert_eq!(
            level_reason(&decided(
                Level::Reference,
                "written for Mentis, and this request declares repository 'C:\\\\x', so it is \
                 delivered by reference",
                &["Mentis"]
            )),
            "other-projects"
        );
        // Only a reason this table has never seen is `other`.
        assert_eq!(level_reason(&decided(Level::Full, "a reason nobody states", &[])), "other");
    }
}
