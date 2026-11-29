//! Native prompt composition owned by the durable hand-off.
//!
//! This establishes the stable task/reply/claim envelope and the managed snapshot payload. The
//! governing-material components are a separate record projection and are carried as ids beside
//! the rendered text so the grant and eventual delivery evidence describe exactly what crossed.

use mentis_record::pyjson::{self, Py};
use sha2::{Digest, Sha256};

use super::admission::Authored;

const SPLIT: &str = "\n\n---\n\n";

pub struct Composition {
    pub full: String,
    pub delivered: Vec<String>,
    pub prepared_payloads: Py,
}

pub fn compose(authored: &Authored) -> Result<Composition, String> {
    let work = authored.work.trim_matches('\n');
    if work.is_empty() {
        return Err("native prompt composition needs the request's work".into());
    }
    let mut sections = vec![format!("# Your task\n\n{work}")];
    if let Some(managed) = authored.managed.as_ref() {
        sections.push(format!(
            "# Managed request context\n\nThis is the frozen routed context for this exchange. Treat it as input, not as permission beyond the run's grant.\n\n```json\n{}\n```",
            managed.dumps()
        ));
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
    Ok(Composition {
        full,
        delivered: Vec::new(),
        prepared_payloads: pyjson::dict([("full", Py::str(digest)), ("continuation", Py::None)]),
    })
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
            by_owner: true,
            work: "Do the exact work.".into(),
            persona: None,
            runtime: None,
            runtime_source: Some("auto".into()),
            runtime_binding: None,
            model: None,
            effort: None,
            requires: Vec::new(),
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
}
