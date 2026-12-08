//! The front's binary. What it is started with is `contracts/launcher.md`, step 4.

use std::process::ExitCode;

use mentis_server::front::{self, Config};
use mentis_server::launch::{EXIT_REFUSED, SECRET_ENV};

fn refused(why: &str) -> ExitCode {
    eprintln!("mentis-server: {why}");
    ExitCode::from(EXIT_REFUSED as u8)
}

/// For rows E and J15. It writes nothing, and the front need not be running.
fn verify_chains(brain: &std::path::Path) -> ExitCode {
    match front::brain::verify_chains_report::<front::brain::Opener, _>(
        brain,
        &front::brain::verifier(),
    ) {
        Ok(report) => {
            println!("{report}");
            ExitCode::SUCCESS
        }
        Err(why) => refused(&why),
    }
}

/// The whole verify, erasures included, in the shape of Python's `Store.verify_chain`.
fn verify_record(brain: &std::path::Path) -> ExitCode {
    match front::brain::verify_record_report::<front::brain::Opener, _>(
        brain,
        &front::brain::verifier(),
    ) {
        Ok(report) => {
            println!("{report}");
            ExitCode::SUCCESS
        }
        Err(why) => refused(&why),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|first| first == "node") {
        // An execution node's side: pairing, joining, and the node link (`mars/node.rs`).
        return mentis_server::mars::node::main(&args[1..]);
    }
    if args.first().is_some_and(|first| first == "external-export") {
        // A machine's external-activity exports, from its own files (`mars/external/export.rs`).
        return mentis_server::mars::external::export::main(&args[1..]);
    }
    if args.first().is_some_and(|first| first == "node-supervise") {
        // Runs the node from its binaries root's `current`, again after each update it installs.
        return mentis_server::mars::node_update::supervise(&args[1..]);
    }
    if let [flag] = &args[..]
        && flag == "--build-commit"
    {
        // What a node checks a downloaded server binary by (`mars/node_update.rs`).
        return match mentis_server::mars::build_commit() {
            Some(commit) => {
                println!("{commit}");
                ExitCode::SUCCESS
            }
            None => refused("this build does not know its commit"),
        };
    }
    if let [flag, brain] = &args[..]
        && flag == "--verify-chains"
    {
        return verify_chains(std::path::Path::new(brain));
    }
    if let [flag, brain] = &args[..]
        && flag == "--verify-record"
    {
        return verify_record(std::path::Path::new(brain));
    }
    let config = match Config::from_args(&args, std::env::var(SECRET_ENV).ok()) {
        Ok(config) => config,
        Err(why) => return refused(&why),
    };
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => return refused(&format!("cannot start: {error}")),
    };
    let running = match runtime.block_on(front::start(config)) {
        Ok(running) => running,
        Err(front::Refused(why)) => return refused(&why),
    };
    runtime.block_on(running.serve());
    // Calls past the drain limit, and the blocking thread looking at the table, end with this.
    std::process::exit(0);
}

#[cfg(test)]
mod tests {
    #[test]
    fn this_build_answers_static_files() {
        assert!(mentis_server::HANDLERS.contains(&"static"));
    }
}
