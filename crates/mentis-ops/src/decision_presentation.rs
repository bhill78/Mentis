//! Additive, read-only decision presentation. This never interprets an answer or grants authority.
//! Mirrors `mentis.decision_presentation.fields`. Uncertain version-1 validation stays on Python,
//! just as values the existing record readers cannot represent do.

use serde::Serialize;

use crate::pyjson::{Py, loads};
use crate::stored::{Object, Stored, python_says};
use crate::{OpError, python};

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Problem {
    pub path: String,
    pub code: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Status {
    pub state: String,
    pub problems: Vec<Problem>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Fields {
    // Missing and explicitly null are different; unknown stored versions remain untouched.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub presentation: Option<Stored>,
    pub presentation_status: Status,
    /// What the ask named that Mentis did not hold when it was asked (C7), as stored; absent where
    /// nothing was found.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unheld: Option<Stored>,
}

fn value(v: &Stored) -> Result<Py, OpError> {
    loads(v.text()).ok_or_else(|| python_says("decision presentation Python has to read"))
}

fn valid_text(v: Option<&Py>, limit: usize) -> bool {
    v.and_then(Py::as_str).is_some_and(|s| {
        let s = python::strip(s);
        !s.is_empty() && s.chars().count() <= limit
    })
}

fn reference(v: &Py) -> bool {
    let Py::Dict(items) = v else { return false };
    if !valid_text(v.get("label"), 160) {
        return false;
    }
    let keys: &[&str] = match v.get("kind").and_then(Py::as_str) {
        Some("record") => {
            let Some(id) = v.get("id").and_then(Py::as_str) else {
                return false;
            };
            let Some(rest) = ["ent-", "opr-", "adm-"]
                .iter()
                .find_map(|p| id.strip_prefix(p))
            else {
                return false;
            };
            if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_hexdigit()) {
                return false;
            }
            &["kind", "label", "id"]
        }
        Some("commit") => {
            if !valid_text(v.get("repository"), 2000) {
                return false;
            }
            let Some(sha) = v.get("sha").and_then(Py::as_str) else {
                return false;
            };
            if sha.len() != 40 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
                return false;
            }
            &["kind", "label", "repository", "sha"]
        }
        // urllib URL parsing and its malformed-input diagnostics belong to Python.
        _ => return false,
    };
    items.iter().all(|(key, _)| keys.contains(&key.as_str()))
}

fn regex_case(question: &str) -> String {
    // Python re.I's four extra ASCII-letter equivalents.
    question
        .chars()
        .map(|c| match c {
            '\u{130}' | '\u{131}' => 'i',
            '\u{17f}' => 's',
            '\u{212a}' => 'k',
            other => other.to_ascii_lowercase(),
        })
        .collect()
}

fn generic_approval(question: &str) -> bool {
    let q = regex_case(question);
    matches!(
        q.trim_end_matches(['?', '.', '!', ' ']),
        "approve this work" | "approve the work"
    )
}

/// Prove the supported structural contract, without normalizing stored data. A false result
/// forwards the whole read so Python supplies its own field-specific incomplete diagnostics.
fn complete(d: &Py, because: Option<&str>, meta: &Py) -> bool {
    if !matches!(meta.get("version"), Some(Py::Int(v)) if v == "1") {
        return false;
    }
    if !valid_text(d.get("question"), 1000) || !valid_text(because.map(Py::str).as_ref(), 2000) {
        return false;
    }
    let Py::Dict(items) = meta else { return false };
    let keys = [
        "version",
        "type",
        "scope",
        "stages",
        "primary",
        "primary_reason",
        "supporting",
        "applies_when",
        "steps",
        "summary",
        "group",
        "recommended",
    ];
    if items.iter().any(|(k, _)| !keys.contains(&k.as_str())) {
        return false;
    }
    let Some(typ) = meta.get("type").and_then(Py::as_str) else {
        return false;
    };
    if ![
        "artifact_approval",
        "action_approval",
        "choice",
        "free_response",
    ]
    .contains(&typ)
        || !valid_text(meta.get("scope"), 2000)
    {
        return false;
    }
    let Some(stages) = meta.get("stages").and_then(Py::as_list) else {
        return false;
    };
    if stages.iter().any(|s| {
        !s.as_str().is_some_and(|s| {
            [
                "design",
                "implementation",
                "integration",
                "deployment",
                "other",
            ]
            .contains(&s)
        })
    }) {
        return false;
    }
    let approval = matches!(typ, "artifact_approval" | "action_approval");
    if approval
        && (stages.is_empty()
            || generic_approval(python::strip(
                d.get("question").and_then(Py::as_str).unwrap(),
            )))
    {
        return false;
    }
    match meta.get("primary") {
        Some(Py::None) if typ != "artifact_approval" => {
            if !valid_text(meta.get("primary_reason"), 2000) {
                return false;
            }
        }
        Some(primary) if reference(primary) => {}
        _ => return false,
    }
    if let Some(refs) = meta.get("supporting") {
        let Some(refs) = refs.as_list() else {
            return false;
        };
        if refs.len() > 24 || !refs.iter().all(reference) {
            return false;
        }
    }
    for (key, limit) in [("applies_when", 1000), ("primary_reason", 2000)] {
        if meta.get(key).is_some() && !valid_text(meta.get(key), limit) {
            return false;
        }
    }
    // The concise summary and the group the owner sees the decision under.
    for (key, limit) in [("summary", 200), ("group", 120)] {
        if meta.get(key).is_some() && !valid_text(meta.get(key), limit) {
            return false;
        }
    }
    // The recommended answer and why: only `answer` and `because`, both non-blank text.
    let recommended = match meta.get("recommended") {
        None => None,
        Some(rec @ Py::Dict(items)) => {
            if items.iter().any(|(k, _)| !matches!(k.as_str(), "answer" | "because"))
                || !valid_text(rec.get("answer"), 200)
                || !valid_text(rec.get("because"), 1000)
            {
                return false;
            }
            Some(python::strip(rec.get("answer").and_then(Py::as_str).unwrap()).to_owned())
        }
        Some(_) => return false,
    };
    // What the owner must do, in order (C2): 1 to 20 non-blank steps of at most 600 characters.
    if let Some(steps) = meta.get("steps") {
        let Some(steps) = steps.as_list() else {
            return false;
        };
        if steps.is_empty() || steps.len() > 20 || !steps.iter().all(|s| valid_text(Some(s), 600)) {
            return false;
        }
    }
    if typ == "free_response" && d.get("options").is_some() {
        return false;
    }
    let opts = match d.get("options") {
        Some(Py::Str(s)) => loads(s).unwrap_or_else(|| Py::str(s)),
        Some(v) => v.clone(),
        None => Py::None,
    };
    if matches!(opts, Py::None) {
        return typ != "choice";
    }
    // A recommended answer among options is one of their labels; Python casefolds Unicode.
    if recommended.as_deref().is_some_and(|a| !a.is_ascii()) {
        return false;
    }
    let Some(opts) = opts.as_list() else {
        return false;
    };
    if opts.len() < 2 {
        return false;
    }
    let mut labels = std::collections::HashSet::new();
    for opt in opts {
        if !valid_text(opt.get("label"), 200) || !valid_text(opt.get("consequence"), 2000) {
            return false;
        }
        let label = python::strip(opt.get("label").and_then(Py::as_str).unwrap());
        // Rust lowercasing is not Python casefold. Let Python classify Unicode option labels.
        if !label.is_ascii() || !labels.insert(label.to_ascii_lowercase()) {
            return false;
        }
    }
    recommended.is_none_or(|a| labels.contains(&a.to_ascii_lowercase()))
}

pub fn fields(detail: &Object, because: Option<&str>, generated: bool) -> Result<Fields, OpError> {
    let d = value(&Stored::of(detail))?;
    let meta = d.get("presentation");
    let mut problems = Vec::new();
    let mut bad = |path: &str, code: &str| {
        problems.push(Problem {
            path: path.into(),
            code: code.into(),
        })
    };
    let state = match meta {
        None => {
            if !d.get("question").is_some_and(Py::truthy) {
                bad("question", "required");
            }
            if because.is_none_or(str::is_empty) {
                bad("because", "required");
            } else if because
                .is_some_and(|s| python::strip(s) == "a decision only the owner can make")
            {
                // The historic constructor fallback cannot establish context or authorship.
                bad("because", "unavailable_or_uncertain");
            }
            if let Some(opts) = d.get("options").and_then(Py::as_list) {
                for (i, opt) in opts.iter().enumerate() {
                    if !opt.is_dict() || !opt.get("consequence").is_some_and(Py::truthy) {
                        bad(&format!("options[{i}].consequence"), "required");
                    }
                }
            }
            if generated
                || d.get("question")
                    .and_then(Py::as_str)
                    .is_some_and(|q| regex_case(q).starts_with("approve this work?"))
            {
                bad("presentation.scope", "not_recorded");
                bad("presentation.stages", "not_recorded");
            }
            if problems.is_empty() {
                "legacy"
            } else {
                "incomplete"
            }
        }
        Some(meta)
            if meta.is_dict()
                && meta.get("version").is_some()
                && !matches!(meta.get("version"), Some(Py::Int(v)) if v == "1") =>
        {
            bad("presentation.version", "unsupported_version");
            "unsupported"
        }
        Some(meta) if complete(&d, because, meta) => "complete",
        Some(_) => {
            return Err(python_says(
                "incomplete or unclassified decision presentation",
            ));
        }
    };
    Ok(Fields {
        presentation: detail.get("presentation").cloned(),
        presentation_status: Status {
            state: state.into(),
            problems,
        },
        unheld: match d.get("unheld") {
            Some(Py::List(items)) if !items.is_empty() => detail.get("unheld").cloned(),
            _ => None,
        },
    })
}
