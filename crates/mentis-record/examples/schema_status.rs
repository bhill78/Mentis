//! `schema_status <brain dir>`: what the writer's schema check says of a Brain, and how long it
//! took. Read-only (a reader's connection and the shared OPEN lock).

fn main() {
    let root = std::env::args().nth(1).expect("schema_status <brain dir>");
    let began = std::time::Instant::now();
    match mentis_record::schema_status(std::path::Path::new(&root)) {
        Ok(status) => println!(
            "state={} version={:?} user_version={} problems={:?} warnings={:?} ms={}",
            status.state.name(),
            status.version,
            status.user_version,
            status.problems,
            status.warnings,
            began.elapsed().as_millis()
        ),
        Err(why) => {
            println!("refused: {why}");
            std::process::exit(1);
        }
    }
}
