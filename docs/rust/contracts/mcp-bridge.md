# Contract: the agents' MCP bridge in Rust (M3)

Plan: `C:\Work\evidence\rust-first-2026-11-28\MIGRATION-PLAN.md`, M3. Code: `crates/mentis-mcp`, the
binary `mentis-mcp` (a bin of `mentis-server`, so a front build ships it).

## What it replaces

The per-run `python -I -c "... from mentis.worker import serve; serve(...)"` that
`MentisService.mcp_servers_for` handed every dispatched run: two Python processes per run on
Windows. `mcp_servers_for` now hands the run `bin/mentis-mcp[.exe]` when the release ships it
(`core.service.rust_bridge`; `MENTIS_MCP_BRIDGE=<exe>` names one, `MENTIS_MCP_BRIDGE=python`
keeps Python). The arguments are `worker.boot_command`'s keywords as flags: `--record --via
--capability [--permits a,b] [--project] [--execution]`.

**Hand-started sessions too:** `tools/mcp_bridge.py` starts the release's `bin/mentis-mcp`
with `--session <runtime> --host H [--participant @P] [--outbox DIR]` when the release ships it
(`MENTIS_MCP_BRIDGE=python` keeps `serve`). It asks `/api/worker/session` for its grant, renews it
(continuing the same execution) when the server forgot it, keeps every write in the same file
outbox `mentis.outbox.Outbox` writes (`<dir>/<participant>/<execution>.jsonl`, `.live` held
locked), resends gone sessions' writes at start as those sessions, and ends its grant at the end
of stdin. Either bridge recovers the other's kept writes. Removal point of the Python bridge: end
of M3.

## What it owns, and what it does not

It decides nothing about authority. Every call goes to `POST /api/worker` under the run's grant;
the door admits or refuses it (`permitted`, the grant, Magnet confinement, consent). What it owns
is what `serve` owned in dispatched mode, rule for rule:

| Python | Rust |
|---|---|
| `ALL_TOOLS` filtered by `permits` (else `READS`) | `tools.json`, exported by `tools/rust/export_mcp_tools.py`; `tests/test_mcp_bridge_rust.py` fails when it is stale |
| `write_key` (agent / kept / derived / fresh), `outbox.MemoryOutbox`, `derived_key`, `canonical` | `Bridge::write_key`, `Bridge::kept`, `derived_key`, `pyjson::canonical` |
| `call_kept`, `flush`, `resend`, the refused-resend notice, `replayed_said` | the same, in `Bridge` |
| `_over`'s outcomes: answer, 403 `NotPermitted` with `refusal` fields, `OwnerError` (status, lost), `NoOwner`, "did not take", "did not answer", "result unknown" | `wire::Door::over`, `wire::Failure` |
| `refusal.render`, `_answer_lost` | `Failure::render`, `Failure::lost` |
| `_read_for_return`, `_materialise` | `files::read_for_return`, `files::materialise` |
| `json.dumps` defaults, `indent=1`, `repr` | `pyjson` (UTF-16 strings, so lone surrogates and `ensure_ascii` match) |

## Parity

`crates/mentis-server/tests/mcp_bridge.rs` drives both bridges with the same stdin against one
recording door (`tests/support/mcp_bridge_side.py`) and requires equal stdout bytes and equal
requests (fresh uuid4 keys numbered, scratch paths named `<work>`). Scenarios: the reads-only,
organising, worker, Magnet and empty surfaces; malformed lines; unknown methods; every refusal and
failure shape; derived, kept, agent and fresh keys; replays; a kept write resent before the next
call; a refused resend told on the next result; a cut answer; `return_artifact` inside, outside,
not a file, no path; `read_artifact` text, image, a bad digest, no bytes.

End to end, `tests/test_dispatched_idempotency.py` and `tests/test_delegate_opkey_crash.py` run
the real server with `MENTIS_MCP_BRIDGE` naming the Rust bridge.

**One known difference, deliberate:** a JSON-RPC line that is JSON but not an object (`[1, 2]`)
ends Python's bridge with an `AttributeError`, so the run loses its Mentis tools; Rust ignores the
line as it ignores one that is not JSON. On Windows the Python bridge writes `\r\n` (text-mode
stdout) and so does Rust; that is checked by reading, not yet by a Windows run of the test.
