//! What ships on Windows runs on a clean Windows: no Visual C++ runtime DLL to bring.
#![cfg(all(windows, target_env = "msvc"))]

#[path = "../../mentis-server/tests/support/pe.rs"]
mod pe;

#[test]
fn the_installer_carries_its_c_runtime() {
    pe::carries_its_c_runtime(env!("CARGO_BIN_EXE_mentis"));
}
