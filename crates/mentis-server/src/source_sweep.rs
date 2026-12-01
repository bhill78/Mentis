//! Generic Bulk Source observation replay and sweep comparison.
//!
//! A connector supplies observations and says which prior object identities were completely
//! examined. This module decides what a sweep would append. Its only record read is one source's
//! Admission history through `idx_entry_admission_source`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use mentis_ops::pyjson::Py;
use mentis_record::write::{ActRecord, EntryRecord, Txn, WriteError};
use mentis_record::{Flow, Param, ReadScope, RecordError, Row, Value};
use serde_json::{Map, Value as Json};
use sha2::{Digest, Sha256};

pub const LATEST: &str = "SELECT id, body FROM entry INDEXED BY idx_entry_admission_source \
    WHERE family = 'admission' AND def_name = 'admission' \
    AND json_extract(body, '$.source') = ?1 ORDER BY seq";

const DEFINITION_VERSION: &str = "SELECT def_version FROM entry WHERE family = 'definition' \
    AND def_name = ?1 ORDER BY def_version DESC, seq LIMIT 1";
const LAST_SWEEP: &str = "SELECT detail FROM operational INDEXED BY idx_operational_act \
    WHERE act = 'source-swept' AND json_extract(detail, '$.collection') = ?1 \
    ORDER BY seq DESC LIMIT 1";

pub const STATEMENTS: [&str; 3] = [LATEST, DEFINITION_VERSION, LAST_SWEEP];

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

#[derive(Clone, Debug, PartialEq)]
pub struct Applied {
    pub act: String,
    pub batch: String,
    pub admitted: Vec<String>,
    pub diff: Diff,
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
        let Some(body) = text(row, 1)?.and_then(|value| serde_json::from_str::<Json>(&value).ok())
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

/// The last binding a completed sweep recorded, and whether any sweep exists for the collection.
pub fn last_binding(
    scope: &mut dyn ReadScope,
    collection: &str,
) -> Result<(Option<String>, bool), RecordError> {
    let mut answer = (None, false);
    scope.query(LAST_SWEEP, &[Param::Text(collection)], &mut |row| {
        let binding = text(row, 0)?
            .and_then(|value| serde_json::from_str::<Json>(&value).ok())
            .and_then(|value| {
                value
                    .get("binding")
                    .and_then(Json::as_str)
                    .map(str::to_owned)
            });
        answer = (binding, true);
        Ok(Flow::Stop)
    })?;
    Ok(answer)
}

pub(crate) fn latest_in_txn(
    tx: &mut Txn<'_>,
    source: &str,
) -> Result<BTreeMap<String, Prior>, WriteError> {
    let mut out = BTreeMap::new();
    tx.query(LATEST, &[Param::Text(source)], &mut |row| {
        let Some(admission) = text(row, 0)? else {
            return Ok(Flow::Continue);
        };
        let Some(body) = text(row, 1)?.and_then(|value| serde_json::from_str::<Json>(&value).ok())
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
        .map(|value| mentis_record::pyjson::repr(value).unwrap_or_else(|| format!("{value:?}")))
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

fn py(value: &Json) -> Result<Py, WriteError> {
    mentis_ops::pyjson::loads(&value.to_string()).ok_or_else(|| WriteError::Unsure {
        detail: "a Source value is deeper than the record writer accepts".into(),
    })
}

fn next(prefix: &str) -> Result<String, WriteError> {
    Ok(format!(
        "{prefix}-{}",
        crate::mars::links::random_hex(6).map_err(|detail| WriteError::Unsure { detail })?
    ))
}

fn version(tx: &mut Txn<'_>, name: &str) -> Result<i64, WriteError> {
    let mut version = None;
    tx.query(DEFINITION_VERSION, &[Param::Text(name)], &mut |row| {
        version = row.value(0)?.integer();
        Ok(Flow::Stop)
    })?;
    version.ok_or_else(|| WriteError::Refused {
        detail: format!("no definition for {name:?}"),
    })
}

pub(crate) fn blob(root: &Path, digest: &str) -> Option<std::path::PathBuf> {
    (digest.len() == 64
        && digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)))
    .then(|| {
        root.join("artifacts")
            .join("sha256")
            .join(&digest[..2])
            .join(digest)
    })
}

fn present_admission(
    source: &str,
    collection: &str,
    connector: &str,
    admitted: &Admitted,
    batch: &str,
    scope: &Json,
    observed_at: f64,
) -> Result<Py, WriteError> {
    let observation = &admitted.observation;
    let object = observation["object"].as_str().unwrap_or_default();
    let mut stable = Vec::new();
    for key in STABLE {
        stable.push((
            key.to_owned(),
            py(observation.get(key).unwrap_or(&Json::Null))?,
        ));
    }
    stable.extend([
        ("object".into(), Py::str(object)),
        ("collection".into(), Py::str(collection)),
        ("connector".into(), Py::str(connector)),
        ("token".into(), Py::str(&admitted.token)),
        ("action".into(), Py::str(admitted.action)),
        ("batch".into(), Py::str(batch)),
        ("scope".into(), py(scope)?),
        (
            "native".into(),
            py(observation
                .get("native")
                .unwrap_or(&Json::Object(Map::new())))?,
        ),
    ]);
    let digest = observation["digest"].as_str().unwrap_or_default();
    let name = object.rsplit('/').next().unwrap_or(object);
    let payload_type = observation
        .get("payload_type")
        .and_then(Json::as_str)
        .unwrap_or("application/octet-stream");
    Ok(mentis_ops::pyjson::dict([
        ("source", Py::str(source)),
        ("locator", Py::str(format!("sha256:{digest}"))),
        ("observed_at", Py::Float(observed_at)),
        ("admitted_at", Py::Float(observed_at)),
        ("payload", Py::None),
        ("payload_type", Py::str(payload_type)),
        (
            "envelope",
            mentis_ops::pyjson::dict([
                ("bulk_source", Py::Dict(stable)),
                ("door", Py::str("bulk-source")),
                ("claimed_name", Py::str(name)),
                ("claimed_media_type", Py::str(payload_type)),
                ("size", py(observation.get("size").unwrap_or(&Json::Null))?),
            ]),
        ),
        ("content", Py::str("held")),
        ("batch", Py::str(batch)),
    ]))
}

fn absent_admission(
    source: &str,
    collection: &str,
    connector: &str,
    object: &str,
    batch: &str,
    scope: &Json,
    observed_at: f64,
) -> Result<Py, WriteError> {
    let observation = serde_json::json!({
        "object": object, "state": "absent", "retention": null,
        "digest": null, "size": null, "payload_type": null,
        "encoding": null, "relations": []
    });
    let map = observation.as_object().unwrap().clone();
    let token = token(&map);
    let admitted = Admitted {
        observation: map,
        action: "absent",
        token,
    };
    let mut body = present_admission(
        source,
        collection,
        connector,
        &admitted,
        batch,
        scope,
        observed_at,
    )?;
    body.set("locator", Py::str(format!("{source}/{object}")));
    body.set("payload_type", Py::str("application/octet-stream"));
    body.set("content", Py::str("absent"));
    Ok(body)
}

fn count(diff: &Diff, action: &str) -> usize {
    diff.admit
        .iter()
        .filter(|item| item.action == action)
        .count()
}

/// Append one plain-comparison sweep atomically: Admissions, sweep act, and `produced` links.
/// Held bytes must already exist, so possession still precedes the record that claims it.
#[allow(clippy::too_many_arguments)]
pub fn apply_plain<E>(
    tx: &mut Txn<'_>,
    root: &Path,
    now: f64,
    source: &str,
    collection: &str,
    connector: &str,
    observations: &[Map<String, Json>],
    examined: E,
    withheld: &BTreeSet<String>,
    scope: &Json,
    act_detail: Map<String, Json>,
    actor: &str,
    written_by: Option<&str>,
) -> Result<Applied, WriteError>
where
    E: Fn(&str) -> bool,
{
    apply_plain_because(
        tx,
        root,
        now,
        source,
        collection,
        connector,
        observations,
        examined,
        withheld,
        scope,
        act_detail,
        actor,
        written_by,
        "a confirmed Bulk Source sweep",
    )
}

/// The same atomic sweep with provenance supplied by the one caller whose collection was
/// confirmed by scheduled activity rather than a person at the Source door.
#[allow(clippy::too_many_arguments)]
pub fn apply_plain_because<E>(
    tx: &mut Txn<'_>,
    root: &Path,
    now: f64,
    source: &str,
    collection: &str,
    connector: &str,
    observations: &[Map<String, Json>],
    examined: E,
    withheld: &BTreeSet<String>,
    scope: &Json,
    act_detail: Map<String, Json>,
    actor: &str,
    written_by: Option<&str>,
    because: &str,
) -> Result<Applied, WriteError>
where
    E: Fn(&str) -> bool,
{
    apply_because(
        tx,
        root,
        now,
        source,
        collection,
        connector,
        observations,
        examined,
        withheld,
        scope,
        act_detail,
        actor,
        written_by,
        because,
        |_, _| None,
    )
}

/// Append a sweep with the connector's stable comparison rule. SQLite uses
/// this to preserve the oracle's kept/widened semantics for withheld columns;
/// all other native connectors use [`apply_plain_because`].
#[allow(clippy::too_many_arguments)]
pub fn apply_because<E, C>(
    tx: &mut Txn<'_>,
    root: &Path,
    now: f64,
    source: &str,
    collection: &str,
    connector: &str,
    observations: &[Map<String, Json>],
    examined: E,
    withheld: &BTreeSet<String>,
    scope: &Json,
    act_detail: Map<String, Json>,
    actor: &str,
    written_by: Option<&str>,
    because: &str,
    compare: C,
) -> Result<Applied, WriteError>
where
    E: Fn(&str) -> bool,
    C: Fn(&Map<String, Json>, &Map<String, Json>) -> Option<&'static str>,
{
    apply_stamped(
        tx,
        root,
        now,
        source,
        collection,
        connector,
        observations,
        examined,
        withheld,
        scope,
        act_detail,
        actor,
        written_by,
        because,
        compare,
        &crate::source_records::unstamped,
    )
}

/// [`apply_because`] for a call whose acts say more of it: `stamp` sees the sweep's act before it
/// is appended.
#[allow(clippy::too_many_arguments)]
pub fn apply_stamped<E, C>(
    tx: &mut Txn<'_>,
    root: &Path,
    now: f64,
    source: &str,
    collection: &str,
    connector: &str,
    observations: &[Map<String, Json>],
    examined: E,
    withheld: &BTreeSet<String>,
    scope: &Json,
    mut act_detail: Map<String, Json>,
    actor: &str,
    written_by: Option<&str>,
    because: &str,
    compare: C,
    stamp: crate::source_records::Stamp<'_>,
) -> Result<Applied, WriteError>
where
    E: Fn(&str) -> bool,
    C: Fn(&Map<String, Json>, &Map<String, Json>) -> Option<&'static str>,
{
    let prior = latest_in_txn(tx, source)?;
    let diff = self::compare(&prior, observations, examined, withheld, compare)
        .map_err(|detail| WriteError::Refused { detail })?;
    for item in &diff.admit {
        if item.observation.get("state").and_then(Json::as_str) == Some("present") {
            let digest = item
                .observation
                .get("digest")
                .and_then(Json::as_str)
                .unwrap_or_default();
            if !blob(root, digest).is_some_and(|path| path.is_file()) {
                return Err(WriteError::Refused {
                    detail: format!(
                        "no bytes are held for {digest}; possession must come before the record of it"
                    ),
                });
            }
        }
    }
    // Admission is the spine's intrinsic definition, pinned by `_admission` rather than a
    // definition row. Its version is the same literal 1 on Python's write path.
    let admission_version = 1;
    let produced_version = version(tx, "produced")?;
    let batch = next("batch")?;
    let mut admissions = Vec::new();
    for item in &diff.admit {
        admissions.push((
            next("adm")?,
            present_admission(source, collection, connector, item, &batch, scope, now)?,
        ));
    }
    for object in &diff.absent {
        admissions.push((
            next("adm")?,
            absent_admission(source, collection, connector, object, &batch, scope, now)?,
        ));
    }
    let records = admissions
        .iter()
        .map(|(id, body)| EntryRecord {
            id: id.clone(),
            family: "admission".into(),
            def_name: Some("admission".into()),
            def_version: Some(admission_version),
            body: body.clone(),
            attributed_to: actor.into(),
            written_by: written_by.map(str::to_owned),
            recorded_at: now,
            origin: None,
            link_from: None,
            link_to: None,
            link_relation: None,
            link_relation_version: None,
        })
        .collect::<Vec<_>>();
    tx.append_entries(&records)?;
    let admitted: Vec<String> = admissions.iter().map(|(id, _)| id.clone()).collect();

    act_detail.insert(
        "written_by".into(),
        written_by.map_or(Json::Null, |value| Json::String(value.into())),
    );
    act_detail.insert("collection".into(), Json::String(collection.into()));
    act_detail.insert("connector".into(), Json::String(connector.into()));
    act_detail.insert("batch".into(), Json::String(batch.clone()));
    act_detail.insert("scope".into(), scope.clone());
    act_detail.insert(
        "counts".into(),
        serde_json::json!({
            "new": count(&diff, "new"), "changed": count(&diff, "changed"),
            "reappeared": count(&diff, "reappeared"), "kept": diff.kept.len(),
            "widened": count(&diff, "widened"), "absent": diff.absent.len(),
            "unchanged": diff.unchanged.len(), "withheld": diff.withheld.len(),
            "not_examined": diff.not_examined.len()
        }),
    );
    let act = next("opr")?;
    let mut record = ActRecord {
        id: act.clone(),
        at: now,
        actor: actor.into(),
        act: "source-swept".into(),
        because: Some(because.into()),
        about: Some(Py::List(
            std::iter::once(collection)
                .chain(admitted.iter().map(String::as_str))
                .map(Py::str)
                .collect(),
        )),
        detail: Some(py(&Json::Object(act_detail))?),
        ..ActRecord::default()
    };
    stamp(&mut record)?;
    tx.append_act(&record)?;
    let mut links = Vec::with_capacity(admitted.len());
    for admission in &admitted {
        links.push(EntryRecord {
            id: next("ent")?,
            family: "entry".into(),
            def_name: Some("produced".into()),
            def_version: Some(produced_version),
            body: mentis_ops::pyjson::dict([(
                "reason",
                Py::str("observed in a Bulk Source sweep"),
            )]),
            attributed_to: actor.into(),
            written_by: written_by.map(str::to_owned),
            recorded_at: now,
            origin: None,
            link_from: Some(act.clone()),
            link_to: Some(admission.clone()),
            link_relation: Some("produced".into()),
            link_relation_version: Some(produced_version),
        });
    }
    tx.append_entries(&links)?;
    Ok(Applied {
        act,
        batch,
        admitted,
        diff,
    })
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
        let duplicate = [
            obs("a", "present", Some("aa")),
            obs("a", "present", Some("aa")),
        ];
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
