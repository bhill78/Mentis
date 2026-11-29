//! `0003-operational-act-index`: a new Brain has `idx_operational_act`, "acts of kind X" is a SEARCH
//! by it, and a Brain at 0002 (not yet migrated, or rolled back) still opens.

mod support;

use mentis_record::{Brain, BrainOpener, Flow, Param, ReadClass, RecordReader};
use support::{run_python, scratch_dir};

fn new_brain(name: &str, through: Option<&str>) -> std::path::PathBuf {
    let root = scratch_dir(name).join("brain");
    // `through`: install only the migrations up to that id, as an older release made the Brain.
    run_python(
        "import sys\nfrom mentis.spine import migrations as m\nupto = sys.argv[2]\n\
         if upto:\n    ids = [x.id for x in m.MIGRATIONS]\n    m.MIGRATIONS = m.MIGRATIONS[:ids.index(upto) + 1]\n\
         from mentis.api import create_corpus\nc = create_corpus(sys.argv[1])\n\
         getattr(c, 'close', lambda: None)()",
        &[root.to_str().unwrap(), through.unwrap_or("")],
    );
    root
}

fn plan(reader: &dyn RecordReader, sql: &'static str) -> Vec<String> {
    let mut scope = reader.read_scope(ReadClass::Agent).unwrap();
    let mut lines = Vec::new();
    scope
        .query(sql, &vec![Param::Null; sql.matches('?').count()], &mut |row| {
            lines.push(row.value(3)?.text().unwrap_or("").to_owned());
            Ok(Flow::Continue)
        })
        .unwrap();
    lines
}

#[test]
fn acts_of_a_kind_are_found_by_the_index() {
    let reader = Brain::open(&new_brain("act-index", None)).unwrap();
    for (sql, what) in [
        (
            "EXPLAIN QUERY PLAN SELECT 1 FROM operational WHERE act = ?1 LIMIT 1",
            "any act of a kind",
        ),
        (
            "EXPLAIN QUERY PLAN SELECT id FROM operational WHERE act IN (?1, ?2) ORDER BY seq",
            "the leases' acts in order",
        ),
        (
            "EXPLAIN QUERY PLAN SELECT id FROM operational WHERE act = ?1 AND seq > ?2 ORDER BY seq",
            "a kind's acts since a position",
        ),
    ] {
        let lines = plan(&reader, sql);
        assert!(
            lines.iter().any(|l| l.contains("USING") && l.contains("idx_operational_act")),
            "{what}: {lines:?}"
        );
        assert!(!lines.iter().any(|l| l == "SCAN operational"), "{what}: {lines:?}");
    }
}

#[test]
fn a_brain_without_the_index_still_opens() {
    let reader = Brain::open(&new_brain("act-index-old", Some("0002-erasure")));
    assert!(reader.is_ok(), "{:?}", reader.err());
}
