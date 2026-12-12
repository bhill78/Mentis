//! The owner's Sources pages on a Brain made without Python, over HTTP (npsources): the Brain
//! `mentis brain create` makes, served by the Python-free route table with the owner signed in by a
//! bearer session. Manage Sources opens on its overview (the list, then a collection's row, its
//! run and its binding as unbinding changes it). The owner adds a folder through the native plan
//! and sweep, then reads it the way Manage Sources does: its objects (whole and by folder), one object's history, links and
//! pages, a page by reference, its provenance, and a phrase searched inside it. No Python runs
//! here at all: the upstream is a closed port, so anything forwarded would fail.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use mentis_ops::window::Window;
use mentis_record::{Brain, BrainOpener, Flow, ReadClass, RecordReader};
use mentis_server::front::{self, Config};
use mentis_server::object_worker_reads::{self, ReadIdentity};
use mentis_server::worker_reads::Read;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const TOKEN: &str = "sources-front-owner-token";

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

async fn send(
    address: std::net::SocketAddr,
    method: &str,
    path: &str,
    body: Option<&Value>,
    bearer: bool,
) -> (u16, Value) {
    let body = body.map(Value::to_string).unwrap_or_default();
    let framing = if method == "GET" {
        String::new()
    } else {
        format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        )
    };
    let auth = if bearer {
        format!("Authorization: Bearer {TOKEN}\r\n")
    } else {
        String::new()
    };
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream
        .write_all(
            format!(
                "{method} {path} HTTP/1.1\r\nHost: {address}\r\nX-Mentis-Client: 1\r\n\
                 {auth}{framing}Connection: close\r\n\r\n{body}"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.unwrap();
    let split = response
        .windows(4)
        .position(|bytes| bytes == b"\r\n\r\n")
        .unwrap();
    let status = std::str::from_utf8(&response[..split])
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    (
        status,
        serde_json::from_slice(&response[split + 4..]).unwrap_or(Value::Null),
    )
}

async fn get(address: std::net::SocketAddr, path: &str) -> Value {
    let (status, got) = send(address, "GET", path, None, true).await;
    assert_eq!(status, 200, "{path}: {got}");
    got
}

/// A background Source run, followed to its end.
async fn run_to_end(address: std::net::SocketAddr, key: &str, started: Value) -> Value {
    let mut view = started;
    for _ in 0..1000 {
        if view["state"] != "running" {
            return view;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
        view = get(address, &format!("/api/sources/{key}/run")).await["run"].clone();
    }
    panic!("Source run did not end: {view}")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_brain_made_without_python_reads_a_folder_it_acquired() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("sources-front-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let root = dir.join("brain");
    // what `mentis brain create` does
    mentis_record::Brain::create(&root).unwrap();
    let (owner, _welcome) = mentis_install::initialize_new_brain(&root).unwrap();
    let dist = dir.join("dist");
    std::fs::create_dir_all(&dist).unwrap();
    std::fs::write(dist.join("index.html"), "<index>").unwrap();
    let digest: String = Sha256::digest(TOKEN.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    std::fs::write(
        dir.join("brain.owner-auth.json"),
        json!({"format": 1, "install": "newbrain", "passphrase": {},
               "sessions": [{"sha256": digest, "expires": 4_000_000_000_u64, "kind": "bearer"}]})
        .to_string(),
    )
    .unwrap();
    let folder = dir.join("notes-folder");
    std::fs::create_dir_all(folder.join("deep")).unwrap();
    std::fs::write(folder.join("plan.md"), "The orchard plan.\nPrune in March.\n").unwrap();
    std::fs::write(folder.join("deep").join("pears.md"), "Pears ripen late.\nPrune lightly.\n")
        .unwrap();

    let reader = front::brain::open::<front::brain::Opener>(&root).unwrap();
    let running = front::start_with(
        Config {
            brain: root.clone(),
            workspace: dir.clone(),
            host: "127.0.0.1".into(),
            port: 0,
            upstream: "127.0.0.1:9".parse().unwrap(),
            dist,
            route_table: Some(repo_root().join("crates/mentis-server/route-table.no-python.json")),
            secret: "sources-front".into(),
            drain_limit: Duration::from_secs(2),
            mars: vec!["no-mars-here".into()],
            lanes: None,
            public_origin: None,
        },
        reader.clone(),
    )
    .await
    .unwrap();
    let address = running.address;
    let serving = tokio::spawn(running.serve());

    // Manage Sources opens on an empty Brain: no collections, every connector described, and no
    // Windows picker without the capability host that would open it.
    let listed = get(address, "/api/sources").await;
    assert_eq!(listed["collections"], json!([]), "{listed}");
    assert_eq!(listed["descriptors"][0]["id"], "filesystem", "{listed}");
    assert_eq!(listed["descriptors"].as_array().map(Vec::len), Some(11));
    assert_eq!(listed["picker"]["available"], false, "{listed}");
    assert!(
        listed["picker"]["why_not"]
            .as_str()
            .unwrap()
            .contains("python-capability-host-api"),
        "{listed}"
    );

    // The owner adds the folder: a preview, then the sweep that declares and acquires it.
    let (status, started) = send(
        address,
        "POST",
        "/api/sources/plan",
        Some(&json!({"draft": {"connector": "filesystem", "name": "Orchard notes",
                               "root": folder, "include": ["*"], "exclude": []}})),
        true,
    )
    .await;
    assert_eq!(status, 200, "{started}");
    let key = started["key"].as_str().unwrap().to_owned();
    let planned = run_to_end(address, &key, started).await;
    assert_eq!(planned["state"], "done", "{planned}");
    let draft = planned["result"]["draft"].as_str().unwrap().to_owned();
    let plan = planned["result"]["plan"].as_str().unwrap().to_owned();
    let (status, started) = send(
        address,
        "POST",
        "/api/sources/sweep",
        Some(&json!({"draft": draft, "plan": plan, "by": owner})),
        true,
    )
    .await;
    assert_eq!(status, 200, "{started}");
    let acquired = run_to_end(address, &draft, started).await;
    assert_eq!(acquired["state"], "done", "{acquired}");
    let col = acquired["result"]["collection"].as_str().unwrap().to_owned();

    // The overview lists it: bound here, acquired, its counts and its one sweep.
    let listed = get(address, "/api/sources").await;
    let rows = listed["collections"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{listed}");
    let row = &rows[0];
    assert_eq!(row["collection"], col);
    assert_eq!(row["name"], "Orchard notes");
    assert_eq!(row["state"], "acquired \u{b7} not refreshing", "{row}");
    assert_eq!(row["binding"]["bound"], true, "{row}");
    assert_eq!(row["binding"]["state"], "bound");
    assert_eq!(row["counts"]["present"], 2, "{row}");
    assert_eq!(row["counts"]["absent"], 0);
    assert_eq!(row["sweeps"].as_array().map(Vec::len), Some(1), "{row}");
    assert_eq!(row["last_sweep"]["act"], row["sweeps"][0]["act"]);
    assert_eq!(row["scope"]["revision"], Value::Null);
    assert_eq!(row["run"], Value::Null, "the acquisition ran under its draft: {row}");
    assert_eq!(row["extraction"]["sources_with_extractor"], 0, "{row}");
    // One row, by id, as the list says it. (By name is the oracle's: `_routes` decodes nothing,
    // so a name that needs escaping in a path is refused there as it is here.)
    assert_eq!(&get(address, &format!("/api/sources/{col}")).await, row);
    let escaped = get(address, "/api/sources/Orchard%20notes").await;
    assert_eq!(
        escaped["error"],
        "'Orchard%20notes' names 0 collections; give its id (col-...)"
    );
    let unknown = get(address, "/api/sources/col-000000000000").await;
    assert_eq!(
        unknown,
        json!({"error": "'col-000000000000' names 0 collections; give its id (col-...)",
               "kind": "Refused", "refused": true})
    );
    // A run nobody started is none here; Python, which might have started one, isn't here.
    let none = get(address, "/api/sources/col-000000000000/run").await;
    assert_eq!(none, json!({"run": null}));
    // The folder chooser, a local read of this machine: the places to start, then the folder.
    let (status, chooser) = send(address, "GET", "/api/sources/folders", None, true).await;
    assert_eq!(status, 200, "{chooser}");
    assert_eq!(chooser["path"], Value::Null, "{chooser}");
    assert!(
        chooser["folders"].as_array().unwrap().iter().any(|place| place["name"] == "Home"),
        "{chooser}"
    );
    let query: String = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("path", folder.to_str().unwrap())
        .finish();
    let listed_here = get(address, &format!("/api/sources/folders?{query}")).await;
    let deep = &listed_here["folders"][0];
    assert_eq!(deep["name"], "deep", "{listed_here}");
    assert!(deep["path"].as_str().unwrap().ends_with("deep"), "{listed_here}");
    assert_eq!(listed_here["refused"], Value::Null, "{listed_here}");
    let relative = get(address, "/api/sources/folders?path=notes").await;
    assert_eq!(relative["error"], "choose a folder by its absolute path", "{relative}");

    // A preview of the collection runs under its id, and its row says how it went.
    let (status, started) = send(
        address,
        "POST",
        "/api/sources/plan",
        Some(&json!({"collection": col})),
        true,
    )
    .await;
    assert_eq!(status, 200, "{started}");
    let replanned = run_to_end(address, &col, started).await;
    assert_eq!(replanned["state"], "done", "{replanned}");
    let row = get(address, &format!("/api/sources/{col}")).await;
    assert_eq!(row["run"]["kind"], "plan", "{row}");
    assert_eq!(row["run"]["state"], "done");
    assert_eq!(row["run"], replanned, "the row's run is the run's own view");

    // Manage Sources: the collection's objects, whole and one folder level at a time.
    let objects = get(address, &format!("/api/sources/{col}/objects")).await;
    assert_eq!(objects["matched"], 2, "{objects}");
    assert_eq!(objects["name"], "Orchard notes");
    let top = get(address, &format!("/api/sources/{col}/objects?prefix=/")).await;
    assert_eq!(top["prefix"], "");
    assert_eq!(top["folders"], json!([{"name": "deep", "path": "deep", "count": 1}]));
    assert_eq!(top["objects"][0]["key"], "plan.md", "{top}");
    let deep = get(address, &format!("/api/sources/{col}/objects?prefix=deep")).await;
    assert_eq!(deep["objects"][0]["key"], "deep/pears.md", "{deep}");
    let filtered = get(address, &format!("/api/sources/{col}/objects?q=PEARS")).await;
    assert_eq!(filtered["matched"], 1, "{filtered}");
    let refused = get(address, &format!("/api/sources/{col}/objects?limit=many")).await;
    assert_eq!(
        refused,
        json!({"error": "`limit` must be a whole number, not 'many'", "kind": "Refused",
               "refused": true})
    );

    // One object: its history, its links, its page, its page by reference and its provenance.
    let history = get(address, &format!("/api/sources/{col}/history?key=plan.md")).await;
    assert_eq!(history["known"], true, "{history}");
    let reference = history["observations"][0]["ref"].as_str().unwrap().to_owned();
    let links = get(address, &format!("/api/sources/{col}/links?key=plan.md")).await;
    assert_eq!(links["path"], "plan.md", "{links}");
    let page = get(address, &format!("/api/sources/{col}/page?key=plan.md")).await;
    assert_eq!(page["text"], "The orchard plan.\nPrune in March.\n", "{page}");
    let by_ref = get(address, &format!("/api/sources/page?ref={reference}&offset=4")).await;
    assert_eq!(by_ref["text"], "orchard plan.\nPrune in March.\n", "{by_ref}");
    let provenance = get(address, &format!("/api/sources/provenance?ref={reference}")).await;
    assert_eq!(provenance["what"], "an acquired observation", "{provenance}");
    assert_eq!(provenance["collection"], col);
    assert_eq!(provenance["newer_exists"], false);
    let unknown = get(address, "/api/sources/provenance?ref=adm-000000000000").await;
    assert_eq!(unknown["refused"], true, "{unknown}");

    // The plan changes on disk and is swept again: two versions of one object, compared as the
    // Object page does (`/compare`), and the older one now says a newer exists.
    std::fs::write(folder.join("plan.md"), "The orchard plan.\nPrune in April.\n").unwrap();
    let (status, started) = send(
        address,
        "POST",
        "/api/sources/plan",
        Some(&json!({"collection": col})),
        true,
    )
    .await;
    assert_eq!(status, 200, "{started}");
    let replanned = run_to_end(address, &col, started).await;
    assert_eq!(replanned["state"], "done", "{replanned}");
    let confirm = &replanned["result"]["confirm"];
    let (status, started) = send(
        address,
        "POST",
        "/api/sources/sweep",
        Some(&json!({"collection": col, "plan": confirm["plan"], "by": owner,
                     "acknowledge_binding_change": confirm["acknowledge_binding_change"]})),
        true,
    )
    .await;
    assert_eq!(status, 200, "{started}");
    let swept = run_to_end(address, &col, started).await;
    assert_eq!(swept["state"], "done", "{swept}");
    let history = get(address, &format!("/api/sources/{col}/history?key=plan.md")).await;
    let versions: Vec<String> = history["observations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|seen| seen["ref"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(versions.len(), 2, "{history}");
    let newer = versions.iter().find(|seen| **seen != reference).unwrap().clone();
    let compared = get(address, &format!("/api/sources/compare?a={reference}&b={newer}")).await;
    assert_eq!(compared["collection"], col, "{compared}");
    assert_eq!(compared["object"], "plan.md");
    assert_eq!(compared["same_bytes"], false);
    assert_eq!(compared["a"]["newer_exists"], true, "{compared}");
    assert!(compared["differences"]["digest"]["a"].is_string(), "{compared}");
    assert_eq!(compared["pages"]["a"]["text"], "The orchard plan.\nPrune in March.\n");
    assert_eq!(compared["pages"]["b"]["text"], "The orchard plan.\nPrune in April.\n");
    let pears = get(address, &format!("/api/sources/{col}/history?key=deep/pears.md")).await;
    let pears = pears["observations"][0]["ref"].as_str().unwrap().to_owned();
    let apart = get(address, &format!("/api/sources/compare?a={reference}&b={pears}")).await;
    assert_eq!(
        apart,
        json!({"error": "these are observations of two different objects; compare compares \
                         one object's versions", "kind": "Refused", "refused": true})
    );
    let missing = get(address, &format!("/api/sources/compare?a={reference}")).await;
    assert_eq!(missing["error"], "None is not an Admission in this corpus", "{missing}");
    // The Object page's Rendered view of either version, from the held bytes.
    let drawn = get(address, &format!("/api/sources/rendered?ref={reference}")).await;
    assert_eq!(drawn["text"], "The orchard plan.\nPrune in March.\n", "{drawn}");
    assert_eq!(drawn["key"], "plan.md");
    assert_eq!(drawn["truncated"], false);
    assert_eq!(drawn["embeds"], json!([]));
    assert!(drawn["cite"].as_str().unwrap().ends_with("[0:34]"), "{drawn}");
    let drawn = get(address, &format!("/api/sources/rendered?ref={newer}")).await;
    assert_eq!(drawn["text"], "The orchard plan.\nPrune in April.\n", "{drawn}");
    let nothing = get(address, "/api/sources/rendered").await;
    assert_eq!(nothing["error"], "'' is not an Admission in this corpus", "{nothing}");
    // The chip on a cite in a Turn: the first version's page cite still holds, after the file
    // changed; a span past its bytes doesn't; an identity nobody registers can't be reproduced.
    let cited = page["cite"].as_str().unwrap().to_owned();
    let enc = |cite: &str| -> String {
        url::form_urlencoded::Serializer::new(String::new())
            .append_pair("cite", cite)
            .append_pair("quote", "Prune in March")
            .finish()
    };
    let chip = get(address, &format!("/api/sources/cite?{}", enc(&cited))).await;
    assert_eq!(chip["status"], "verified", "{chip}");
    assert_eq!(chip["form"], "direct");
    assert_eq!(chip["key"], "plan.md");
    assert_eq!(chip["quote"], "Prune in March");
    let stem = cited.split('[').next().unwrap();
    let past = get(address, &format!("/api/sources/cite?{}", enc(&format!("{stem}[0:999]"))))
        .await;
    assert_eq!(past["status"], "mismatch", "{past}");
    assert_eq!(past["why"], "[0:999] is past the end (34 bytes)");
    let elsewhere = format!("{stem}~other@1+0123456789ab/0123456789ab[0:2]{{pdf-page/1:p1:0-2}}");
    let gone = get(address, &format!("/api/sources/cite?{}", enc(&elsewhere))).await;
    assert_eq!(gone["status"], "not reproducible here", "{gone}");
    assert_eq!(gone["shows"]["quote"], "Prune in March");
    let malformed = get(address, "/api/sources/cite?cite=nope").await;
    assert_eq!(
        malformed,
        json!({"cite": "nope", "status": "malformed",
               "why": "a citation starts with the source's adm- reference"})
    );
    // The structured record view is a database's (acquired only by the optional SQLite
    // capability); a folder's observation is told so, here, without Python.
    let fields = get(address, &format!("/api/sources/record?ref={newer}")).await;
    assert_eq!(
        fields,
        json!({"error": "structured record view is for SQLite observations", "kind": "Refused",
               "refused": true})
    );

    // A phrase inside the acquired text.
    let found = get(address, "/api/sources/search?q=prune").await;
    assert_eq!(found["hits"].as_array().map(Vec::len), Some(2), "{found}");
    let empty = get(address, "/api/sources/search?q=%20").await;
    assert_eq!(empty["refused"], true, "{empty}");

    // Quiet's search (`#`, palette, author finder) with the folder declared: the record's hits,
    // then the files by name, then where the words occur inside them.
    let named = get(address, "/api/references?q=pears").await;
    let rows = named["found"].as_array().unwrap();
    let name_hit = rows.iter().find(|row| row["matched"] == "name").expect("a name hit");
    assert_eq!(name_hit["key"], "deep/pears.md", "{named}");
    assert_eq!(name_hit["connector_label"], "Folder on this machine");
    assert!(
        rows.iter().all(|row| row["matched"] != "content" || row["key"] != "deep/pears.md"),
        "a file found by its name is not offered twice: {named}"
    );
    let inside = get(address, "/api/references?q=prune").await;
    let content: Vec<&Value> = inside["found"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["matched"] == "content")
        .collect();
    assert_eq!(content.len(), 2, "{inside}");
    assert_eq!(inside["not_searched"]["unreadable"], 0, "{inside}");
    assert_eq!(inside["pending"]["extractions"], 0, "{inside}");

    // Several native CLI readers can compose the same complete answer concurrently. This covers
    // the acquired content, completeness accounting and provenance rows, not only record hits.
    let record: Arc<dyn RecordReader> = Arc::new(Brain::open(&root).unwrap());
    let window = Arc::new(Window::new(&root, &dir.join("dist")));
    let expected = inside.clone();
    std::thread::scope(|threads| {
        for lane in 0..4 {
            let record = Arc::clone(&record);
            let window = Arc::clone(&window);
            let expected = expected.clone();
            threads.spawn(move || {
                let args = Map::from_iter([("q".to_owned(), json!("prune"))]);
                for attempt in 0..3 {
                    let Read::Body(body) = object_worker_reads::read(
                        "find",
                        &args,
                        &*record,
                        &window,
                        &ReadIdentity { execution: None },
                    ) else {
                        panic!("native find lane {lane}, attempt {attempt} did not answer")
                    };
                    let got: Value = serde_json::from_slice(&body).unwrap();
                    assert_eq!(got, expected, "native find lane {lane}, attempt {attempt}");
                }
            });
        }
    });
    let nothing = get(address, "/api/references?q=zzz-nowhere").await;
    assert_eq!(nothing["matched"], 0, "{nothing}");

    // Unbound on this machine: the record keeps the acquisition, the row says it isn't bound here.
    let (status, unbound) = send(
        address,
        "POST",
        "/api/sources/unbind",
        Some(&json!({"collection": col})),
        true,
    )
    .await;
    assert_eq!(status, 200, "{unbound}");
    let row = get(address, &format!("/api/sources/{col}")).await;
    assert_eq!(row["state"], "not bound on this machine", "{row}");
    assert_eq!(
        row["binding"],
        json!({"bound": false, "binding": null, "state": "not bound on this machine"})
    );
    assert_eq!(row["counts"]["present"], 2, "{row}");

    // Without the owner's session the read is the door's to refuse, never forwarded.
    let (status, _) = send(address, "GET", "/api/sources", None, false).await;
    assert_ne!(status, 503, "an unauthenticated list is answered here, never forwarded");
    let (status, _) = send(address, "GET", &format!("/api/sources/{col}/objects"), None, false)
        .await;
    assert_ne!(status, 503, "an unauthenticated read is answered here, never forwarded");

    serving.abort();
}

/// A Brain made without Python, served by the Python-free table with the owner signed in:
/// (address, owner, working folder, the serving task).
async fn owner_front(
    name: &str,
) -> (std::net::SocketAddr, String, PathBuf, tokio::task::JoinHandle<()>) {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let root = dir.join("brain");
    mentis_record::Brain::create(&root).unwrap();
    let (owner, _welcome) = mentis_install::initialize_new_brain(&root).unwrap();
    let dist = dir.join("dist");
    std::fs::create_dir_all(&dist).unwrap();
    std::fs::write(dist.join("index.html"), "<index>").unwrap();
    let digest: String = Sha256::digest(TOKEN.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    std::fs::write(
        dir.join("brain.owner-auth.json"),
        json!({"format": 1, "install": "newbrain", "passphrase": {},
               "sessions": [{"sha256": digest, "expires": 4_000_000_000_u64, "kind": "bearer"}]})
        .to_string(),
    )
    .unwrap();
    let reader = front::brain::open::<front::brain::Opener>(&root).unwrap();
    let running = front::start_with(
        Config {
            brain: root.clone(),
            workspace: dir.clone(),
            host: "127.0.0.1".into(),
            port: 0,
            upstream: "127.0.0.1:9".parse().unwrap(),
            dist,
            route_table: Some(repo_root().join("crates/mentis-server/route-table.no-python.json")),
            secret: name.into(),
            drain_limit: Duration::from_secs(2),
            mars: vec!["no-mars-here".into()],
            lanes: None,
            public_origin: None,
        },
        reader,
    )
    .await
    .unwrap();
    let address = running.address;
    let serving = tokio::spawn(async move {
        let _ = running.serve().await;
    });
    (address, owner, dir, serving)
}

/// The owner declares a source before there is anything to read (as Quiet's Magnet panel does),
/// widens its scope, binds it to a folder on this machine, previews and sweeps it, then unbinds
/// it: every step through the routes Quiet calls, with no Python behind the front.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_source_declared_first_is_revised_bound_and_acquired_without_python() {
    let (address, owner, dir, serving) = owner_front("sources-declared").await;
    let folder = dir.join("field-notes");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("walk.md"), "Saw herons.\n").unwrap();
    std::fs::write(folder.join("tally.txt"), "herons 3\n").unwrap();
    std::fs::write(folder.join("photo.raw"), [0u8, 1, 2]).unwrap();

    let (status, declared) = send(
        address,
        "POST",
        "/api/sources/declare",
        Some(&json!({"name": " Field notes ", "include": ["*.md"], "by": owner})),
        true,
    )
    .await;
    assert_eq!(status, 200, "{declared}");
    assert_eq!(declared["name"], "Field notes", "{declared}");
    assert_eq!(declared["connector"], "filesystem");
    assert_eq!(declared["declared_by"], owner.as_str());
    let col = declared["collection"].as_str().unwrap().to_owned();
    let row = get(address, &format!("/api/sources/{col}")).await;
    assert_eq!(row["state"], "not bound on this machine", "{row}");
    assert_eq!(row["declaration"], declared["declaration"]);
    assert_eq!(row["declared_scope"]["include"], json!(["*.md"]));

    // Attribution is the record's: nobody named is refused in Python's words.
    let (_, nobody) = send(
        address,
        "POST",
        "/api/sources/declare",
        Some(&json!({"name": "Field notes"})),
        true,
    )
    .await;
    assert_eq!(nobody["field"], "by", "{nobody}");

    // The scope widened to the text files, recorded without a sweep.
    let (status, revised) = send(
        address,
        "POST",
        "/api/sources/revise-scope",
        Some(&json!({"collection": col, "include": ["*.md", "*.txt"], "exclude": [],
                     "because": "the tallies too", "by": owner})),
        true,
    )
    .await;
    assert_eq!(status, 200, "{revised}");
    assert_eq!(revised["scope"]["include"], json!(["*.md", "*.txt"]), "{revised}");
    assert_eq!(revised["scope"]["revision"], revised["revision"]);
    let (_, again) = send(
        address,
        "POST",
        "/api/sources/revise-scope",
        Some(&json!({"collection": col, "include": ["*.md", "*.txt"], "exclude": [],
                     "by": owner})),
        true,
    )
    .await;
    assert_eq!(
        again["error"], "that is already this collection's scope; nothing was recorded",
        "{again}"
    );
    let row = get(address, &format!("/api/sources/{col}")).await;
    assert_eq!(row["revisions"].as_array().map(Vec::len), Some(1), "{row}");
    assert_eq!(row["scope"]["revised_by"], owner.as_str());

    // Bound to the folder on this machine; an address is refused for a folder.
    let (_, address_refused) = send(
        address,
        "POST",
        "/api/sources/bind",
        Some(&json!({"collection": col, "remote": "https://example.org/r.git"})),
        true,
    )
    .await;
    assert_eq!(
        address_refused["error"],
        "the Folder on this machine connector takes a folder on this machine, not an address"
    );
    let (status, bound) = send(
        address,
        "POST",
        "/api/sources/bind",
        Some(&json!({"collection": col, "root": folder})),
        true,
    )
    .await;
    assert_eq!(status, 200, "{bound}");
    let row = get(address, &format!("/api/sources/{col}")).await;
    assert_eq!(row["state"], "declared \u{b7} nothing acquired yet", "{row}");

    // Previewed and swept under the revised scope.
    let (status, started) = send(
        address,
        "POST",
        "/api/sources/plan",
        Some(&json!({"collection": col})),
        true,
    )
    .await;
    assert_eq!(status, 200, "{started}");
    let planned = run_to_end(address, &col, started).await;
    assert_eq!(planned["state"], "done", "{planned}");
    let confirm = &planned["result"]["confirm"];
    let (status, started) = send(
        address,
        "POST",
        "/api/sources/sweep",
        Some(&json!({"collection": col, "plan": confirm["plan"], "by": owner,
                     "acknowledge_binding_change": confirm["acknowledge_binding_change"]})),
        true,
    )
    .await;
    assert_eq!(status, 200, "{started}");
    let swept = run_to_end(address, &col, started).await;
    assert_eq!(swept["state"], "done", "{swept}");
    let row = get(address, &format!("/api/sources/{col}")).await;
    assert_eq!(row["state"], "acquired \u{b7} not refreshing", "{row}");
    assert_eq!(row["counts"]["present"], 2, "the .md and the .txt, not the .raw: {row}");
    assert_eq!(row["run"]["kind"], "sweep", "{row}");

    // Unbound: the record keeps what was acquired.
    let (status, _) = send(
        address,
        "POST",
        "/api/sources/unbind",
        Some(&json!({"collection": col})),
        true,
    )
    .await;
    assert_eq!(status, 200);
    let row = get(address, &format!("/api/sources/{col}")).await;
    assert_eq!(row["state"], "not bound on this machine", "{row}");
    assert_eq!(row["counts"]["present"], 2, "{row}");
    let (_, undeclared) = send(
        address,
        "POST",
        "/api/sources/unbind",
        Some(&json!({"collection": "col-000000000000"})),
        true,
    )
    .await;
    assert_eq!(
        undeclared["error"],
        "'col-000000000000' is not a collection declared in this corpus"
    );

    // A Git repository declared and its scope revised before anything is bound (Quiet's Magnet
    // panel): the ref and commit window checked over the ones in force, recorded, no Python.
    let (status, repo) = send(
        address,
        "POST",
        "/api/sources/declare",
        Some(&json!({"name": "Repo", "connector": "git", "options": {"ref": "main"},
                     "by": owner})),
        true,
    )
    .await;
    assert_eq!(status, 200, "{repo}");
    let repo = repo["collection"].as_str().unwrap().to_owned();
    let (status, revised) = send(
        address,
        "POST",
        "/api/sources/revise-scope",
        Some(&json!({"collection": repo, "options": {"commits": "3"}, "by": owner})),
        true,
    )
    .await;
    assert_eq!(status, 200, "{revised}");
    assert_eq!(revised["scope"]["options"], json!({"commits": 3, "ref": "main"}), "{revised}");
    let (_, bad) = send(
        address,
        "POST",
        "/api/sources/revise-scope",
        Some(&json!({"collection": repo, "options": {"depth": 1}, "by": owner})),
        true,
    )
    .await;
    assert_eq!(
        bad["error"], "'depth' is not one of the Git repository connector's scope options",
        "{bad}"
    );
    let row = get(address, &format!("/api/sources/{repo}")).await;
    assert_eq!(row["scope"]["options"], json!({"commits": 3, "ref": "main"}), "{row}");
    // By its address: the mirror is the optional Sources service's, absent here, and said so.
    let (status, remote) = send(
        address,
        "POST",
        "/api/sources/bind",
        Some(&json!({"collection": repo, "remote": "https://example.org/r.git"})),
        true,
    )
    .await;
    assert_eq!(status, 200, "{remote}");
    assert_eq!(remote["refused"], true, "{remote}");
    assert!(
        remote["error"].as_str().unwrap().starts_with("the optional git capability is unavailable"),
        "{remote}"
    );

    // A database declared with its table rules, then the rules revised, before it is bound: the
    // columns left out and row rules checked as `relational` checks them, recorded, no Python.
    let (status, ledger) = send(
        address,
        "POST",
        "/api/sources/declare",
        Some(&json!({"name": "Ledger", "connector": "sqlite", "by": owner,
                     "options": {"tables": {"people": {"omit": ["note"], "rows": [
                         {"column": "age", "op": "after", "value": ["real", "17.5"]}]}}}})),
        true,
    )
    .await;
    assert_eq!(status, 200, "{ledger}");
    assert_eq!(
        ledger["options"],
        json!({"tables": {"people": {"omit": ["note"], "rows": [
            {"column": "age", "op": "after", "value": ["real", "0x1.1800000000000p+4"]}]}}}),
        "{ledger}"
    );
    let ledger = ledger["collection"].as_str().unwrap().to_owned();
    let (status, revised) = send(
        address,
        "POST",
        "/api/sources/revise-scope",
        Some(&json!({"collection": ledger, "by": owner,
                     "options": {"tables": {"people": {"omit": ["note", "email"]}}}})),
        true,
    )
    .await;
    assert_eq!(status, 200, "{revised}");
    let rules = json!({"tables": {"people": {"omit": ["email", "note"], "rows": []}}});
    assert_eq!(revised["scope"]["options"], rules, "{revised}");
    let (_, secret) = send(
        address,
        "POST",
        "/api/sources/revise-scope",
        Some(&json!({"collection": ledger, "by": owner,
                     "options": {"tables": {"people": {"omit": ["password"]}}}})),
        true,
    )
    .await;
    assert_eq!(
        secret["error"], "secret-looking columns must be decided through column consent",
        "{secret}"
    );
    let row = get(address, &format!("/api/sources/{ledger}")).await;
    assert_eq!(row["scope"]["options"], rules, "{row}");

    serving.abort();
}

/// A repository's and a database's scope changed the way Manage Sources changes it, with no
/// Python HTTP API behind the front: a preview of the proposed scope (`plan` with `scope`), then
/// the revision and the sweep under it confirmed together (`revise-scope` with `plan`). Their
/// surveys are the optional capability host's (the deterministic test host here).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_repository_and_a_database_are_revised_and_swept_without_python() {
    let Some(python) = std::env::var_os("MENTIS_PARITY_PYTHON") else {
        return;
    };
    let host = format!(
        "{} {}",
        PathBuf::from(python).display(),
        repo_root()
            .join("crates/mentis-server/tests/support/source_capability_side.py")
            .display()
    );
    // SAFETY: no other test in this binary asks the capability host.
    unsafe { std::env::set_var("MENTIS_CAPABILITY_HOST", host) };
    let (address, owner, dir, serving) = owner_front("sources-local-revised").await;
    let repository = dir.join("repository");
    std::fs::create_dir_all(&repository).unwrap();
    let database = dir.join("ledger.db");
    std::fs::write(&database, b"fixture").unwrap();

    for (connector, name, options, root, proposed) in [
        (
            "git",
            "Repo",
            json!({"ref": "main"}),
            repository.clone(),
            json!({"include": ["src/*"], "options": {"commits": 3}}),
        ),
        (
            "sqlite",
            "Ledger",
            json!({}),
            database.clone(),
            json!({"include": ["items*"], "exclude": [],
                   "options": {"tables": {"items": {"omit": ["name"]}}}}),
        ),
    ] {
        let (status, declared) = send(
            address,
            "POST",
            "/api/sources/declare",
            Some(&json!({"name": name, "connector": connector, "options": options,
                         "by": owner})),
            true,
        )
        .await;
        assert_eq!(status, 200, "{declared}");
        let col = declared["collection"].as_str().unwrap().to_owned();
        // Bound on this machine as the binding route records it (the route's own repository and
        // database checks are the host's, which this test host doesn't serve).
        let brain = dir.join("brain");
        let corpus = mentis_record::RecordReader::corpus_id(
            &<mentis_record::Brain as mentis_record::BrainOpener>::open(&brain).unwrap(),
        )
        .to_owned();
        let kind = if connector == "sqlite" {
            mentis_server::source_bindings::Kind::File
        } else {
            mentis_server::source_bindings::Kind::Folder
        };
        mentis_server::source_bindings::bind(
            &brain,
            &corpus,
            &col,
            connector,
            &root,
            kind,
            Some("unattributed-local-request"),
            None,
        )
        .unwrap();

        // An option the connector doesn't declare is refused at once, before any run.
        let (_, refused) = send(
            address,
            "POST",
            "/api/sources/plan",
            Some(&json!({"collection": col, "scope": {"options": {"depth": 1}}})),
            true,
        )
        .await;
        assert_eq!(refused["refused"], true, "{refused}");
        assert!(
            refused["error"].as_str().unwrap().starts_with("'depth' is not one of the "),
            "{refused}"
        );

        // The proposed scope previewed: said as a revision, and what confirming it records.
        let (status, started) = send(
            address,
            "POST",
            "/api/sources/plan",
            Some(&json!({"collection": col, "scope": proposed})),
            true,
        )
        .await;
        assert_eq!(status, 200, "{started}");
        let planned = run_to_end(address, &col, started).await;
        assert_eq!(planned["state"], "done", "{planned}");
        let result = &planned["result"];
        assert_eq!(result["scope"]["revision"], "proposed", "{result}");
        assert_eq!(result["revising"]["to"], result["confirm"]["scope"], "{result}");
        let to = result["confirm"]["scope"].clone();
        assert_eq!(to["include"], proposed["include"], "{result}");

        // A different scope than the one previewed is not confirmed.
        let (status, started) = send(
            address,
            "POST",
            "/api/sources/revise-scope",
            Some(&json!({"collection": col, "plan": result["confirm"]["plan"], "by": owner,
                         "include": ["other*"], "exclude": to["exclude"],
                         "options": to["options"],
                         "acknowledge_binding_change":
                             result["confirm"]["acknowledge_binding_change"]})),
            true,
        )
        .await;
        assert_eq!(status, 200, "{started}");
        let mismatched = run_to_end(address, &col, started).await;
        assert_eq!(mismatched["state"], "refused", "{mismatched}");
        assert_eq!(
            mismatched["failure"], "scope does not match the previewed revision; preview again",
            "{mismatched}"
        );

        // Confirmed as previewed: the revision and the sweep under it, recorded together. Quiet
        // sends an empty reason box; Python records null in detail and its default act reason.
        let because = if connector == "sqlite" { "" } else { "the part that matters" };
        let (status, started) = send(
            address,
            "POST",
            "/api/sources/revise-scope",
            Some(&json!({"collection": col, "plan": result["confirm"]["plan"], "by": owner,
                         "include": to["include"], "exclude": to["exclude"],
                         "options": to["options"], "because": because,
                         "acknowledge_binding_change":
                             result["confirm"]["acknowledge_binding_change"]})),
            true,
        )
        .await;
        assert_eq!(status, 200, "{started}");
        let swept = run_to_end(address, &col, started).await;
        assert_eq!(swept["state"], "done", "{swept}");
        let row = get(address, &format!("/api/sources/{col}")).await;
        assert_eq!(row["scope"]["include"], to["include"], "{row}");
        assert_eq!(row["scope"]["options"], to["options"], "{row}");
        assert_eq!(row["revisions"].as_array().map(Vec::len), Some(1), "{row}");
        assert_eq!(row["revisions"][0]["because"],
                   if because.is_empty() { Value::Null } else { json!(because) }, "{row}");
        if because.is_empty() {
            let reader = front::brain::open::<front::brain::Opener>(&dir.join("brain")).unwrap();
            let mut scope = reader.read_scope(ReadClass::Connector).unwrap();
            let mut recorded = None;
            scope.query(
                "SELECT because, detail FROM operational INDEXED BY idx_operational_act \
                 WHERE act = 'source-scope-revised' ORDER BY seq DESC LIMIT 1", &[],
                &mut |row| {
                    recorded = Some((row.value(0)?.text().map(str::to_owned),
                                     row.value(1)?.text().map(str::to_owned)));
                    Ok(Flow::Stop)
                },
            ).unwrap();
            let (act_because, detail) = recorded.unwrap();
            assert_eq!(act_because.as_deref(), Some("a Bulk Source scope revised"));
            assert_eq!(serde_json::from_str::<Value>(detail.as_deref().unwrap()).unwrap()["because"],
                       Value::Null);
        }
        assert_eq!(row["last_sweep"]["act"], row["sweeps"][0]["act"], "{row}");
        assert_eq!(row["sweeps"].as_array().map(Vec::len), Some(1), "{row}");

        // A repository's scope previewed again as it now is: nothing to revise.
        if connector == "git" {
            let (_, started) = send(
                address,
                "POST",
                "/api/sources/plan",
                Some(&json!({"collection": col, "scope": to})),
                true,
            )
            .await;
            let same = run_to_end(address, &col, started).await;
            assert_eq!(same["failure"], "that is already this collection's scope", "{same}");
        }
    }

    unsafe { std::env::remove_var("MENTIS_CAPABILITY_HOST") };
    serving.abort();
}
