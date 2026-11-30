//! Native prompt composition owned by the durable hand-off.

use mentis_record::pyjson::{self, Py};
use sha2::{Digest, Sha256};

use super::admission::Authored;
use super::permissions::Consent;

const SPLIT: &str = "\n\n---\n\n";

pub struct Composition {
    pub full: String,
    pub continuation: Option<String>,
    pub delivered: Vec<String>,
    pub prepared_payloads: Py,
}

pub fn compose(authored: &Authored) -> Result<Composition, String> {
    let original = authored.work.trim_matches('\n');
    let resumed = authored
        .resume_detail
        .as_ref()
        .map(render_resume)
        .transpose()?;
    let work = resumed.as_deref().unwrap_or(original);
    if work.is_empty() {
        return Err("native prompt composition needs the request's work".into());
    }
    let mut sections = vec![format!("# Your task\n\n{work}")];
    let mut delivered = Vec::new();
    if !authored.governing.is_empty() {
        let mut rendered = Vec::new();
        for component in &authored.governing {
            let qualifier = if component.governs { "governs · " } else { "" };
            let persona = if component.persona {
                " (the Persona this run operates as)"
            } else {
                ""
            };
            rendered.push(format!(
                "[{qualifier}{}]{persona} {}\n(reference: {})",
                component.kind,
                rendered_body(&component.body),
                component.id
            ));
            if component.governs {
                delivered.push(component.id.clone());
            }
        }
        sections.push(rendered.join("\n\n"));
    }
    if let Some(managed) = authored.managed.as_ref() {
        sections.push(format!(
            "# Managed request context\n\nThis is the frozen routed context for this exchange. Treat it as input, not as permission beyond the run's grant.\n\n```json\n{}\n```",
            managed.dumps()
        ));
    }
    if authored.resumed_from.is_some() {
        let mut restored = vec![
            "# The work as it began, and where your previous run left it".to_owned(),
            "This is a fresh-session restoration from the current durable record.".to_owned(),
            format!(
                "The request this work carries, as it now reads:\n\n{}",
                cut(original, 12_000)
            ),
        ];
        if let Some(reply) = authored.previous_reply.as_ref() {
            restored.push(format!(
                "What your previous run of it replied (run {}):\n\n{}",
                reply.run,
                cut(&reply.text, 6_000)
            ));
        }
        sections.insert(1, restored.join("\n\n"));
    }
    sections.push(
        "# How to write your reply\n\nAnswer in Markdown. Use Mentis tools for durable actions and owner decisions; do not imply that prose performed an action."
            .into(),
    );
    sections.push(format!(
        "# Before you return\n\nRe-read \"# Your task\" at the top and confirm you did what it asks.\n\n{}",
        outcome_instruction()
    ));
    let full = sections.join(SPLIT);
    let digest = hex(Sha256::digest(full.as_bytes()).as_slice());
    let continuation = authored.resumed_from.as_ref().map(|_| {
        let mut current = vec![
            "# Continuing your session\n\nThis is the same runtime session as your previous run of this work. The governing material and reply format already in that session remain unchanged. Everything below is current and replaces the corresponding earlier situation.".to_owned(),
            format!("# Your task\n\n{work}"),
            authority_text(&authored.authority),
        ];
        if let Some(managed) = authored.managed.as_ref() {
            current.push(format!(
                "# Managed request context\n\n```json\n{}\n```",
                managed.dumps()
            ));
        }
        current.push(format!(
            "# Before you return\n\nRe-read \"# Your task\" at the top and confirm you did what it asks.\n\n{}",
            outcome_instruction()
        ));
        current.join(SPLIT)
    });
    let continuation_digest = continuation
        .as_ref()
        .map(|text| Py::str(hex(Sha256::digest(text.as_bytes()).as_slice())))
        .unwrap_or(Py::None);
    Ok(Composition {
        full,
        continuation,
        delivered,
        prepared_payloads: pyjson::dict([
            ("full", Py::str(digest)),
            ("continuation", continuation_digest),
        ]),
    })
}

fn render_resume(detail: &Py) -> Result<String, String> {
    if !detail.is_dict() {
        return Err("the current work-resumed detail is not an object".into());
    }
    let mut lines = vec![
        "Resuming the work you were carrying. Treat the durable resume facts below as what changed since your prior run. Nothing says earlier work was adequate; judge it, correct it, ask, retry, reroute, or stop as needed.".to_owned(),
    ];
    for (field, label) in [
        ("follow_ups", "Owner follow-ups"),
        ("outstanding", "Work still outstanding"),
        ("open_questions", "Questions still open"),
        ("returned", "Work that returned"),
        ("reports", "Reports now available"),
        ("answers", "Answers now available"),
    ] {
        if let Some(value) = detail.get(field).filter(|value| value.truthy()) {
            lines.push(format!("{label}: {}", value.dumps()));
        }
    }
    lines.push(format!(
        "Exact work-resumed record detail (authoritative):\n```json\n{}\n```",
        detail.dumps()
    ));
    Ok(lines.join("\n\n"))
}

fn authority_text(authority: &Py) -> String {
    let scope = authority
        .get("scope")
        .and_then(Py::as_str)
        .unwrap_or("worker");
    let organising = authority
        .get("organising")
        .and_then(Py::as_list)
        .unwrap_or_default()
        .iter()
        .filter_map(Py::as_str)
        .collect::<Vec<_>>();
    format!(
        "# What this run may do now\n\nScope: {scope}. Organising operations: {}. Mentis checks every operation against this current authority.",
        if organising.is_empty() {
            "none".to_owned()
        } else {
            organising.join(", ")
        }
    )
}

fn cut(text: &str, most: usize) -> String {
    let mut end = text.len().min(most);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

pub fn add_consent(prompt: &mut String, consent: &Consent, workspace: &str) {
    let approved = if consent.workspaces.is_empty() {
        workspace.to_owned()
    } else {
        consent.workspaces.join(", ")
    };
    let categories = if consent.categories.is_empty() {
        "none recorded".to_owned()
    } else {
        consent.categories.join(", ")
    };
    let outside = match consent.mode.as_str() {
        "task" => {
            "Operations inside those workspaces in the routine categories proceed; anything outside is asked."
        }
        "deny" => {
            "Operations inside those workspaces in the routine categories proceed; anything outside is refused without asking."
        }
        "all" => {
            "Every operation that reaches Mentis's permission boundary is approved and audited; this does not widen Mentis authority."
        }
        _ => "Operations not already permitted are asked of the owner.",
    };
    let research = if consent.research {
        " Public web search and reading public pages are authorized; shell networking, uploads, logins, posting and running downloads are not web research."
    } else {
        ""
    };
    let note = format!(
        "# Run consent\n\nMode: {}. Approved workspaces: {approved}. Routine operation categories: {categories}. {outside}{research} This is not permission to pursue side work.",
        consent.mode
    );
    let marker = format!("{SPLIT}# How to write your reply");
    let fallback = format!("{SPLIT}# Before you return");
    if let Some(at) = prompt.find(&marker).or_else(|| prompt.find(&fallback)) {
        prompt.insert_str(at, &format!("{SPLIT}{note}"));
    } else {
        prompt.push_str(&format!("{SPLIT}{note}"));
    }
}

pub fn payload_digests(full: &str, continuation: Option<&str>) -> Py {
    pyjson::dict([
        (
            "full",
            Py::str(hex(Sha256::digest(full.as_bytes()).as_slice())),
        ),
        (
            "continuation",
            continuation
                .map(|text| Py::str(hex(Sha256::digest(text.as_bytes()).as_slice())))
                .unwrap_or(Py::None),
        ),
    ])
}

fn rendered_body(body: &Py) -> String {
    if let Py::Dict(_) = body {
        let name = body.get("name").and_then(Py::as_str).unwrap_or("");
        let text = body
            .get("text")
            .or_else(|| body.get("about"))
            .and_then(Py::as_str)
            .unwrap_or("");
        if !name.is_empty() && !text.is_empty() {
            return format!("{name}\n{text}");
        }
        if !name.is_empty() {
            return name.to_owned();
        }
        if !text.is_empty() {
            return text.to_owned();
        }
    }
    body.dumps()
}

fn outcome_instruction() -> &'static str {
    "End your final reply with an outcome block, exactly this shape -- it is your claim about this request, recorded as yours, and no extra call is needed:\n```outcome\nresult: met | partly | not-met\nsummary: one line saying what was done or not done\nevidence:\n- commit, test result, record id, path or URL\n```\nClaim met only for what you actually did."
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mars::model;

    fn authored() -> Authored {
        Authored {
            expectation: "opr-request".into(),
            conversation: "ent-conversation".into(),
            turn: "ent-turn".into(),
            participant: "ent-agent".into(),
            resumed_from: None,
            resume_detail: None,
            previous_reply: None,
            by_owner: true,
            work: "Do the exact work.".into(),
            persona: None,
            review: false,
            avoid_runtime: None,
            review_default_yields: false,
            runtime_default: None,
            runtime: None,
            node: None,
            runtime_source: Some("auto".into()),
            runtime_binding: None,
            runtime_declaration: None,
            model: None,
            effort: None,
            requires: Vec::new(),
            governed: Vec::new(),
            governing: Vec::new(),
            routing: None,
            constraints: None,
            repository: None,
            execution_mode: None,
            managed: None,
            need: model::Need {
                level: "substantial".into(),
                open: false,
                soft: true,
                sources: vec!["default".into()],
            },
            exploratory: false,
            standing: Vec::new(),
            quota_holds: Vec::new(),
            auth_holds: Vec::new(),
            authority: Py::Dict(Vec::new()),
            projection: Py::Dict(Vec::new()),
        }
    }

    #[test]
    fn task_opens_and_the_claim_closes_the_exact_hashed_payload() {
        let composed = compose(&authored()).unwrap();
        assert!(
            composed
                .full
                .starts_with("# Your task\n\nDo the exact work.")
        );
        assert!(
            composed
                .full
                .ends_with("Claim met only for what you actually did.")
        );
        let expected = hex(Sha256::digest(composed.full.as_bytes()).as_slice());
        assert_eq!(
            composed.prepared_payloads.get("full").and_then(Py::as_str),
            Some(expected.as_str())
        );
    }

    #[test]
    fn continuation_has_a_delta_while_the_full_payload_restores_record_text() {
        let mut authored = authored();
        authored.resumed_from = Some("opr-resumed".into());
        authored.resume_detail = Some(pyjson::dict([
            ("follow_ups", Py::List(vec![Py::str("opr-follow-up")])),
            ("outstanding", Py::List(vec![Py::str("opr-child")])),
        ]));
        authored.previous_reply = Some(super::super::admission::PreviousReply {
            run: "opr-prior-run".into(),
            participant: "ent-agent".into(),
            text: "The earlier answer from the current record.".into(),
        });
        authored.authority = pyjson::dict([
            ("scope", Py::str("worker")),
            ("organising", Py::List(vec![Py::str("delegate")])),
        ]);
        let composed = compose(&authored).unwrap();
        assert!(composed.full.contains("# The work as it began"));
        assert!(composed.full.contains("Do the exact work."));
        assert!(
            composed
                .full
                .contains("The earlier answer from the current record.")
        );
        let continuation = composed.continuation.as_ref().unwrap();
        assert!(continuation.starts_with("# Continuing your session"));
        assert!(continuation.contains("opr-follow-up"));
        assert!(continuation.contains("Organising operations: delegate"));
        assert!(!continuation.contains("The earlier answer from the current record."));
        let digest = hex(Sha256::digest(continuation.as_bytes()).as_slice());
        assert_eq!(
            composed
                .prepared_payloads
                .get("continuation")
                .and_then(Py::as_str),
            Some(digest.as_str())
        );
        let mut supplied = composed.full;
        add_consent(
            &mut supplied,
            &Consent {
                mode: "deny".into(),
                workspaces: vec!["C:\\Work\\Repo".into()],
                categories: vec!["edit".into(), "test".into()],
                tools: Vec::new(),
                research: true,
            },
            "C:\\Work\\Repo",
        );
        assert!(supplied.contains("# Run consent"));
        assert!(supplied.contains("anything outside is refused without asking"));
        assert!(supplied.contains("Public web search"));
        assert!(
            supplied.find("# Run consent").unwrap() < supplied.find("# Before you return").unwrap()
        );
    }
}
