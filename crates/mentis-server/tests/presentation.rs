//! Presentation page-load reads, byte for byte with Python's beside-the-record store.

#[path = "../../mentis-rules/tests/support/mod.rs"]
mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use mentis_ops::window::Window;
use mentis_record::{Brain, BrainOpener, RecordReader};
use mentis_server::front::snapshot::Snapshots;
use mentis_server::handlers::{self, Ask, Context, Door, Reply};
use mentis_server::mars::runs::Runs;
use sha2::{Digest, Sha256};

const ORACLE: &str = r#"
import json, sys
from mentis import presentation
sys.stdout.write(json.dumps(presentation.read(sys.argv[1])))
"#;

const PICTURE_ORACLE: &str = r#"
import sys
from mentis import presentation
got = presentation.picture(sys.argv[1], sys.argv[2])
if got is None:
    sys.stdout.buffer.write(b"\n")
else:
    data, kind = got
    sys.stdout.buffer.write(kind.encode("ascii") + b"\n" + data)
"#;

fn python_says(root: &Path) -> Vec<u8> {
    let done = support::python()
        .args(["-c", ORACLE])
        .arg(root)
        .output()
        .expect("Python starts");
    assert!(
        done.status.success(),
        "Python failed: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    done.stdout
}

fn python_picture(root: &Path, digest: &str) -> Vec<u8> {
    let done = support::python()
        .args(["-c", PICTURE_ORACLE])
        .arg(root)
        .arg(digest)
        .output()
        .expect("Python starts");
    assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
    done.stdout
}

fn context(brain: &Path) -> Context {
    let record: Arc<dyn RecordReader> = Arc::new(Brain::open(brain).unwrap());
    Context {
        dist: brain.with_file_name("no-dist"),
        brain: brain.to_owned(),
        record,
        brain_key: Ok(None),
        snapshots: Arc::new(Snapshots::held_without_record_for_server_test(Arc::new(
            Runs::new(),
        ))),
        window: Arc::new(Window::new(brain, &brain.with_file_name("no-dist"))),
        runs: Arc::new(mentis_ops::working_views::Registry::new(1)),
        needs_you: Arc::new(mentis_ops::working_views::Registry::new(1)),
        current_work: mentis_ops::current_work::CurrentWork::new(),
    }
}

fn ask(context: &Context, route: &str, path: &str) -> Reply {
    (handlers::find(route).unwrap().answer)(
        context,
        &Ask {
            gone: Arc::new(AtomicBool::new(false)),
            method: "GET".into(),
            path: path.into(),
            query: String::new(),
            headers: vec![],
        },
    )
}

fn presentation(context: &Context) -> Vec<u8> {
    let Reply::Answer {
        status: 200,
        content_type: "application/json",
        body,
    } = ask(context, "presentation", "/api/presentation")
    else {
        panic!("presentation was not answered")
    };
    body
}

#[test]
fn presentation_defaults_validation_and_order_are_python_s_exact_bytes() {
    let brain: PathBuf = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("presentation-{}", std::process::id()))
        .join("brain");
    support::seed(&brain);
    let context = context(&brain);

    assert_eq!(presentation(&context), python_says(&brain));

    let directory = brain.join("presentation");
    fs::create_dir_all(&directory).unwrap();
    fs::write(directory.join("looks.json"), b"not json").unwrap();
    assert_eq!(presentation(&context), python_says(&brain));

    fs::write(directory.join("looks.json"), br#"{"version":2,"looks":[]}"#).unwrap();
    assert_eq!(presentation(&context), python_says(&brain));

    fs::write(
        directory.join("looks.json"),
        br##"{
          "version": true,
          "looks": [
            {
              "id": "look-012345abcdef",
              "name": "  Evening   paper  ",
              "created": 7,
              "theme": {
                "scheme": "dark",
                "backdrop": "plain",
                "wide": {"--canvas": " RGB(1, 2, 3) ", "--canvas-image": "NONE"},
                "tall": {"--canvas": "#AaBbCc"},
                "swatch": ["#AABBCC", "#010203", "#fefefe"],
                "floor": 0.25,
                "veil": 1,
                "measured": {"rail": 9, "ignored": 4, "wide": 4.5}
              },
              "pictures": {}
            },
            {
              "id": "look-111111111111",
              "name": "Container quirk",
              "theme": {
                "scheme": "light",
                "backdrop": "plain",
                "wide": {},
                "tall": {},
                "swatch": ["#111111", "#222222", "#333333"],
                "measured": ["an unrelated value"]
              },
              "pictures": null
            },
            {"id":"look-fedcba654321","name":"unsafe","theme":{"scheme":"light","wide":{"--canvas":"url(evil)"},"tall":{},"swatch":["#000000","#000000","#000000"]}},
            12
          ],
          "choices": {
            "brain": "look-012345abcdef",
            "conversations": {
              "ent-a": "quiet",
              "bad/id": "look-012345abcdef",
              "ent-b": "NOT-A-LOOK"
            }
          }
        }"##,
    )
    .unwrap();
    assert_eq!(presentation(&context), python_says(&brain));

    assert_eq!(
        ask(&context, "presentation", "/api/presentation/scenes"),
        Reply::NotOwned
    );
}

#[test]
fn a_selected_picture_is_served_only_when_its_name_type_and_bytes_verify() {
    let brain: PathBuf = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("presentation-picture-{}", std::process::id()))
        .join("brain");
    support::seed(&brain);
    let context = context(&brain);
    let picture = b"\x89PNG\r\n\x1a\nquiet-picture";
    let digest = Sha256::digest(picture)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let directory = brain.join("presentation").join("pictures");
    fs::create_dir_all(&directory).unwrap();
    fs::write(directory.join(&digest), picture).unwrap();
    assert_eq!(
        python_picture(&brain, &digest),
        [b"image/png\n".as_slice(), picture].concat()
    );

    assert_eq!(
        handlers::find("presentation-picture").unwrap().door,
        Door::PresentationPicture
    );
    assert_eq!(
        ask(
            &context,
            "presentation-picture",
            &format!("/api/presentation/pictures/{digest}")
        ),
        Reply::Answer {
            status: 200,
            content_type: "image/png",
            body: picture.to_vec(),
        }
    );

    fs::write(directory.join(&digest), b"changed").unwrap();
    assert_eq!(python_picture(&brain, &digest), b"\n");
    for path in [
        format!("/api/presentation/pictures/{digest}"),
        "/api/presentation/pictures/not-a-digest".into(),
    ] {
        let Reply::Answer {
            status: 404, body, ..
        } = ask(&context, "presentation-picture", &path)
        else {
            panic!("an invalid picture was not refused")
        };
        assert_eq!(body, br#"{"error": "no such picture"}"#);
    }
}
