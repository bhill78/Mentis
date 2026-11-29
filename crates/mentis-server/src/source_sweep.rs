//! Generic Bulk Source observation replay and sweep comparison.
//!
//! A connector supplies observations and says which prior object identities were completely
//! examined. This module decides what a sweep would append. Its only record read is one source's
//! Admission history through `idx_entry_admission_source`.

use std::collections::{BTreeMap, BTreeSet};

use mentis_record::{Flow, Param, ReadScope, RecordError, Row, Value};
use serde_json::{Map, Value as Json};
use sha2::{Digest, Sha256};

pub const LATEST: &str = "SELECT id, body FROM entry INDEXED BY idx_entry_admission_source \
    WHERE family = 'admission' AND def_name = 'admission' \
    AND json_extract(body, '$.source') = ?1 ORDER BY seq";

pub const STATEMENTS: [&str; 1] = [LATEST];

const STABLE: [&str; 7] = [
    "state",
    "retention",
    "digest",
    "size",
    "payload_type",
    "encoding",
    "relations",
];

#[derive(Clone, Debug, PartialEq)]
pub struct Prior {
    pub admission: String,
    pub observation: Map<String, Json>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Admitted {
    pub observation: Map<String, Json>,
    pub action: &'static str,
    pub token: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Diff {
    pub admit: Vec<Admitted>,
    pub absent: Vec<String>,
    pub unchanged: Vec<String>,
    pub not_examined: Vec<String>,
    pub withheld: Vec<String>,
    pub kept: Vec<String>,
}

fn text(row: &dyn Row, at: usize) -> Result<Option<String>, RecordError> {
    Ok(match row.value(at)? {
        Value::Text(bytes) => std::str::from_utf8(bytes).ok().map(str::to_owned),
        _ => None,
    })
}

pub fn observation(body: &Json) -> Option<Map<String, Json>> {
    body.get("envelope")?
        .get("bulk_source")?
        .as_object()
        .cloned()
}

/// The latest Admission of each object by append order, never timestamp.
pub fn latest(
    scope: &mut dyn ReadScope,
    source: &str,
) -> Result<BTreeMap<String, Prior>, RecordError> {
    let mut out = BTreeMap::new();
    scope.query(LATEST, &[Param::Text(source)], &mut |row| {
        let Some(admission) = text(row, 0)? else {
            return Ok(Flow::Continue);
        };
        let Some(body) = text(row, 1)?
            .and_then(|value| serde_json::from_str::<Json>(&value).ok())
        else {
            return Ok(Flow::Continue);
        };
        let Some(observation) = observation(&body) else {
            return Ok(Flow::Continue);
        };
        let Some(object) = observation
            .get("object")
            .and_then(Json::as_str)
            .map(str::to_owned)
        else {
            return Ok(Flow::Continue);
        };
        out.insert(
            object,
            Prior {
                admission,
                observation,
            },
        );
        Ok(Flow::Continue)
    })?;
    Ok(out)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn python_list(values: &[&str]) -> String {
    let shown = values
        .iter()
        .map(|value| {
            mentis_record::pyjson::repr(value).unwrap_or_else(|| format!("{value:?}"))
        })
        .collect::<Vec<_>>()
        .join(", ");
    format!("[{shown}]")
}

/// Digest of the stable source state, byte-identical to Python's sorted compact JSON input.
pub fn token(observation: &Map<String, Json>) -> String {
    let stable: BTreeMap<&str, Json> = STABLE
        .into_iter()
        .map(|key| (key, observation.get(key).cloned().unwrap_or(Json::Null)))
        .collect();
    hex(Sha256::digest(serde_json::to_vec(&stable).expect("JSON encodes")).as_slice())
}

fn state(prior: &Prior) -> Option<&str> {
    prior.observation.get("state").and_then(Json::as_str)
}

/// Compare a connector's observations with the record as it stands.
///
/// `examined` is true only where silence may mean absence. `compare`, used by relational
/// connectors, may keep a changed token or classify it as a widened observation.
pub fn compare<E, C>(
    prior: &BTreeMap<String, Prior>,
    observations: &[Map<String, Json>],
    examined: E,
    withheld: &BTreeSet<String>,
    compare: C,
) -> Result<Diff, String>
where
    E: Fn(&str) -> bool,
    C: Fn(&Map<String, Json>, &Map<String, Json>) -> Option<&'static str>,
{
    let mut seen: BTreeMap<&str, usize> = BTreeMap::new();
    for observation in observations {
        let object = observation
            .get("object")
            .and_then(Json::as_str)
            .ok_or_else(|| "a source observation needs an object identity".to_string())?;
        *seen.entry(object).or_default() += 1;
    }
    let duplicates: Vec<&str> = seen
        .iter()
        .filter_map(|(object, count)| (*count > 1).then_some(*object))
        .collect();
    if !duplicates.is_empty() {
        return Err(format!(
            "{} source identities occur more than once in this batch: {}. Nothing was recorded.",
            duplicates.len(),
            python_list(&duplicates[..duplicates.len().min(10)])
        ));
    }
    let clashes: Vec<&str> = seen
        .keys()
        .copied()
        .filter(|object| withheld.contains(*object))
        .collect();
    if !clashes.is_empty() {
        return Err(format!(
            "observed and withheld at once: {}",
            python_list(&clashes[..clashes.len().min(10)])
        ));
    }

    let mut out = Diff::default();
    for observation in observations {
        let object = observation["object"].as_str().expect("checked above");
        let token = token(observation);
        let Some(was) = prior.get(object) else {
            out.admit.push(Admitted {
                observation: observation.clone(),
                action: "new",
                token,
            });
            continue;
        };
        if was.observation.get("token").and_then(Json::as_str) == Some(token.as_str()) {
            out.unchanged.push(object.to_owned());
        } else if state(was) == Some("absent") {
            out.admit.push(Admitted {
                observation: observation.clone(),
                action: "reappeared",
                token,
            });
        } else {
            match compare(&was.observation, observation) {
                Some("kept") => out.kept.push(object.to_owned()),
                outcome => out.admit.push(Admitted {
                    observation: observation.clone(),
                    action: if outcome == Some("widened") {
                        "widened"
                    } else {
                        "changed"
                    },
                    token,
                }),
            }
        }
    }
    for (object, was) in prior {
        if seen.contains_key(object.as_str()) || withheld.contains(object) {
            continue;
        }
        if state(was) == Some("absent") {
            continue;
        }
        if examined(object) {
            out.absent.push(object.clone());
        } else {
            out.not_examined.push(object.clone());
        }
    }
    out.absent.sort();
    out.unchanged.sort();
    out.not_examined.sort();
    out.withheld = withheld.iter().cloned().collect();
    out.kept.sort();
    Ok(out)
}

pub fn compare_plain<E>(
    prior: &BTreeMap<String, Prior>,
    observations: &[Map<String, Json>],
    examined: E,
    withheld: &BTreeSet<String>,
) -> Result<Diff, String>
where
    E: Fn(&str) -> bool,
{
    compare(prior, observations, examined, withheld, |_, _| None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obs(object: &str, state: &str, digest: Option<&str>) -> Map<String, Json> {
        serde_json::json!({
            "object": object, "state": state, "retention": "held",
            "digest": digest, "size": 1, "payload_type": "text/plain",
            "encoding": {"text": true}, "relations": []
        })
        .as_object()
        .unwrap()
        .clone()
    }

    fn prior(admission: &str, mut observation: Map<String, Json>) -> Prior {
        let stable = token(&observation);
        observation.insert("token".into(), Json::String(stable));
        Prior {
            admission: admission.into(),
            observation,
        }
    }

    #[test]
    fn stable_token_ignores_sweep_context_and_tracks_relations() {
        let mut one = obs("a", "present", Some("aa"));
        one.insert("batch".into(), Json::String("one".into()));
        let mut two = one.clone();
        two.insert("batch".into(), Json::String("two".into()));
        assert_eq!(token(&one), token(&two));
        two.insert(
            "relations".into(),
            serde_json::json!([{"rel": "links-to", "resolved": "b"}]),
        );
        assert_ne!(token(&one), token(&two));
    }

    #[test]
    fn diff_distinguishes_new_changed_reappeared_absent_and_unexamined() {
        let old_a = obs("a", "present", Some("aa"));
        let old_b = obs("b", "present", Some("bb"));
        let old_c = obs("c", "absent", None);
        let old_d = obs("d", "present", Some("dd"));
        let prior = BTreeMap::from([
            ("a".into(), prior("adm-a", old_a.clone())),
            ("b".into(), prior("adm-b", old_b)),
            ("c".into(), prior("adm-c", old_c)),
            ("d".into(), prior("adm-d", old_d)),
        ]);
        let observations = [
            old_a,
            obs("c", "present", Some("cc")),
            obs("e", "present", Some("ee")),
        ];
        let diff = compare_plain(
            &prior,
            &observations,
            |object| object != "d",
            &BTreeSet::new(),
        )
        .unwrap();
        assert_eq!(diff.unchanged, ["a"]);
        assert_eq!(diff.absent, ["b"]);
        assert_eq!(diff.not_examined, ["d"]);
        assert_eq!(
            diff.admit
                .iter()
                .map(|item| (item.observation["object"].as_str().unwrap(), item.action))
                .collect::<Vec<_>>(),
            [("c", "reappeared"), ("e", "new")]
        );
    }

    #[test]
    fn duplicate_and_withheld_identity_clashes_refuse_the_batch() {
        let duplicate = [obs("a", "present", Some("aa")), obs("a", "present", Some("aa"))];
        assert!(
            compare_plain(&BTreeMap::new(), &duplicate, |_| true, &BTreeSet::new())
                .unwrap_err()
                .contains("occur more than once")
        );
        let withheld = BTreeSet::from(["a".into()]);
        assert_eq!(
            compare_plain(&BTreeMap::new(), &duplicate[..1], |_| true, &withheld).unwrap_err(),
            "observed and withheld at once: ['a']"
        );
    }
}
