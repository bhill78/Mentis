//! MEASUREMENT ONLY: M5's secondary read against a Brain, read-only, the way the front reads it.
//! Per Conversation, its newest `n` posts (default 30, the Turns Quiet draws first) are asked: the
//! statements run, the answer's bytes, how many were answered and why the rest are pending, and the
//! time, cold (first) and warm (median of 5). Prints the ids asked, for the same read of Python's
//! `/api/turns?ids=`.
//!
//!     cargo run --release -p mentis-ops --example secondary_probe -- <brain dir> <cid>[,<cid>...] [n]

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use mentis_ops::ReadRequest;
use mentis_ops::conversation_secondary::{ConversationSecondary, ConversationSecondaryArgs};
use mentis_ops::overlay::Overlay;
use mentis_ops::window::Window;
use mentis_record::{Brain, BrainOpener, Flow, Param, ReadClass, RecordReader};

const NEWEST: &str = "SELECT e.id FROM entry l JOIN entry e ON e.id = l.link_from \
     WHERE l.link_to = ?1 AND l.link_relation = 'in-conversation' AND e.family = 'entry' \
       AND e.def_name = 'contribution' AND e.link_relation IS NULL ORDER BY e.seq DESC LIMIT ?2";

fn newest(brain: &dyn RecordReader, cid: &str, n: i64) -> Vec<String> {
    let mut scope = brain.read_scope(ReadClass::Foreground).unwrap();
    let mut ids = Vec::new();
    scope
        .query(NEWEST, &[Param::Text(cid), Param::Integer(n)], &mut |row| {
            if let Some(id) = row.value(0)?.text() {
                ids.push(id.to_owned());
            }
            Ok(Flow::Continue)
        })
        .unwrap();
    ids
}

type Once = (u32, usize, Duration, usize, Vec<(String, &'static str)>);

fn once(brain: &dyn RecordReader, window: &Window, cid: &str, ids: &[String]) -> Once {
    let mut scope = brain.read_scope(ReadClass::Foreground).unwrap();
    let before = scope.statements();
    let started = Instant::now();
    let (row, why) = ConversationSecondary {
        window: Some(window),
    }
    .explained(
        scope.as_mut(),
        &ReadRequest {
            args: ConversationSecondaryArgs {
                conversation: cid.to_owned(),
                ids: ids.to_vec(),
                // What the front reads with no snapshot held: nothing live, and said so.
                overlay: Overlay::default().tolerant(Arc::new(AtomicBool::new(false))),
            },
            cursor: None,
            limit: None,
            deadline: Instant::now() + Duration::from_secs(60),
        },
    )
    .unwrap();
    let text = row.dumps();
    let elapsed = started.elapsed();
    let json: serde_json::Value = serde_json::from_str(&text).unwrap();
    let answered = json["secondary"].as_array().map_or(0, Vec::len);
    (
        scope.statements() - before,
        text.len(),
        elapsed,
        answered,
        why,
    )
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let root = std::path::Path::new(&args[1]);
    let n: i64 = args.get(3).map_or(30, |n| n.parse().unwrap());
    let brain = Brain::open(root).unwrap();
    let window = Window::new(root, &root.join("no-dist"));
    for cid in args[2].split(',') {
        let ids = newest(&brain, cid, n);
        let cold = once(&brain, &window, cid, &ids);
        let mut warm: Vec<_> = (0..5).map(|_| once(&brain, &window, cid, &ids)).collect();
        warm.sort_by_key(|w| w.2);
        println!(
            "{cid} secondary of {}: statements {} bytes {} answered {} pending {} cold {:.1} ms warm {:.1} ms",
            ids.len(),
            cold.0,
            cold.1,
            cold.3,
            cold.4.len(),
            cold.2.as_secs_f64() * 1e3,
            warm[2].2.as_secs_f64() * 1e3
        );
        for (id, why) in &cold.4 {
            println!("    pending {id}: {why}");
        }
        println!("    ids {}", ids.join(","));
    }
}
