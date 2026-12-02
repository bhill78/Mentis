//! The owner's rule (2026-11-29): **a slow Rust read never hands its work to Python.** Under a
//! saturated read pool, scopes that run out of time and every core spinning, the real front, in front
//! of a stand-in Python that counts what it is sent, forwards nothing Rust owns: each read answers
//! within its lane's patience, or says it is busy (`503`, `Retry-After`, Python's `"kind": "Busy"`).
//! The person at the screen stays answered while agents saturate theirs. There is no latency class of
//! forward to count, and the front's own counts say none of either class happened here.
//! `contracts/route-table.md`, "Forwards, by class".

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use mentis_record::{Flow, Param, Position, ReadClass, ReadScope, RecordError, RecordReader, Row};
use mentis_server::front::forwards::Class;
use mentis_server::front::lanes::Lane;
use mentis_server::front::{self, Config, Running};
use mentis_server::pressure;
use mentis_server::worker_reads::{self, Read};
use serde_json::Map;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// How one class's scopes behave.
#[derive(Clone, Copy)]
struct Behaves {
    /// At most this many open at once; past it, `Busy` at once, as the real pool.
    places: usize,
    /// How long taking a snapshot takes: a CPU-starved machine.
    snapshot: Duration,
    /// How long each statement takes, and whether it then runs out of the scope's time.
    statement: Duration,
    expires: bool,
}

/// A record under contention: each class its own pool, as `READER_CAPS` has it.
struct Contended {
    foreground: Behaves,
    agent: Behaves,
    open: [AtomicUsize; 2],
}

struct Scope {
    record: Arc<Contended>,
    at: usize,
    behaves: Behaves,
}

impl Drop for Scope {
    fn drop(&mut self) {
        self.record.open[self.at].fetch_sub(1, Ordering::SeqCst);
    }
}

impl ReadScope for Scope {
    fn position(&self) -> Position {
        Position {
            entry: 1,
            operational: 1,
            delivery: 1,
        }
    }

    fn query(
        &mut self,
        _sql: &'static str,
        _params: &[Param<'_>],
        _each: &mut dyn FnMut(&dyn Row) -> Result<Flow, RecordError>,
    ) -> Result<(), RecordError> {
        std::thread::sleep(self.behaves.statement);
        if self.behaves.expires {
            return Err(RecordError::ScopeExpired);
        }
        Ok(())
    }

    fn statements(&self) -> u32 {
        0
    }
}

/// `Contended` behind an `Arc`, which scopes hold.
struct Reader(Arc<Contended>);

impl RecordReader for Reader {
    fn read_scope(&self, class: ReadClass) -> Result<Box<dyn ReadScope>, RecordError> {
        let (at, behaves) = match class {
            ReadClass::Agent => (1, self.0.agent),
            _ => (0, self.0.foreground),
        };
        let open = &self.0.open[at];
        if open.fetch_add(1, Ordering::SeqCst) >= behaves.places {
            open.fetch_sub(1, Ordering::SeqCst);
            return Err(RecordError::Busy { class: "test" });
        }
        let scope = Scope {
            record: self.0.clone(),
            at,
            behaves,
        };
        std::thread::sleep(behaves.snapshot);
        Ok(Box::new(scope))
    }

    fn corpus_id(&self) -> &str {
        ""
    }
}

/// A Python that answers everything at once and counts what isn't the front's own `/private/`.
async fn counting_python() -> (SocketAddr, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let address = listener.local_addr().unwrap();
    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let counting = seen.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            let seen = counting.clone();
            tokio::spawn(async move {
                let mut got = Vec::new();
                let mut chunk = [0; 4096];
                let end = loop {
                    if let Some(end) = got.windows(4).position(|w| w == b"\r\n\r\n") {
                        break end;
                    }
                    match stream.read(&mut chunk).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => got.extend_from_slice(&chunk[..n]),
                    }
                };
                let head = String::from_utf8_lossy(&got[..end]).into_owned();
                let target = head.split(' ').nth(1).unwrap_or("").to_owned();
                if target.starts_with("/private/") {
                    let _ = stream
                        .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n")
                        .await;
                    return;
                }
                seen.lock().unwrap().push(target);
                let _ = stream
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{}")
                    .await;
            });
        }
    });
    (address, seen)
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("mentis-nlf-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("dist")).unwrap();
    std::fs::write(dir.join("dist/index.html"), "<index>").unwrap();
    std::fs::write(
        dir.join("dist/render-check.js"),
        "var MentisRenderCheck = {extractPost: function () { return {objects: []} }};",
    )
    .unwrap();
    dir
}

async fn front(name: &str, upstream: SocketAddr, reader: Reader, lanes: &str) -> Running {
    let scratch = scratch(name);
    let magnets = scratch.join("presentation/magnets");
    std::fs::create_dir_all(&magnets).unwrap();
    std::fs::write(
        magnets.join("mag-a.json"),
        // A definition `mentis.magnet.read` accepts (every facet Python requires): the one native
        // check hands anything less to Python, and this test is about the background place.
        r#"{"id":"mag-a","schema_version":1,
            "activation":{"mode":"manual"},"collection":{"mode":"one-time"},
            "conversation":"ent-b4a0d1538cad","identity":{"name":"Test"},
            "notifications":{"changes":false,"failures":false,"newItems":false},
            "presentation":{"renderer":"disc"},"processing":{"operations":[{"op":"extract"}]},
            "selection":{"informationTypes":["post"]},
            "sources":[{"kind":"conversation","conversation":"ent-1"}],
            "synthesis":{"mode":"manual"}}"#,
    )
    .unwrap();
    let config = Config {
        brain: scratch.clone(),
        workspace: scratch.clone(),
        host: "127.0.0.1".into(),
        port: 0,
        upstream,
        dist: scratch.join("dist"),
        route_table: None,
        secret: "the-boot-secret".into(),
        drain_limit: Duration::from_secs(5),
        mars: vec!["no-mars-here".into()],
        lanes: Some(lanes.into()),
        public_origin: None,
    };
    match front::start_with(config, Arc::new(reader)).await {
        Ok(running) => running,
        Err(front::Refused(why)) => panic!("{why}"),
    }
}

/// Every core busy until dropped.
struct Spinning(Arc<AtomicBool>, Vec<std::thread::JoinHandle<()>>);

fn spin_every_core() -> Spinning {
    let stop = Arc::new(AtomicBool::new(false));
    let cores = std::thread::available_parallelism().map_or(4, usize::from);
    let threads = (0..cores)
        .map(|_| {
            let stop = stop.clone();
            std::thread::spawn(move || {
                let mut n: u64 = 0;
                while !stop.load(Ordering::Relaxed) {
                    n = n.wrapping_mul(6364136223846793005).wrapping_add(1);
                    std::hint::black_box(n);
                }
            })
        })
        .collect();
    Spinning(stop, threads)
}

impl Drop for Spinning {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
        for thread in self.1.drain(..) {
            let _ = thread.join();
        }
    }
}

/// One GET, as `lane` asks it: its status, whether it said busy as Python does, and how long.
async fn ask(front: SocketAddr, target: &str, lane: Option<&str>) -> (u16, bool, Duration) {
    let began = Instant::now();
    let lane = lane.map_or(String::new(), |lane| format!("X-Mentis-Lane: {lane}\r\n"));
    let request = format!(
        "GET {target} HTTP/1.1\r\nHost: localhost\r\nX-Mentis-Client: 1\r\n{lane}Connection: close\r\n\r\n"
    );
    let mut stream = TcpStream::connect(front).await.unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut got = Vec::new();
    let _ = stream.read_to_end(&mut got).await;
    let text = String::from_utf8_lossy(&got);
    let status = text
        .split(' ')
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let busy =
        status == 503 && text.contains("\r\nRetry-After: ") && text.contains(r#""kind": "Busy""#);
    (status, busy, began.elapsed())
}

const ROUTES: [&str; 13] = [
    "/api/pulse?since=0.0.0",
    "/fluid/api/names?ids=ent-1",
    "/fluid/api/topics",
    "/fluid/api/posts?ids=ent-1",
    "/fluid/api/collections/conversation?id=ent-1",
    "/fluid/api/collections/thread?root=ent-1",
    "/fluid/api/objects?posts=ent-1",
    "/fluid/api/objects/live:ent-1:k",
    "/api/personas",
    "/api/turns/ent-1",
    "/api/intake",
    "/api/conversations",
    "/fluid/api/decisions?ids=ent-1",
];

/// Every read Rust owns runs out of its scope's time, on every attempt, with every core spinning,
/// from three lanes at once. This includes pulse asking what moved, names, topics and every
/// post-window shape. Python is sent nothing; every answer is busy, with the front's retry contract,
/// inside its lane's patience.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reads_that_always_run_out_of_time_are_busy_within_the_lane_s_patience_and_never_forwarded()
{
    let slow = Behaves {
        places: 8,
        snapshot: Duration::ZERO,
        statement: Duration::from_millis(300),
        expires: true,
    };
    let record = Arc::new(Contended {
        foreground: slow,
        agent: slow,
        open: Default::default(),
    });
    let (python, seen) = counting_python().await;
    let running = front(
        "expiring",
        python,
        Reader(record),
        "read.interactive=1,read.agent=2,read.external=1",
    )
    .await;
    let (address, shared) = (running.address, running.shared.clone());
    tokio::spawn(running.serve());

    // A bare pulse only reads the snapshot's position. It deliberately executes no statement, so
    // this fixture must not mistake it for a timed-out read. The `since` pulse in `ROUTES` asks
    // what moved, executes statements, and therefore exercises the bounded-patience path below.
    let (status, busy, _) = ask(address, "/api/pulse", None).await;
    assert_eq!(status, 200);
    assert!(!busy);

    let _spinning = spin_every_core();
    let mut asks = Vec::new();
    for (lane, clients, patience) in [
        (None, 4, Duration::from_secs(1)),
        (Some("agent"), 8, Duration::from_secs(2)),
        (Some("external"), 2, Duration::from_secs(1)),
    ] {
        for client in 0..clients {
            asks.push(tokio::spawn(async move {
                let mut out = Vec::new();
                for round in 0..3 {
                    let target = ROUTES[(client + round) % ROUTES.len()];
                    out.push((target, ask(address, target, lane).await, patience));
                }
                out
            }));
        }
    }
    let mut answered = 0;
    for task in asks {
        for (target, (status, busy, took), patience) in task.await.unwrap() {
            assert!(busy, "{target}: {status}, not busy as Python says it");
            // The patience, and one more attempt's start at most, with every core taken.
            assert!(
                took < patience + Duration::from_millis(1500),
                "{target}: {took:?}"
            );
            answered += 1;
        }
    }
    assert_eq!(answered, (4 + 8 + 2) * 3);
    assert!(
        seen.lock().unwrap().is_empty(),
        "forwarded: {:?}",
        seen.lock().unwrap()
    );
    let forwards = shared.forwards();
    assert_eq!(forwards.count(Class::Compat), 0);
    assert_eq!(forwards.count(Class::Availability), 0);
    assert_eq!(forwards.busy_in(Lane::Interactive), 12);
    assert_eq!(forwards.busy_in(Lane::Agent), 24);
    assert_eq!(forwards.busy_in(Lane::External), 6);
}

/// A Magnet source may report its own unavailable state in a 200, but failure to acquire the
/// request's background scope is pressure on the whole request. That waits within the caller's lane
/// and answers with the front's Busy contract; it never becomes an availability forward.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_magnet_with_no_background_place_is_busy_and_never_forwarded() {
    let full = Behaves {
        places: 0,
        snapshot: Duration::ZERO,
        statement: Duration::ZERO,
        expires: false,
    };
    let (python, seen) = counting_python().await;
    let running = front(
        "magnet-full",
        python,
        Reader(Arc::new(Contended {
            foreground: full,
            agent: full,
            open: Default::default(),
        })),
        "read.interactive=1",
    )
    .await;
    let (address, shared) = (running.address, running.shared.clone());
    tokio::spawn(running.serve());

    let (status, busy, took) =
        ask(address, "/fluid/api/magnets/mag-a/read?mode=summary", None).await;
    assert_eq!(status, 503);
    assert!(busy);
    assert!(took < Duration::from_millis(2500), "{took:?}");
    assert!(seen.lock().unwrap().is_empty());
    assert_eq!(shared.forwards().count(Class::Compat), 0);
    assert_eq!(shared.forwards().count(Class::Availability), 0);
    assert_eq!(shared.forwards().busy_in(Lane::Interactive), 1);
}

/// Sixteen agents saturate the agent pool (two places, each held 300 ms on a CPU-starved
/// snapshot) through the door's own read, while a person polls Rust's views on every core's
/// spinning: the person is answered, quickly, every time; each agent is answered or told busy
/// within the agent lane's patience; nothing goes to Python.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn agents_saturating_their_pool_leave_the_person_answered_and_send_python_nothing() {
    let record = Arc::new(Contended {
        foreground: Behaves {
            places: 8,
            snapshot: Duration::from_millis(20),
            statement: Duration::from_millis(5),
            expires: false,
        },
        agent: Behaves {
            places: 2,
            snapshot: Duration::from_millis(300),
            statement: Duration::ZERO,
            expires: false,
        },
        open: Default::default(),
    });
    let (python, seen) = counting_python().await;
    let running = front(
        "saturated",
        python,
        Reader(record.clone()),
        "read.interactive=3,read.agent=2",
    )
    .await;
    let (address, shared) = (running.address, running.shared.clone());
    tokio::spawn(running.serve());

    let _spinning = spin_every_core();
    let until = Instant::now() + Duration::from_secs(4);
    let agent_patience = Duration::from_secs(2);
    let agents: Vec<_> = (0..16)
        .map(|_| {
            let reader = Reader(record.clone());
            std::thread::spawn(move || {
                let mut out = Vec::new();
                while Instant::now() < until {
                    let began = Instant::now();
                    let got = pressure::within(agent_patience, || {
                        worker_reads::read("capabilities", &Map::new(), &reader, 0.0)
                    });
                    out.push((got, began.elapsed()));
                }
                out
            })
        })
        .collect();
    let mut person = Vec::new();
    while Instant::now() < until {
        let (status, _, took) = ask(address, "/api/personas", None).await;
        assert_eq!(status, 200, "the person was not answered");
        person.push(took);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let (mut answered, mut busy) = (0, 0);
    for agent in agents {
        for (got, took) in agent.join().unwrap() {
            match got {
                Read::Body(_) => answered += 1,
                Read::Busy => busy += 1,
                other => panic!("an agent's read under pressure was {other:?}"),
            }
            assert!(
                took < agent_patience + Duration::from_millis(800),
                "{took:?}"
            );
        }
    }
    person.sort();
    let p95 = person[person.len() * 95 / 100];
    eprintln!(
        "saturated agent pool, every core spinning: person {} answered, p95 {p95:?}; agents \
         {answered} answered, {busy} busy",
        person.len()
    );
    assert!(answered >= 10, "agents progressed: {answered}");
    assert!(busy > 0, "the pool was saturated: {busy}");
    assert!(
        p95 < Duration::from_millis(1000),
        "the person stayed answered quickly: {p95:?}"
    );
    assert!(
        seen.lock().unwrap().is_empty(),
        "forwarded: {:?}",
        seen.lock().unwrap()
    );
    assert_eq!(shared.forwards().count(Class::Compat), 0);
    assert_eq!(shared.forwards().count(Class::Availability), 0);
}

/// A case Rust doesn't own still forwards, filed as compatibility: the class exists, and so does
/// availability, but nothing else does.
#[tokio::test(flavor = "multi_thread")]
async fn a_case_rust_does_not_own_still_forwards_as_compatibility() {
    let fine = Behaves {
        places: 8,
        snapshot: Duration::ZERO,
        statement: Duration::ZERO,
        expires: false,
    };
    let (python, seen) = counting_python().await;
    let running = front(
        "compat",
        python,
        Reader(Arc::new(Contended {
            foreground: fine,
            agent: fine,
            open: Default::default(),
        })),
        "",
    )
    .await;
    let (address, shared) = (running.address, running.shared.clone());
    tokio::spawn(running.serve());
    // `?q=` with a byte Python would have to decode itself: Rust doesn't read it.
    let (status, _, _) = ask(address, "/api/personas?q=%ff", None).await;
    assert_eq!(status, 200);
    assert_eq!(seen.lock().unwrap().len(), 1);
    assert_eq!(shared.forwards().count(Class::Compat), 1);
    assert_eq!(shared.forwards().count(Class::Availability), 0);
}
