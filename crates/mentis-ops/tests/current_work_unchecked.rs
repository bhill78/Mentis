//! The record's own position refused (its read path busy) is unchecked currency, never a failed
//! model (TEST live N-1, 2026-12-08: an idle board said "being rebuilt").

use std::time::Duration;

use mentis_ops::current_work::{CurrentWork, NotCurrent};
use mentis_record::{ReadClass, ReadScope, RecordError, RecordReader};

/// A record whose every read is refused as Busy.
struct Refusing;

impl RecordReader for Refusing {
    fn read_scope(&self, _class: ReadClass) -> Result<Box<dyn ReadScope>, RecordError> {
        Err(RecordError::Busy {
            class: "foreground",
        })
    }
    fn corpus_id(&self) -> &str {
        "refusing"
    }
}

#[test]
fn a_refused_position_read_is_unchecked_not_failed() {
    let kept = CurrentWork::new();
    match kept.current(&Refusing, Duration::from_millis(10), |_| ()) {
        Err(NotCurrent::Unchecked(why)) => assert!(why.contains("in use"), "{why}"),
        other => panic!("expected Unchecked, got {other:?}"),
    }
}
