//! Verification boundary for observations returned by optional Source hosts.
//!
//! The host acquires bytes but decides no custody or record fact. Rust checks the complete answer,
//! recomputes every digest and keeps the bytes only in the bounded private plan registry.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value as Json};
use sha2::{Digest, Sha256};

use crate::capability_host::{self, Answer};
use crate::source_filesystem::Survey;

#[derive(Debug)]
pub enum Outcome {
    Survey {
        survey: Survey,
        at: Json,
        metadata: Json,
        requirements: Json,
    },
    Refused(String),
    Unavailable(String),
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn base64(value: &str) -> Option<Vec<u8>> {
    if value.len() % 4 != 0 || !value.is_ascii() {
        return None;
    }
    let mut out = Vec::with_capacity(value.len() / 4 * 3);
    for (chunk_at, chunk) in value.as_bytes().chunks_exact(4).enumerate() {
        let last = chunk_at + 1 == value.len() / 4;
        let pad = usize::from(chunk[3] == b'=') + usize::from(chunk[2] == b'=');
        if pad > 2 || pad > 0 && !last || pad == 2 && chunk[3] != b'=' {
            return None;
        }
        let sextet = |byte| match byte {
            b'A'..=b'Z' => Some(byte - b'A'),
            b'a'..=b'z' => Some(byte - b'a' + 26),
            b'0'..=b'9' => Some(byte - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            b'=' => Some(0),
            _ => None,
        };
        let a = sextet(chunk[0])?;
        let b = sextet(chunk[1])?;
        let c = sextet(chunk[2])?;
        let d = sextet(chunk[3])?;
        if chunk[0] == b'='
            || chunk[1] == b'='
            || pad == 1 && c & 0x03 != 0
            || pad == 2 && b & 0x0f != 0
        {
            return None;
        }
        out.push((a << 2) | (b >> 4));
        if pad < 2 {
            out.push((b << 4) | (c >> 2));
        }
        if pad == 0 {
            out.push((c << 6) | d);
        }
    }
    Some(out)
}

fn strings(value: Option<&Json>) -> Option<Vec<String>> {
    value?
        .as_array()?
        .iter()
        .map(|value| value.as_str().map(str::to_owned))
        .collect()
}

fn unavailable(why: impl Into<String>) -> Outcome {
    Outcome::Unavailable(why.into())
}

fn verified(connector: &str, scope: &Json, root: Option<&str>, answer: Answer) -> Outcome {
    let value = match answer {
        Answer::Unavailable(why) => return Outcome::Unavailable(why),
        Answer::Available(value) => value,
    };
    if value.get("connector").and_then(Json::as_str) != Some(connector) {
        return unavailable("the optional Source host answered for another connector");
    }
    if value.get("outcome").and_then(Json::as_str) == Some("refused") {
        return value
            .get("why")
            .and_then(Json::as_str)
            .map(|why| Outcome::Refused(why.to_owned()))
            .unwrap_or_else(|| unavailable("the optional Source refusal has no reason"));
    }
    if value.get("outcome").and_then(Json::as_str) != Some("survey")
        || value.get("scope") != Some(scope)
        || root.is_some_and(|root| value.get("root").and_then(Json::as_str) != Some(root))
    {
        return unavailable("the optional Source host changed or omitted the checked scope");
    }
    let Some(requirements) = value.get("requirements").filter(|value| {
        value.get("runtime").and_then(Json::as_str).is_some()
            && value.get("installation").and_then(Json::as_str).is_some()
            && value.get("dependencies").is_some_and(Json::is_object)
            && value.get("licenses").is_some_and(Json::is_object)
    }) else {
        return unavailable("the optional Source host did not declare its requirements");
    };
    let Some(result) = value.get("survey").and_then(Json::as_object) else {
        return unavailable("the optional Source host returned no survey");
    };
    let Some(rows) = result.get("observations").and_then(Json::as_array) else {
        return unavailable("the optional Source survey has no observations");
    };
    let mut observations = Vec::with_capacity(rows.len());
    let mut bytes = BTreeMap::new();
    let mut objects = BTreeSet::new();
    for row in rows {
        let Some(mut row) = row.as_object().cloned() else {
            return unavailable("an optional Source observation is not an object");
        };
        let Some(object) = row.get("object").and_then(Json::as_str).map(str::to_owned) else {
            return unavailable("an optional Source observation has no object identity");
        };
        let Some(said_digest) = row
            .get("digest")
            .and_then(Json::as_str)
            .filter(|v| digest(v))
            .map(str::to_owned)
        else {
            return unavailable("an optional Source observation has no valid digest");
        };
        let Some(size) = row
            .get("size")
            .and_then(Json::as_u64)
            .and_then(|v| usize::try_from(v).ok())
        else {
            return unavailable("an optional Source observation has no valid size");
        };
        let Some(encoded) = row
            .remove("data_base64")
            .and_then(|value| value.as_str().map(str::to_owned))
        else {
            return unavailable("an optional Source observation has no custody bytes");
        };
        let Some(data) = base64(&encoded) else {
            return unavailable("an optional Source observation has non-canonical custody bytes");
        };
        if data.len() != size || data.len() > crate::artifacts::MAX_BYTES {
            return unavailable("optional Source custody size disagrees or exceeds the held limit");
        }
        if hex(Sha256::digest(&data).as_slice()) != said_digest {
            return unavailable("optional Source custody bytes do not match their digest");
        }
        if row.get("state").and_then(Json::as_str) != Some("present")
            || row.get("retention").and_then(Json::as_str) != Some("held")
            || row
                .get("payload_type")
                .and_then(Json::as_str)
                .is_none_or(str::is_empty)
            || !row.get("encoding").is_some_and(Json::is_object)
            || !row.get("relations").is_some_and(Json::is_array)
            || !row.get("native").is_some_and(Json::is_object)
            || !objects.insert(object)
        {
            return unavailable("an optional Source observation has malformed or duplicate facts");
        }
        if bytes
            .get(&said_digest)
            .is_some_and(|existing| existing != &data)
        {
            return unavailable("an optional Source digest names different custody bytes");
        }
        bytes.insert(said_digest, data);
        observations.push(row);
    }
    let Some(withheld) = result
        .get("withheld")
        .and_then(Json::as_object)
        .and_then(|values| {
            values
                .iter()
                .map(|(key, value)| Some((key.clone(), value.as_str()?.to_owned())))
                .collect::<Option<BTreeMap<_, _>>>()
        })
    else {
        return unavailable("the optional Source survey has malformed withheld facts");
    };
    let Some(visible) = strings(result.get("visible")) else {
        return unavailable("the optional Source survey has malformed visible identities");
    };
    let Some(refused) = result.get("refused").and_then(Json::as_array).cloned() else {
        return unavailable("the optional Source survey has malformed refusals");
    };
    let Some(unexamined) = result.get("unexamined").and_then(Json::as_array).cloned() else {
        return unavailable("the optional Source survey has malformed unexamined facts");
    };
    let metadata = result
        .get("metadata")
        .cloned()
        .unwrap_or_else(|| Json::Object(Map::new()));
    let capability_scope = crate::source_filesystem::Scope {
        include: strings(scope.get("include")).unwrap_or_default(),
        exclude: strings(scope.get("exclude")).unwrap_or_default(),
    };
    let mut at = Map::new();
    at.insert(
        "read".into(),
        result
            .get("read")
            .cloned()
            .unwrap_or_else(|| Json::Array(Vec::new())),
    );
    at.insert(
        "spent".into(),
        result.get("spent").cloned().unwrap_or(Json::Null),
    );
    if let Some(pages) = result.get("pages") {
        at.insert("pages".into(), pages.clone());
    }
    Outcome::Survey {
        survey: Survey::from_capability(
            observations,
            bytes,
            withheld,
            visible,
            refused,
            unexamined,
            connector,
            capability_scope,
            &metadata,
        ),
        at: Json::Object(at),
        metadata,
        requirements: requirements.clone(),
    }
}

/// What the optional host said of a public-web scope's options.
#[derive(Debug, PartialEq)]
pub enum Checked {
    /// The connector's checked options; `None` where only the field check was asked.
    Options(Option<Map<String, Json>>),
    /// The registry's field check refused them: said before any pattern error.
    RefusedFields(String),
    /// The connector refused them: said after any pattern error.
    Refused(String),
    Unavailable(String),
}

fn checked(connector: &str, connector_check: bool, answer: Answer) -> Checked {
    let value = match answer {
        Answer::Unavailable(why) => return Checked::Unavailable(why),
        Answer::Available(value) => value,
    };
    if value.get("connector").and_then(Json::as_str) != Some(connector) {
        return Checked::Unavailable(
            "the optional Source host answered for another connector".into(),
        );
    }
    let why = value.get("why").and_then(Json::as_str).unwrap_or_default();
    match (
        value.get("outcome").and_then(Json::as_str),
        value.get("stage").and_then(Json::as_str),
    ) {
        (Some("refused"), Some("fields")) => Checked::RefusedFields(why.to_owned()),
        (Some("refused"), _) => Checked::Refused(why.to_owned()),
        (Some("checked"), _) => match value.get("options") {
            Some(Json::Object(options)) if connector_check => {
                Checked::Options(Some(options.clone()))
            }
            Some(Json::Null) if !connector_check => Checked::Options(None),
            _ => Checked::Unavailable("the optional Source host returned no checked options".into()),
        },
        _ => Checked::Unavailable("the optional Source check answer is malformed".into()),
    }
}

/// [`capability_host::source_web_check`], read.
pub fn check(
    connector: &str,
    options: &Json,
    base: Option<&Json>,
    connector_check: bool,
) -> Checked {
    checked(
        connector,
        connector_check,
        capability_host::source_web_check(connector, options, base, connector_check),
    )
}

pub fn survey(connector: &str, scope: &Json) -> Outcome {
    verified(
        connector,
        scope,
        None,
        capability_host::source_web_survey(connector, scope),
    )
}

pub fn survey_local(
    connector: &str,
    root: &str,
    scope: &Json,
    remote: Option<&str>,
    sensitive_decisions: &Json,
    partial_confirmed: bool,
) -> Outcome {
    verified(
        connector,
        scope,
        Some(root),
        capability_host::source_local_survey(
            connector,
            root,
            scope,
            remote,
            sensitive_decisions,
            partial_confirmed,
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(data: &[u8]) -> Answer {
        let digest = hex(Sha256::digest(data).as_slice());
        Answer::Available(serde_json::json!({
            "connector": "web", "outcome": "survey",
            "scope": {"include": ["*"], "exclude": [], "options": {"urls": ["https://e.example/"]}},
            "requirements": {"runtime": "Python 3.12", "installation": "optional",
                "dependencies": {}, "licenses": {}},
            "survey": {"observations": [{"object": "e/one", "state": "present",
                "retention": "held", "digest": digest, "size": data.len(),
                "payload_type": "text/plain", "encoding": {"text": true},
                "relations": [], "native": {},
                "data_base64": crate::front::activate::base64(data)}],
                "withheld": {}, "visible": [], "refused": [], "unexamined": [],
                "read": [], "spent": {"fetches": 1, "bytes": 3}}
        }))
    }

    #[test]
    fn custody_is_recomputed_and_private_protocol_fields_are_removed() {
        let scope = serde_json::json!({"include": ["*"], "exclude": [], "options": {"urls": ["https://e.example/"]}});
        let Outcome::Survey { survey, .. } = verified("web", &scope, None, answer(b"one")) else {
            panic!("valid survey")
        };
        assert_eq!(survey.observations.len(), 1);
        assert!(!survey.observations[0].contains_key("data_base64"));
        assert_eq!(survey.staged_bytes(), 3);
    }

    #[test]
    fn relabelled_or_changed_custody_is_clean_unavailability() {
        let scope = serde_json::json!({"include": ["*"], "exclude": [], "options": {"urls": ["https://e.example/"]}});
        let Answer::Available(mut changed) = answer(b"one") else {
            unreachable!()
        };
        changed["survey"]["observations"][0]["size"] = Json::from(4);
        assert!(matches!(
            verified("web", &scope, None, Answer::Available(changed)),
            Outcome::Unavailable(_)
        ));
        assert!(matches!(
            verified("rss-atom", &scope, None, answer(b"one")),
            Outcome::Unavailable(_)
        ));
    }
}
