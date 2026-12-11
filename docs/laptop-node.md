# A second Windows PC as an execution node of the preview

For a laptop with Windows and nothing else: no Python, no development tools, no agent logins.
It runs the kit's deterministic stand-in runtime (`mentis-test`), which answers every request
with fixed words, so what is shown is the distributed path, not a model. Runtimes the laptop
already has installed and logged in are offered too.

## Make the kit (this PC, at the preview's commit)

```powershell
cargo build --release --locked -p mentis-install          # at that commit: target\release\mentis.exe
rustc --edition 2021 -O -C target-feature=+crt-static tests\offline\mentis_test_runtime.rs -o mentis-test.exe
powershell -File tools\acceptance\build_node_kit.ps1 -Release C:\Work\Mentis-env\releases\<release> `
    -Mentis <mentis.exe> -StandIn <mentis-test.exe> -Out C:\Work\mentis-node-kit `
    -Preview C:\Work\homelab\tools\preview.ps1
```
`<release>` is a Windows release of the commit the preview serves (`preview.ps1 status`). Its
binaries, `mentis.exe` and the stand-in carry their own C runtime, so the laptop needs no Visual
C++ redistributable; the kit builder refuses one that would load it. Copy
`C:\Work\mentis-node-kit.zip` to the laptop and unpack it into a folder of its own.

## On the laptop (PowerShell, in the kit folder)

| Step | Command | Expect |
|---|---|---|
| 1. The kit | `powershell -ExecutionPolicy Bypass -File .\node.ps1 check` | `kit files: intact` |
| 2. The clean-machine acceptance | `powershell -ExecutionPolicy Bypass -File .\node.ps1 accept` | `windows no-Python acceptance passed`; evidence in `state\` |
| 3. A key for the tunnel | `ssh-keygen -t ed25519 -f $env:USERPROFILE\.ssh\mentis_preview_ed25519` | copy only the `.pub` to this PC |

Over SSH (rather than in a window on the laptop), start step 2 detached, through WMI
(`Invoke-CimMethod Win32_Process Create`) with its output to a file: MARS refuses to start inside
the SSH session's process job (`cannot establish the Windows owner Job`), and the ask checks fail.
`node.ps1 start` already detaches itself.
A node started from SSH runs in session 0, where Codex's elevated sandbox cannot connect its command
runner. For runs that use Codex, start the node in the laptop's interactive session (over SSH: a
one-off scheduled task with `/IT`, while the user is logged on).

On this PC: `C:\Work\homelab\tools\preview.ps1 authorize -PublicKeyFile <the .pub>` (the key can
only forward to the preview's port). The laptop must be on the home LAN.

| Step | Where | Command |
|---|---|---|
| 4. The tunnel | laptop | `powershell -ExecutionPolicy Bypass -File .\preview.ps1 open` (leave it up) |
| 5. A one-time code | this PC | `ssh mentis-sr '~/mentis-preview/current/bin/mentis-server node pair --brain ~/mentis-preview-data/brain --origin http://127.0.0.1:9780 --label laptop'` |
| 6. Pair | laptop | `powershell -ExecutionPolicy Bypass -File .\node.ps1 join -Code <code>` |
| 7. Link | laptop | `powershell -ExecutionPolicy Bypass -File .\node.ps1 start` (`status` shows it linked) |

A node that offers claude or codex needs their pinned ACP adapters: `node.ps1 start` runs
`mars adapters install` (with npm on PATH), which puts them in MARS's own adapters folder
(`MARS_ADAPTERS_DIR`, else `%LOCALAPPDATA%\mars\adapters`; on Linux `~/.local/state/mars/adapters`).
A node started otherwise runs that once, with the same `mars`. Without it MARS falls back to
`npx`, which installs during the first probe and fails for good on a half-written npx cache entry
("'codex-acp' is not recognized"; distaccept, 12-04).

Make the node's folders (workspace, MARS data) in the session the node runs in. A folder made
over SSH by an administrator account is owned by Administrators, and Codex's sandbox, running
in the interactive session, cannot grant itself access to it: every shell command then fails
"setup refresh had errors" in `~\.codex\.sandbox`.

A run placed on the node gets its Mentis tools from the `mentis-mcp` beside the node's own
`mentis-server`, dialling the server as the node does; keep the two together in one folder.

## Show that it runs there

Ask an agent on the preview, naming the node and the runtime `mentis-test` (the coordinator,
with its own measurement session, as in `R11-DISTRIBUTED-ACCEPTANCE.md`: `POST
/fluid/api/posts`, `action: ask-participant`, the dispatch spec's `"node": "<node-id>"`,
`"runtime": "mentis-test"`). Name it by the `node-…` id step 5 printed, or by the laptop's host
name: the `--label` given there is not a name a request can use. Expect, in the record:
`execution-started` with `requested_node` the laptop and runtime `mentis-test`,
`result-returned`, `outcome-claimed` met,
`expectation-met`. Words containing `OFFLINE_OWNER_STOP_HOLD` keep the run open until the owner
stops it: it must show as running, and Stop must end it. Pulling the network or `node.ps1 stop`
during such a run must record it interrupted, not finished.

**Where work goes without a node named.** A run is placed only on a node that holds the
directories it names: its `repository` <!-- D2: coordinator fills (additional directories, if kept) -->
(a path inside a workspace the node declared with `--workspace`). A request that names neither a node nor a repository and
continues earlier work (a reply to the Work's carrier, a request `caused_by` another) is placed
where that Work is: the nearest request it continues that declared a repository gives it that
repository; else, the latest run of it by the same participant gives its workspace and node, and
the continuation runs there, in that workspace (distaccept E-15). If that node is not linked, the
continuation is refused before it starts, saying so; name a node or a repository to run it
elsewhere. Delegated work to another participant inherits a declared repository, never another
participant's workspace, so it can still go to any node that holds the repository: a Work whose
checkout exists on Legion or the devbox (under that node's `--workspace`) can run there.

## A Linux node (a Linux machine, or WSL on the laptop)

The same three binaries built for Linux (`mentis-server`, `mentis-mcp`, `mars`), together in one
folder: `mentis-server node join <code> --token-file <file>`, then `mars adapters install` if it
offers claude or codex (Node.js on PATH; each runtime signed in by its owner on that machine), then
`mentis-server node --server http://127.0.0.1:<port> --token-file <file> --mars "<mars> --data-dir <dir> stdio"
--workspace <dir> [--capability <name>]...`. The server must be reachable on the node's loopback (or
the tailnet). WSL 2 in its default NAT networking does not see the Windows host's loopback, so a
tunnel that ends on Windows is not reachable from WSL: use WSL's mirrored networking or the tailnet
(distaccept used a test-only relay, `distaccept-evidence/wsl_relay.py` in the programme's evidence).

## Afterwards

Laptop: `node.ps1 stop`, `preview.ps1 close`, delete the kit folder.
This PC: `ssh mentis-sr '~/mentis-preview/current/bin/mentis-server node revoke --brain
~/mentis-preview-data/brain <node-id>'`, `preview.ps1 revoke -PublicKeyFile <the .pub>`, and
revoke the measurement session. The owner's passphrase and sessions are never changed.
