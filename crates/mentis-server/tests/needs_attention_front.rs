//! A server never starts on a Brain whose schema needs attention, as Python's never does
//! (`mentis.web`): refused in the same words, before anything is bound or written. The checks
//! themselves are `mentis-record/tests/needs_attention.rs`.

use std::path::PathBuf;
use std::time::Duration;

#[tokio::test]
async fn the_front_refuses_in_pythons_words() {
    let root: PathBuf = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("needs-attention-front-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let python = std::env::var_os("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON");
    let made = std::process::Command::new(python)
        .current_dir(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join(".."))
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .arg("-c")
        .arg(
            "import sys\n\
             from mentis import api\n\
             from mentis.spine import migrations as M\n\
             api.create_corpus(sys.argv[1]).close()\n\
             import os, sqlite3\n\
             c = sqlite3.connect(os.path.join(sys.argv[1], M.DB), isolation_level=None)\n\
             c.execute('DROP TRIGGER entry_no_delete'); c.close()\n\
             print(M.status_of(sys.argv[1]).explain(sys.argv[1]))",
        )
        .arg(&root)
        .output()
        .unwrap();
    assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
    let words = String::from_utf8(made.stdout).unwrap().trim_end().to_owned();
    assert!(words.contains("append-only triggers missing: entry_no_delete"), "{words}");

    let config = mentis_server::front::Config {
        brain: root.clone(),
        workspace: root.clone(),
        host: "127.0.0.1".into(),
        port: 0,
        upstream: "127.0.0.1:9".parse().unwrap(),
        dist: root.join("dist"),
        route_table: None,
        secret: "needs-attention-test".into(),
        drain_limit: Duration::from_secs(1),
        mars: vec!["no-mars-here".into()],
        lanes: None,
        public_origin: None,
    };
    match mentis_server::front::start(config).await {
        Err(mentis_server::front::Refused(why)) => assert_eq!(why, words),
        Ok(_) => panic!("the front started on a Brain that needs attention"),
    }
}
