//! Bounded cadence identities for scheduled Magnet collection.
//!
//! This module does not start work. It only turns the already-recorded cadence and a time into the
//! stable operation-key slot the append-only record uses to make one collection per slot.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Mutex;

use mentis_ops::magnet::MagnetDefinition;
use mentis_record::write::{Txn, WriteError};
use mentis_record::{Flow, Param, ReadClass, ReadScope, RecordReader};
use serde_json::Value as Json;

pub const PASS_EVERY_S: f64 = 300.0;
pub const CADENCE_LEAST_S: f64 = 300.0;
pub const MAGNETS_MOST: usize = 5;
pub const COLLECTIONS_MOST: usize = 5;
pub const REFRESH_PER_COLLECTION_MOST: usize = 1;
pub const ATTEMPTS_PER_SLOT_MOST: usize = 2;
pub const ACTIVATE_WITHIN_S: f64 = 120.0;
pub const CRON_BACK_MINUTES: i64 = 60 * 24 * 7;
pub const DUE_OP_PREFIX: &str = "magnet-due:";
pub const DUE_WRITER: &str = "scheduled:magnet-due";

const AUTHOR: &str = "SELECT actor FROM operational INDEXED BY idx_operational_conversation \
    WHERE conversation = ?1 AND act = 'magnet-extracted' \
    AND json_extract(detail, '$.magnet') = ?2 ORDER BY seq DESC LIMIT 1";
const COLLECTED: &str = "SELECT 1 FROM operational INDEXED BY idx_operational_actor \
    WHERE actor = ?1 AND act = 'operation-keyed' \
    AND json_extract(detail, '$.op') = ?2 ORDER BY seq LIMIT 1";

pub const STATEMENTS: [&str; 2] = [AUTHOR, COLLECTED];

#[derive(Clone, Debug, PartialEq)]
pub struct Scheduled {
    pub magnet: String,
    pub config: Json,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Due {
    pub magnet: String,
    pub config: Json,
    pub slot: String,
    pub author: String,
    pub op: String,
}

/// This server process's attempt count, one entry per Magnet and only for its current slot.
#[derive(Debug, Default)]
pub struct Attempts {
    held: Mutex<BTreeMap<String, (String, usize)>>,
}

impl Attempts {
    pub fn of(&self, magnet: &str, slot: &str) -> usize {
        self.held
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(magnet)
            .filter(|(held, _)| held == slot)
            .map_or(0, |(_, count)| *count)
    }

    /// Count before anything is fetched or activated, so a partial failure is not a free attempt.
    pub fn attempted(&self, magnet: &str, slot: &str) -> usize {
        let mut held = self
            .held
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let count = held
            .get(magnet)
            .filter(|(held, _)| held == slot)
            .map_or(1, |(_, count)| count.saturating_add(1));
        held.insert(magnet.to_owned(), (slot.to_owned(), count));
        count
    }

    pub fn forget(&self) {
        self.held
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }

    pub fn len(&self) -> usize {
        self.held
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

fn magnet_id(value: &str) -> bool {
    value.len() > 4
        && value.len() <= 64
        && value.starts_with("mag-")
        && value[4..]
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

/// Every readable scheduled definition, in id order. This is the whole of an idle pass.
pub fn scheduled(root: &Path) -> Vec<Scheduled> {
    let folder = root.join("presentation").join("magnets");
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut paths = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().and_then(|extension| extension.to_str()) == Some("json"))
        .collect::<Vec<_>>();
    paths.sort();
    paths
        .into_iter()
        .filter_map(|path| {
            let magnet = path.file_stem()?.to_str()?.to_owned();
            if !magnet_id(&magnet) {
                return None;
            }
            let raw = std::fs::read_to_string(path).ok()?;
            MagnetDefinition::parse(&magnet, &raw).ok()?;
            let mut config: Json = serde_json::from_str(&raw).ok()?;
            config.as_object_mut()?.remove("schema_version");
            (config.get("collection")?.get("mode")?.as_str()? == "scheduled")
                .then_some(Scheduled { magnet, config })
        })
        .collect()
}

fn text(row: &dyn mentis_record::Row, at: usize) -> Option<String> {
    row.value(at).ok()?.text().map(str::to_owned)
}

fn author_of(
    scope: &mut dyn ReadScope,
    magnet: &str,
    config: &Json,
) -> Result<Option<String>, String> {
    let Some(conversation) = config.get("conversation").and_then(Json::as_str) else {
        return Ok(None);
    };
    let mut author = None;
    scope
        .query(
            AUTHOR,
            &[Param::Text(conversation), Param::Text(magnet)],
            &mut |row| {
                author = text(row, 0).filter(|author| !author.trim().is_empty());
                Ok(Flow::Stop)
            },
        )
        .map_err(|error| error.to_string())?;
    Ok(author)
}

pub(crate) fn due_author_in(
    tx: &mut Txn<'_>,
    magnet: &str,
    conversation: &str,
    author: &str,
) -> Result<bool, WriteError> {
    let mut latest = None;
    tx.query(
        AUTHOR,
        &[Param::Text(conversation), Param::Text(magnet)],
        &mut |row| {
            latest = text(row, 0).filter(|value| !value.trim().is_empty());
            Ok(Flow::Stop)
        },
    )?;
    Ok(latest.as_deref() == Some(author))
}

/// Recheck the scheduled credential's whole scope immediately before activation: this Magnet is
/// still scheduled, the key is this Magnet's due namespace, and its own latest collection author
/// is the Participant presented by the pass.
pub fn due_footing(
    record: &dyn RecordReader,
    root: &Path,
    magnet: &str,
    author: &str,
    op: &str,
) -> Result<bool, String> {
    if !op.starts_with(&format!("{DUE_OP_PREFIX}{magnet}:")) {
        return Ok(false);
    }
    let Some(scheduled) = scheduled(root)
        .into_iter()
        .find(|scheduled| scheduled.magnet == magnet)
    else {
        return Ok(false);
    };
    let mut scope = record
        .read_scope(ReadClass::Background)
        .map_err(|error| error.to_string())?;
    Ok(author_of(&mut *scope, magnet, &scheduled.config)?.as_deref() == Some(author))
}

fn already_collected(scope: &mut dyn ReadScope, author: &str, op: &str) -> Result<bool, String> {
    let mut found = false;
    scope
        .query(
            COLLECTED,
            &[Param::Text(author), Param::Text(op)],
            &mut |_row| {
                found = true;
                Ok(Flow::Stop)
            },
        )
        .map_err(|error| error.to_string())?;
    Ok(found)
}

/// At most five due definitions. With no scheduled definition this opens no record scope.
pub fn due(
    record: &dyn RecordReader,
    root: &Path,
    now: f64,
    attempted: impl Fn(&str, &str) -> usize,
) -> Result<Vec<Due>, String> {
    let scheduled = scheduled(root);
    if scheduled.is_empty() {
        return Ok(Vec::new());
    }
    let mut scope = record
        .read_scope(ReadClass::Background)
        .map_err(|error| error.to_string())?;
    let mut out = Vec::new();
    for scheduled in scheduled {
        let Some(schedule) = scheduled
            .config
            .get("collection")
            .and_then(|collection| collection.get("schedule"))
            .and_then(Json::as_str)
        else {
            continue;
        };
        let Some(slot) = slot_of(schedule, now) else {
            continue;
        };
        let Some(author) = author_of(&mut *scope, &scheduled.magnet, &scheduled.config)? else {
            continue;
        };
        let op = op_for(&scheduled.magnet, &slot);
        if already_collected(&mut *scope, &author, &op)?
            || attempted(&scheduled.magnet, &slot) >= ATTEMPTS_PER_SLOT_MOST
        {
            continue;
        }
        out.push(Due {
            magnet: scheduled.magnet,
            config: scheduled.config,
            slot,
            author,
            op,
        });
        if out.len() >= MAGNETS_MOST {
            break;
        }
    }
    Ok(out)
}

fn bound_collections(config: &Json) -> Vec<String> {
    let mut out = Vec::new();
    for collection in config
        .get("sources")
        .and_then(Json::as_array)
        .into_iter()
        .flatten()
        .filter_map(|source| source.get("collection"))
        .filter_map(Json::as_str)
        .map(str::trim)
        .filter(|collection| !collection.is_empty())
    {
        if !out.iter().any(|held| held == collection) {
            out.push(collection.to_owned());
        }
    }
    out
}

fn truthy(value: Option<&Json>) -> bool {
    match value {
        None | Some(Json::Null) => false,
        Some(Json::Bool(value)) => *value,
        Some(Json::Number(value)) => value.as_f64() != Some(0.0),
        Some(Json::String(value)) => !value.is_empty(),
        Some(Json::Array(value)) => !value.is_empty(),
        Some(Json::Object(value)) => !value.is_empty(),
    }
}

/// One bounded synchronous pass. Hooks are the one Source refresh path and the one activation path;
/// this function adds neither transport nor retry and counts an attempt before invoking either.
#[allow(clippy::too_many_arguments)]
pub fn one_pass(
    record: &dyn RecordReader,
    root: &Path,
    now: f64,
    attempts: &Attempts,
    scheduled_allowed: bool,
    acquire: bool,
    mut refresh: impl FnMut(&str, &str) -> Json,
    mut activate: impl FnMut(&Due) -> Result<(u16, Json), String>,
) -> Result<Json, String> {
    let found = due(record, root, now, |magnet, slot| attempts.of(magnet, slot))?;
    let mut collected = Vec::new();
    let mut refreshed = Vec::new();
    let mut not_collected = Vec::new();
    let mut answer = serde_json::json!({
        "at": now,
        "due": found.iter().map(|due| due.magnet.clone()).collect::<Vec<_>>(),
        "collected": collected,
        "refreshed": refreshed,
        "not_collected": not_collected,
        "magnets_most": MAGNETS_MOST,
        "attempts_most": ATTEMPTS_PER_SLOT_MOST
    });
    if found.is_empty() {
        return Ok(answer);
    }
    if !scheduled_allowed {
        answer["not_collected"] = Json::Array(
            found
                .iter()
                .map(|due| serde_json::json!({
                    "magnet": due.magnet,
                    "why": "the owner has revoked scheduled activity on this installation (`python -m mentis.owner_auth scheduled allow` restores it)"
                }))
                .collect(),
        );
        answer["revoked"] = Json::Bool(true);
        return Ok(answer);
    }

    let mut already = BTreeSet::new();
    let mut fetched = 0usize;
    for due in found {
        let attempt = attempts.attempted(&due.magnet, &due.slot);
        if acquire {
            for collection in bound_collections(&due.config) {
                if already.contains(&collection) {
                    refreshed.push(serde_json::json!({
                        "collection": collection, "refreshed": false,
                        "why": "this pass has already refreshed it for another Magnet"
                    }));
                    continue;
                }
                if fetched >= COLLECTIONS_MOST {
                    refreshed.push(serde_json::json!({
                        "collection": collection, "refreshed": false,
                        "why": format!("this pass has refreshed {COLLECTIONS_MOST}")
                    }));
                    continue;
                }
                already.insert(collection.clone());
                fetched += REFRESH_PER_COLLECTION_MOST;
                refreshed.push(refresh(&collection, &due.author));
            }
        }
        match activate(&due) {
            Err(why) => not_collected.push(serde_json::json!({
                "magnet": due.magnet, "why": why, "attempt": attempt,
                "attempts_most": ATTEMPTS_PER_SLOT_MOST
            })),
            Ok((status, said))
                if matches!(status, 200 | 201)
                    && !truthy(said.get("refused"))
                    && !truthy(said.get("error")) =>
            {
                collected.push(serde_json::json!({
                    "magnet": due.magnet, "slot": due.slot, "status": status,
                    "post": said.get("post").cloned().unwrap_or(Json::Null),
                    "batch": said.pointer("/artifact/ref").cloned().unwrap_or(Json::Null)
                }));
            }
            Ok((status, said)) => {
                let why = said
                    .get("error")
                    .filter(|error| truthy(Some(error)))
                    .cloned()
                    .unwrap_or_else(|| Json::String(format!("answered {status}")));
                not_collected.push(serde_json::json!({
                    "magnet": due.magnet, "status": status, "why": why,
                    "attempt": attempt, "attempts_most": ATTEMPTS_PER_SLOT_MOST
                }));
            }
        }
    }
    answer["collected"] = Json::Array(collected);
    answer["refreshed"] = Json::Array(refreshed);
    answer["not_collected"] = Json::Array(not_collected);
    Ok(answer)
}

fn iso_seconds(value: &str) -> Option<u64> {
    let value = value.strip_prefix('P')?;
    if value.is_empty() {
        return None;
    }
    let (date, time, has_time) = value
        .split_once('T')
        .map_or((value, "", false), |(date, time)| (date, time, true));
    if has_time && time.is_empty() {
        return None;
    }
    let parse = |mut text: &str, units: &[char]| -> Option<Vec<u64>> {
        let mut out = vec![0; units.len()];
        let mut seen = vec![false; units.len()];
        let mut after = None;
        while !text.is_empty() {
            let digits = text.bytes().take_while(u8::is_ascii_digit).count();
            if digits == 0 {
                return None;
            }
            let number = text[..digits].parse::<u64>().ok()?;
            let unit = text[digits..].chars().next()?;
            let at = units.iter().position(|candidate| *candidate == unit)?;
            if seen[at] || after.is_some_and(|after| at <= after) {
                return None;
            }
            seen[at] = true;
            after = Some(at);
            out[at] = number;
            text = &text[digits + unit.len_utf8()..];
        }
        Some(out)
    };
    let date = parse(date, &['W', 'D'])?;
    let time = parse(time, &['H', 'M', 'S'])?;
    let seconds = date[0]
        .checked_mul(7 * 86_400)?
        .checked_add(date[1].checked_mul(86_400)?)?
        .checked_add(time[0].checked_mul(3_600)?)?
        .checked_add(time[1].checked_mul(60)?)?
        .checked_add(time[2])?;
    (seconds > 0).then_some(seconds)
}

fn cron_field(value: &str, low: u32, high: u32) -> Option<BTreeSet<u32>> {
    if value.is_empty()
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'*' | b'/' | b',' | b'-'))
    {
        return None;
    }
    let mut out = BTreeSet::new();
    for part in value.split(',') {
        let (range, every) = part
            .split_once('/')
            .map_or(Some((part, 1)), |(range, every)| {
                Some((range, every.parse::<u32>().ok()?))
            })?;
        if every == 0 {
            return None;
        }
        let (first, last) = if range == "*" {
            (low, high)
        } else if let Some((first, last)) = range.split_once('-') {
            (first.parse().ok()?, last.parse().ok()?)
        } else {
            let one = range.parse().ok()?;
            (one, one)
        };
        if first < low || last > high || first > last {
            return None;
        }
        out.extend((first..=last).step_by(every as usize));
    }
    (!out.is_empty()).then_some(out)
}

fn cron(value: &str) -> Option<[BTreeSet<u32>; 5]> {
    let fields = value.split(' ').collect::<Vec<_>>();
    let [minute, hour, day, month, weekday] = fields.as_slice() else {
        return None;
    };
    let mut weekday = cron_field(weekday, 0, 7)?;
    if weekday.remove(&7) {
        weekday.insert(0);
    }
    Some([
        cron_field(minute, 0, 59)?,
        cron_field(hour, 0, 23)?,
        cron_field(day, 1, 31)?,
        cron_field(month, 1, 12)?,
        weekday,
    ])
}

fn cron_matches(fields: &[BTreeSet<u32>; 5], minute_at: i64) -> bool {
    let seconds = minute_at.saturating_mul(60);
    let civil = mentis_ops::working::civil_of(seconds, 0);
    let weekday = (seconds.div_euclid(86_400) + 4).rem_euclid(7) as u32;
    let day = fields[2].contains(&civil.day);
    let weekday = fields[4].contains(&weekday);
    let both_said = fields[2].len() != 31 && fields[4].len() != 7;
    fields[0].contains(&civil.minute)
        && fields[1].contains(&civil.hour)
        && fields[3].contains(&civil.month)
        && if both_said {
            day || weekday
        } else {
            day && weekday
        }
}

pub fn slot_of(schedule: &str, now: f64) -> Option<String> {
    if !now.is_finite() {
        return None;
    }
    let schedule = schedule.trim();
    if schedule.is_empty() {
        return None;
    }
    if let Some(seconds) = iso_seconds(schedule) {
        let period = seconds.max(CADENCE_LEAST_S as u64);
        return Some(format!(
            "every{period}s@{}",
            (now / period as f64).floor() as i64
        ));
    }
    let fields = cron(schedule)?;
    let mut minute = (now / 60.0).floor() as i64;
    for _ in 0..=CRON_BACK_MINUTES {
        if cron_matches(&fields, minute) {
            let civil = mentis_ops::working::civil_of(minute.saturating_mul(60), 0);
            return Some(format!(
                "cron@{:04}-{:02}-{:02}T{:02}:{:02}Z",
                civil.year, civil.month, civil.day, civil.hour, civil.minute
            ));
        }
        minute = minute.saturating_sub(1);
    }
    None
}

pub fn op_for(magnet: &str, slot: &str) -> String {
    format!("{DUE_OP_PREFIX}{magnet}:{slot}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use mentis_record::{Position, RecordError, Row, Value};

    fn root(name: &str) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!(
            "mentis-magnet-due-{name}-{}-{}",
            std::process::id(),
            crate::mars::links::random_hex(4).unwrap()
        ));
        std::fs::create_dir_all(root.join("presentation/magnets")).unwrap();
        root
    }

    fn definition(id: &str, mode: &str) -> Json {
        serde_json::json!({
            "id": id,
            "conversation": "ent-magnet-conversation",
            "sources": [{"kind": "conversation", "conversation": "ent-2865e11386f6"}],
            "selection": {"informationTypes": ["post"]},
            "collection": if mode == "scheduled" {
                serde_json::json!({"mode": "scheduled", "schedule": "PT1H"})
            } else {
                serde_json::json!({"mode": "one-time"})
            },
            "synthesis": {"mode": "manual"},
            "notifications": {"newItems": false, "changes": false, "failures": false},
            "presentation": {"renderer": "disc"},
            "activation": {"mode": "manual"},
            "processing": {"operations": [{"op": "extract"}]},
            "schema_version": 1
        })
    }

    struct NoRecord;

    impl RecordReader for NoRecord {
        fn read_scope(
            &self,
            _class: ReadClass,
        ) -> Result<Box<dyn ReadScope>, mentis_record::RecordError> {
            panic!("an idle due pass opened the record")
        }

        fn corpus_id(&self) -> &str {
            "corpus-idle"
        }
    }

    struct OneRow(String);

    impl Row for OneRow {
        fn column_count(&self) -> usize {
            1
        }

        fn value(&self, column: usize) -> Result<Value<'_>, RecordError> {
            if column == 0 {
                Ok(Value::Text(self.0.as_bytes()))
            } else {
                Err(RecordError::NoSuchColumn { column })
            }
        }
    }

    struct DueScope(Arc<AtomicUsize>);

    impl ReadScope for DueScope {
        fn position(&self) -> Position {
            Position::default()
        }

        fn query(
            &mut self,
            sql: &'static str,
            _params: &[Param<'_>],
            each: &mut dyn FnMut(&dyn Row) -> Result<Flow, RecordError>,
        ) -> Result<(), RecordError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            if sql == AUTHOR {
                each(&OneRow("ent-author".into()))?;
            } else {
                assert_eq!(sql, COLLECTED);
            }
            Ok(())
        }

        fn statements(&self) -> u32 {
            self.0.load(Ordering::SeqCst) as u32
        }
    }

    struct DueRecord(Arc<AtomicUsize>);

    impl RecordReader for DueRecord {
        fn read_scope(&self, class: ReadClass) -> Result<Box<dyn ReadScope>, RecordError> {
            assert_eq!(class, ReadClass::Background);
            Ok(Box::new(DueScope(self.0.clone())))
        }

        fn corpus_id(&self) -> &str {
            "corpus-due"
        }
    }

    #[test]
    fn iso_slots_have_the_python_floor_and_identity() {
        let base = 1_000_000_800.0;
        let first = slot_of("PT1H", base).unwrap();
        assert_eq!(
            slot_of("PT1H", base + 3599.0).as_deref(),
            Some(first.as_str())
        );
        assert_ne!(
            slot_of("PT1H", base + 3600.0).as_deref(),
            Some(first.as_str())
        );
        let short = slot_of("PT1S", base).unwrap();
        assert_eq!(short, "every300s@3333336");
        assert_eq!(
            slot_of("PT1S", base + 299.0).as_deref(),
            Some(short.as_str())
        );
        assert_ne!(
            slot_of("PT1S", base + 300.0).as_deref(),
            Some(short.as_str())
        );
    }

    #[test]
    fn cron_names_the_latest_matching_utc_minute_and_refuses_later_forms() {
        let noon = 1_795_696_200.0; // 2026-11-26 12:30 UTC.
        assert_eq!(
            slot_of("0 * * * *", noon).as_deref(),
            Some("cron@2026-11-26T12:00Z")
        );
        assert_eq!(
            slot_of("*/15 * * * *", noon).as_deref(),
            Some("cron@2026-11-26T12:30Z")
        );
        assert_eq!(
            slot_of("0 0 * * *", noon).as_deref(),
            Some("cron@2026-11-26T00:00Z")
        );
        for bad in [
            "",
            "   ",
            "not a cadence",
            "0 0 * *",
            "0 0 * * * *",
            "99 * * * *",
            "P",
            "PTX",
            "P1D2W",
            "P1DT",
            "PT0H0H",
        ] {
            assert_eq!(slot_of(bad, noon), None, "{bad:?}");
        }
    }

    #[test]
    fn operation_key_is_the_due_slot() {
        assert_eq!(
            op_for("mag-a", "every300s@7"),
            "magnet-due:mag-a:every300s@7"
        );
    }

    #[test]
    fn scheduled_catalogue_is_strict_ordered_and_idle_opens_no_record() {
        let root = root("catalogue");
        let folder = root.join("presentation/magnets");
        for (id, mode) in [
            ("mag-b1c7e2f09b3d4e68", "scheduled"),
            ("mag-a1c7e2f09b3d4e68", "one-time"),
        ] {
            std::fs::write(
                folder.join(format!("{id}.json")),
                serde_json::to_vec(&definition(id, mode)).unwrap(),
            )
            .unwrap();
        }
        std::fs::write(folder.join("mag-copy.from-x.json"), b"{}").unwrap();
        assert_eq!(
            scheduled(&root)
                .iter()
                .map(|row| row.magnet.as_str())
                .collect::<Vec<_>>(),
            ["mag-b1c7e2f09b3d4e68"]
        );
        std::fs::write(
            folder.join("mag-b1c7e2f09b3d4e68.json"),
            serde_json::to_vec(&definition("mag-b1c7e2f09b3d4e68", "one-time")).unwrap(),
        )
        .unwrap();
        assert!(
            due(&NoRecord, &root, 1_000_000_800.0, |_, _| 0)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn attempts_are_bounded_to_one_current_slot_per_magnet() {
        let attempts = Attempts::default();
        assert_eq!(attempts.of("mag-a", "slot-1"), 0);
        assert_eq!(attempts.attempted("mag-a", "slot-1"), 1);
        assert_eq!(attempts.attempted("mag-a", "slot-1"), 2);
        assert_eq!(attempts.of("mag-a", "slot-1"), 2);
        assert_eq!(attempts.attempted("mag-a", "slot-2"), 1);
        assert_eq!(attempts.of("mag-a", "slot-1"), 0);
        assert_eq!(attempts.len(), 1);
        attempts.forget();
        assert!(attempts.is_empty());
    }

    #[test]
    fn due_discovery_stops_at_five_and_uses_two_scoped_reads_each() {
        let root = root("due-bound");
        let folder = root.join("presentation/magnets");
        for at in 0..8 {
            let id = format!("mag-{at:016x}");
            std::fs::write(
                folder.join(format!("{id}.json")),
                serde_json::to_vec(&definition(&id, "scheduled")).unwrap(),
            )
            .unwrap();
        }
        let statements = Arc::new(AtomicUsize::new(0));
        let found = due(
            &DueRecord(statements.clone()),
            &root,
            1_000_000_800.0,
            |_, _| 0,
        )
        .unwrap();
        assert_eq!(found.len(), MAGNETS_MOST);
        assert_eq!(statements.load(Ordering::SeqCst), MAGNETS_MOST * 2);
        assert!(found.iter().all(|due| due.author == "ent-author"));
    }

    #[test]
    fn one_pass_bounds_refreshes_attempts_and_revocation() {
        let root = root("pass-bound");
        let folder = root.join("presentation/magnets");
        for at in 0..5 {
            let id = format!("mag-{at:016x}");
            let mut config = definition(&id, "scheduled");
            config["sources"] = serde_json::json!([
                {"kind": "conversation", "conversation": "ent-2865e11386f6"},
                {"kind": "file", "collection": "col-shared"},
                {"kind": "file", "collection": format!("col-{at}")}
            ]);
            std::fs::write(
                folder.join(format!("{id}.json")),
                serde_json::to_vec(&config).unwrap(),
            )
            .unwrap();
        }
        let record = DueRecord(Arc::new(AtomicUsize::new(0)));
        let attempts = Attempts::default();
        let mut refreshes = Vec::new();
        let mut activations = 0usize;
        let pass = one_pass(
            &record,
            &root,
            1_000_000_800.0,
            &attempts,
            true,
            true,
            |collection, _| {
                refreshes.push(collection.to_owned());
                serde_json::json!({"collection": collection, "refreshed": true})
            },
            |_| {
                activations += 1;
                Ok((
                    201,
                    serde_json::json!({"post": "ent-post", "artifact": {"ref": "adm-batch"}}),
                ))
            },
        )
        .unwrap();
        assert_eq!(activations, MAGNETS_MOST);
        assert_eq!(refreshes.len(), COLLECTIONS_MOST);
        assert_eq!(pass["collected"].as_array().unwrap().len(), MAGNETS_MOST);
        assert!(attempts.len() <= MAGNETS_MOST);

        let before = attempts.len();
        let revoked = one_pass(
            &record,
            &root,
            1_000_004_400.0,
            &attempts,
            false,
            true,
            |_, _| panic!("revocation fetched a Source"),
            |_| panic!("revocation activated a Magnet"),
        )
        .unwrap();
        assert_eq!(revoked["revoked"], true);
        assert_eq!(attempts.len(), before, "revocation spends no attempt");

        for _ in 0..2 {
            let _ = one_pass(
                &record,
                &root,
                1_000_008_000.0,
                &attempts,
                true,
                false,
                |_, _| unreachable!(),
                |_| Err("activation failed".into()),
            )
            .unwrap();
        }
        let spent = one_pass(
            &record,
            &root,
            1_000_008_000.0,
            &attempts,
            true,
            false,
            |_, _| unreachable!(),
            |_| panic!("a third slot attempt ran"),
        )
        .unwrap();
        assert!(spent["due"].as_array().unwrap().is_empty());
    }
}
