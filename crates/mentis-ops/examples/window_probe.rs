//! MEASUREMENT ONLY: the Conversation window read against a Brain, read-only, the way the front
//! reads it (`mentis-record`'s read-only, `query_only` connections). Prints, per Conversation and
//! form, the statements run, the answer's bytes and the time, cold (first) and warm (median of 5).
//!
//!     cargo run --release -p mentis-ops --example window_probe -- <brain dir> <cid>[,<cid>...]

use std::time::{Duration, Instant};

use mentis_ops::conversation_window::{ConversationWindow, ConversationWindowArgs, Mode};
use mentis_ops::{ReadOp, ReadRequest};
use mentis_record::{Brain, BrainOpener, ReadClass, RecordReader};

fn once(brain: &dyn RecordReader, cid: &str, mode: Mode) -> (u32, usize, Duration, usize, usize) {
    let mut scope = brain.read_scope(ReadClass::Foreground).unwrap();
    let before = scope.statements();
    let started = Instant::now();
    let read = ConversationWindow
        .read(
            scope.as_mut(),
            &ReadRequest {
                args: ConversationWindowArgs {
                    conversation: cid.to_owned(),
                    mode,
                    size: 20,
                    replies: 20,
                },
                cursor: None,
                limit: None,
                deadline: Instant::now() + Duration::from_secs(60),
            },
        )
        .unwrap();
    let row = read.rows.into_iter().next().unwrap().0;
    let text = row.dumps();
    let elapsed = started.elapsed();
    let json: serde_json::Value = serde_json::from_str(&text).unwrap();
    let n = |k: &str| json[k].as_array().map_or(0, Vec::len);
    (scope.statements() - before, text.len(), elapsed, n("turns"), n("pending"))
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let brain = Brain::open(std::path::Path::new(&args[1])).unwrap();
    for cid in args[2].split(',') {
        let modes: Vec<(&str, Mode)> = vec![("recent", Mode::Recent)];
        for (name, mode) in modes {
            let cold = once(&brain, cid, mode.clone());
            let mut warm: Vec<_> = (0..5).map(|_| once(&brain, cid, mode.clone())).collect();
            warm.sort_by_key(|w| w.2);
            let w = &warm[2];
            println!(
                "{cid} {name}: statements {} bytes {} views {} pending {} cold {:.1} ms warm {:.1} ms",
                cold.0,
                cold.1,
                cold.3,
                cold.4,
                cold.2.as_secs_f64() * 1e3,
                w.2.as_secs_f64() * 1e3
            );
        }
    }
}
