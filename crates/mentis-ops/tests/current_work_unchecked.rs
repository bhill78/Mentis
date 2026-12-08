//! The record's own position refused because its readers are all in use is unchecked currency,
//! never a failed model (TEST live N-1, 2026-12-08: an idle board said "being rebuilt"). Any
//! other refusal, and a model whose last pass failed, stay a failure.

use std::time::Duration;

use mentis_ops::current_work::{CurrentWork, NotCurrent};
use mentis_record::{ReadClass, ReadScope, RecordError, RecordReader};

/// A record whose every read is refused with `error`.
struct Refusing(RecordError);

impl RecordReader for Refusing {
    fn read_scope(&self, _class: ReadClass) -> Result<Box<dyn ReadScope>, RecordError> {
        Err(self.0.clone())
    }
    fn corpus_id(&self) -> &str {
        "refusing"
    }
}

fn busy() -> Refusing {
    Refusing(RecordError::Busy {
        class: "foreground",
    })
}

fn asked(kept: &CurrentWork, reader: &Refusing) -> Result<(), NotCurrent> {
    kept.current(reader, Duration::from_millis(10), |_| ())
}

#[test]
fn a_busy_position_read_is_unchecked_not_failed() {
    let kept = CurrentWork::new();
    match asked(&kept, &busy()) {
        Err(NotCurrent::Unchecked(why)) => assert!(why.contains("in use"), "{why}"),
        other => panic!("expected Unchecked, got {other:?}"),
    }
}

#[test]
fn any_other_refusal_of_the_position_stays_a_failure_in_its_own_words() {
    let kept = CurrentWork::new();
    let sqlite = Refusing(RecordError::Sqlite {
        detail: "unable to open database file".into(),
    });
    match asked(&kept, &sqlite) {
        Err(NotCurrent::Failed(why)) => assert!(
            why.contains("position could not be read") && why.contains("unable to open"),
            "{why}"
        ),
        other => panic!("expected Failed, got {other:?}"),
    }
    let ledger = Refusing(RecordError::DeletionsNotHeld {
        detail: "the deletion ledger lists a permanent deletion this Brain does not hold".into(),
    });
    match asked(&kept, &ledger) {
        Err(NotCurrent::Failed(why)) => assert!(why.contains("deletion ledger"), "{why}"),
        other => panic!("expected Failed, got {other:?}"),
    }
}

#[test]
fn a_failed_pass_then_a_busy_position_read_is_still_failed() {
    let kept = CurrentWork::new();
    // A pass that fails: the model's failure is kept until a pass succeeds.
    let broken = Refusing(RecordError::Sqlite {
        detail: "disk I/O error".into(),
    });
    assert!(kept.refresh_bounded(&broken).is_err());
    let failure = kept.failed().expect("the failed pass is kept");
    match asked(&kept, &busy()) {
        Err(NotCurrent::Failed(why)) => assert_eq!(why, failure),
        other => panic!("expected Failed (Rebuilding), got {other:?}"),
    }
}
