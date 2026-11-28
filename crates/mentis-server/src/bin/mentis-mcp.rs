//! `mentis-mcp`: a dispatched run's MCP bridge over stdio (`crates/mentis-mcp`). It replaces the
//! per-run `python -I -c "... mentis.worker.serve(...)"`; the server starts it for each run
//! (`MentisService.mcp_servers_for`) when the release ships it.

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(mentis_mcp::main_with(&argv));
}
