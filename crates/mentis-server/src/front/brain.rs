//! Where the front meets `mentis-record`, written to the traits alone but for the two lines that name
//! its implementation: [`Opener`] and [`verifier`].

use std::path::Path;
use std::sync::Arc;

use mentis_record::{
    Brain, BrainOpener, ChainReport, ChainVerifier, Chains, ErasureBroken, Flow, OpenRefused,
    ReadClass, RecordReader, Value,
};
use sha2::{Digest, Sha256};

/// The restore marker is part of a served Brain instance's identity. This is an act-indexed lookup,
/// never a walk over operational history.
pub const LAST_RESTORE: &str = "SELECT id FROM operational INDEXED BY idx_operational_act \
    WHERE act = 'brain-restored' ORDER BY seq DESC LIMIT 1";

fn canonical_name(root: &Path) -> Result<String, String> {
    let canonical = std::fs::canonicalize(root).map_err(|error| error.to_string())?;
    let text = canonical.to_string_lossy().into_owned();
    #[cfg(windows)]
    let text = {
        let ordinary = text
            .strip_prefix(r"\\?\UNC\")
            .map(|tail| format!(r"\\{tail}"))
            .or_else(|| text.strip_prefix(r"\\?\").map(str::to_owned))
            .unwrap_or(text);
        ordinary.replace('/', r"\").to_lowercase()
    };
    Ok(text)
}

/// The value a page names back as `X-Mentis-Brain`, matching Python's `brain_key`: the durable
/// corpus id and a fingerprint of that id, the canonical served folder and its latest restore act.
/// It is computed once when the front opens the Brain because none of those may change while open.
pub fn key(root: &Path, record: &dyn RecordReader) -> Result<Option<String>, String> {
    let corpus = record.corpus_id();
    if corpus.is_empty() {
        return Ok(None);
    }
    let mut scope = record
        .read_scope(ReadClass::Foreground)
        .map_err(|error| error.to_string())?;
    let mut restored = String::new();
    scope
        .query(LAST_RESTORE, &[], &mut |row| {
            if let Value::Text(text) = row.value(0)? {
                restored = String::from_utf8_lossy(text).into_owned();
            }
            Ok(Flow::Stop)
        })
        .map_err(|error| error.to_string())?;
    let name = canonical_name(root)?;
    let instance: String = Sha256::digest(format!("{corpus}\0{name}\0{restored}"))
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Ok(Some(format!("{corpus}@{}", &instance[..16])))
}

/// `mentis.fluid.inspect.brain_of`: `{"corpus_id", "instance"}` from the same immutable key
/// [`key`] computes (`X-Mentis-Brain`), so Needs You reads and writes share one Brain identity.
pub fn of_key(key: &Result<Option<String>, String>) -> Result<mentis_ops::pyjson::Py, String> {
    use mentis_ops::pyjson::{Py, dict};
    match key.as_ref().map_err(Clone::clone)? {
        Some(bound) => {
            let (corpus, instance) = bound
                .rsplit_once('@')
                .ok_or_else(|| "brain key missing instance separator".to_owned())?;
            Ok(dict([
                ("corpus_id", Py::str(corpus)),
                ("instance", Py::str(instance)),
            ]))
        }
        None => Ok(dict([("corpus_id", Py::None), ("instance", Py::None)])),
    }
}

/// The opener this binary uses.
pub type Opener = Brain;

/// The verifier `--verify-chains` uses.
pub fn verifier() -> impl ChainVerifier {
    Chains
}

/// Open the Brain, or say why not. The reader holds `.mentis.lock` shared for as long as it lives.
pub fn open<O: BrainOpener>(root: &Path) -> Result<Arc<dyn RecordReader>, OpenRefused> {
    Ok(Arc::new(O::open(root)?))
}

/// `--verify-chains <brain>`: each table's result, as JSON, field for field what
/// [`mentis_record::TableChain`] holds, for rows E and J15's "by both". It reads through the same
/// opener and scopes as the front, so it refuses what the front refuses. A table's erased rows are
/// those accepted as attested erasures; whether the erasures account for themselves is
/// `--verify-record`'s.
pub fn verify_chains_report<O: BrainOpener, V: ChainVerifier>(
    root: &Path,
    verifier: &V,
) -> Result<String, String> {
    let reader = O::open(root).map_err(|why| why.to_string())?;
    let report = verifier
        .verify_report(&reader)
        .map_err(|why| why.to_string())?;
    let rows: Vec<serde_json::Value> = report
        .tables
        .iter()
        .map(|table| {
            serde_json::json!({
                "table": table.table,
                "rows": table.rows,
                "head": table.head,
                "broke_at_seq": table.broke_at_seq,
                "erased": table.erased,
            })
        })
        .collect();
    Ok(serde_json::Value::Array(rows).to_string())
}

/// `--verify-record <brain>`: the whole verify in the shape of Python's `Store.verify_chain`:
/// `intact`, each stream, and the erasures (`erasure-design.md` 1.4).
pub fn verify_record_report<O: BrainOpener, V: ChainVerifier>(
    root: &Path,
    verifier: &V,
) -> Result<String, String> {
    let reader = O::open(root).map_err(|why| why.to_string())?;
    let report = verifier
        .verify_report(&reader)
        .map_err(|why| why.to_string())?;
    Ok(record_report_json(&report).to_string())
}

/// [`verify_record_report`]'s JSON: Python's `Store.verify_chain`, field for field.
pub fn record_report_json(report: &ChainReport) -> serde_json::Value {
    let mut streams = serde_json::Map::new();
    for table in &report.tables {
        streams.insert(
            table.table.to_string(),
            serde_json::json!({
                "rows": table.rows,
                "chained": table.chained,
                "before_the_chain": table.before_the_chain,
                "head": table.head,
                "broken_at": table.broken_at.as_ref().map(|b| serde_json::json!({
                    "seq": b.seq, "id": b.id, "why": b.why,
                })),
                "erased": table.erased,
            }),
        );
    }
    let erasures = &report.erasures;
    let broken = erasures.broken.as_ref().map(|broken| match broken {
        ErasureBroken::Act { deletion, why } => {
            serde_json::json!({"deletion": deletion, "why": why})
        }
        ErasureBroken::Row { table, id, why } => {
            serde_json::json!({"table": table, "id": id, "why": why})
        }
    });
    serde_json::json!({
        "intact": report.intact(),
        "streams": streams,
        "erasures": {
            "acts": erasures.acts,
            "rows": erasures.rows,
            "pending": erasures.pending,
            "broken": broken,
        },
        "chained_from_first_row": report.chained_from_first_row,
    })
}
