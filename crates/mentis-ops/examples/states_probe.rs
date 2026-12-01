//! MEASUREMENT ONLY: which requests' `expectation_state` the native read refuses on a Brain copy,
//! and why. Every `expectation-recorded` act is asked in batches; a refused batch is asked again
//! one request at a time, and each refusal is printed with its reason.
//!
//!     cargo run --release -p mentis-ops --example states_probe -- <brain dir>

use std::time::{Duration, Instant};

use mentis_ops::expectation_states::{ExpectationStates, ExpectationStatesArgs};
use mentis_ops::{ReadOp, ReadRequest};
use mentis_record::{Brain, BrainOpener, Flow, ReadClass, RecordReader};

const ALL: &str = "SELECT id FROM operational WHERE act = 'expectation-recorded' ORDER BY seq";

fn ask(brain: &dyn RecordReader, ids: &[String]) -> Result<usize, String> {
    let mut scope = brain.read_scope(ReadClass::Foreground).map_err(|e| format!("{e:?}"))?;
    let request = ReadRequest {
        args: ExpectationStatesArgs { ids: ids.to_vec() },
        cursor: None,
        limit: None,
        deadline: Instant::now() + Duration::from_secs(600),
    };
    ExpectationStates
        .read(scope.as_mut(), &request)
        .map(|a| a.rows.len())
        .map_err(|e| format!("{e:?}"))
}

fn main() {
    let root = std::env::args().nth(1).expect("a Brain directory");
    let brain = Brain::open(std::path::Path::new(&root)).unwrap();
    let mut ids = Vec::new();
    {
        let mut scope = brain.read_scope(ReadClass::Foreground).unwrap();
        scope
            .query(ALL, &[], &mut |row| {
                if let Some(id) = row.value(0)?.text() {
                    ids.push(id.to_owned());
                }
                Ok(Flow::Continue)
            })
            .unwrap();
    }
    println!("{} requests", ids.len());
    let mut refused = 0;
    for batch in ids.chunks(200) {
        if ask(&brain, batch).is_ok() {
            continue;
        }
        for id in batch {
            if let Err(why) = ask(&brain, std::slice::from_ref(id)) {
                refused += 1;
                println!("{id}: {why}");
            }
        }
    }
    println!("{refused} refused");
}
