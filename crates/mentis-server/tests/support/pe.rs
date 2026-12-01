//! The DLLs a Windows executable names in its import and delay-import tables, for the tests
//! that hold a shipped binary to carrying its own C runtime (`.cargo/config.toml`).

use std::path::Path;

/// Panics where `path` is not a PE image this reads.
pub fn imports(path: &Path) -> Vec<String> {
    let data = std::fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let number = |at: usize, size: usize| {
        data[at..at + size]
            .iter()
            .rev()
            .fold(0usize, |sum, byte| sum << 8 | usize::from(*byte))
    };
    assert_eq!(&data[..2], b"MZ", "{} is a PE image", path.display());
    let pe = number(0x3c, 4);
    assert_eq!(
        &data[pe..pe + 4],
        b"PE\0\0",
        "{} is a PE image",
        path.display()
    );
    let optional = pe + 24;
    let directories = optional
        + if number(optional, 2) == 0x20b {
            112
        } else {
            96
        };
    let first_section = optional + number(pe + 20, 2);
    let offset = |rva: usize| {
        (0..number(pe + 6, 2))
            .map(|i| first_section + 40 * i)
            .find_map(|section| {
                let [size, address, raw_size, raw] =
                    [8, 12, 16, 20].map(|at| number(section + at, 4));
                (address..address + size.max(raw_size))
                    .contains(&rva)
                    .then(|| raw + rva - address)
            })
            .unwrap_or_else(|| panic!("{}: no section holds {rva:#x}", path.display()))
    };
    let mut names = Vec::new();
    // (data directory, size of one descriptor, where in it the DLL's name is)
    for (directory, entry_size, name_at) in [(1, 20, 12), (13, 32, 4)] {
        if directory >= number(directories - 4, 4) || number(directories + 8 * directory, 4) == 0 {
            continue;
        }
        let mut entry = offset(number(directories + 8 * directory, 4));
        while number(entry + name_at, 4) != 0 {
            let name = &data[offset(number(entry + name_at, 4))..];
            let end = name
                .iter()
                .position(|byte| *byte == 0)
                .expect("a name ends");
            names.push(String::from_utf8_lossy(&name[..end]).into_owned());
            entry += entry_size;
        }
    }
    names
}

/// The binary loads nothing of the Visual C++ runtime, which a clean Windows may lack.
pub fn carries_its_c_runtime(path: &str) {
    let names = imports(Path::new(path));
    assert!(
        names
            .iter()
            .any(|name| name.eq_ignore_ascii_case("kernel32.dll")),
        "{path}: the import table was read: {names:?}"
    );
    let needs: Vec<&String> = names
        .iter()
        .filter(|name| {
            let name = name.to_ascii_lowercase();
            [
                "vcruntime",
                "msvcp",
                "concrt",
                "vccorlib",
                "api-ms-win-crt-",
                "ucrtbase",
            ]
            .iter()
            .any(|runtime| name.starts_with(runtime))
        })
        .collect();
    assert!(
        needs.is_empty(),
        "{path} loads {needs:?}: build with `-C target-feature=+crt-static` (.cargo/config.toml; \
         RUSTFLAGS in the environment replaces it)"
    );
}
