# M5 contribution material

`contribute` remains behind `MENTIS_RUST_WRITES=contribute`. Its `finding` and `problem` branches
now run on the existing M2 keyed writer job, beside the already-owned `observation` and
`proposed-work` branches.

The job writes, in one transaction, the Contributions Turn and membership, the non-standing ladder
entry, an `extracted-from` basis link to the Turn, additional `derived-from` or `extracted-from`
links for held evidence references, `material-recorded`, the `produced` relation when the Brain
defines it, and `contribution-recorded`. Session annotations apply to both acts. A retry replays the
original keyed answer, and any forward rolls the whole job back.

Artifact byte-range citations remain a compatibility seam because validating their digest, held
bytes, and range belongs to the artifact reader. Plain held Admissions and entry references are
indexed as basis; arbitrary evidence strings remain prose only, matching Python's `_held_basis`.

`crates/mentis-server/tests/turns.rs` compares the Rust and Python doors for finding and problem
answers, every row of every SQLite table (including FTS5 binary shadow rows), replay/concurrency,
and forwards that leave no row behind.
