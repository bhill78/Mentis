//! What ships on Windows runs on a clean Windows: no Visual C++ runtime DLL to bring.
#![cfg(all(windows, target_env = "msvc"))]

#[path = "support/pe.rs"]
mod pe;

#[test]
fn shipped_server_binaries_carry_their_c_runtime() {
    for binary in [
        env!("CARGO_BIN_EXE_mentis-server"),
        env!("CARGO_BIN_EXE_mentis-launch"),
        env!("CARGO_BIN_EXE_mentis-mcp"),
    ] {
        pe::carries_its_c_runtime(binary);
    }
}
