# Known test failures (pre-existing)

These fail on `test/integration` before any of the 2026-11-28 work and are kept visible here,
not hidden. They are known defects, not part of the Rust-first migration.

| Test | How it fails |
|---|---|
| `tests/test_live_fields.py::test_every_run_reads_as_agents_runs_says_member_by_member_and_in_its_order` | fails |
| `tests/test_brainlock_claim.py::test_a_real_rust_process_sees_all_32_bytes_the_moment_the_lock_goes` | fails |
| `tests/test_brainlock_claim.py::test_the_buffered_control_fails_that_read` | fails |
| `tests/test_activity_step.py::test_a_child_with_an_activity_is_given_its_step` | fails |
| `tests/test_conversation_not_writable.py::test_a_deleted_conversation_refuses_everything` | 403 where 409 is expected |
| `tests/bench/test_sql_trace.py` (4 tests) | error: Cargo.lock problem in the bench build |

Load-sensitive under parallel runs (passes alone): `tests/test_result_destinations_scaling.py`.
Client unit tests failing on the same baseline: `fluid_css_unit`, `fluid_magnet_activation_unit`,
`fluid_magnet_route_unit`, `fluid_workspaces_unit`.
