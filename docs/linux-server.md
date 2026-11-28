# Mentis as a Linux server

Runs the same pair the Windows install runs (`mentis-launch` starting Python and the Rust front,
`docs/rust/contracts/launcher.md`), supervised by **systemd** rather than anything of Mentis's own.

| Piece | Where |
|---|---|
| Unit | `packaging/linux/mentis@.service` (systemd **user** unit, one instance per Brain) |
| Instance settings | `~/.config/mentis/<instance>.env` (mode 600; example `packaging/linux/instance.env.example`) |
| Releases, switch, update, rollback | `tools/linux/mentis_linux.py` (reuses `tools/env/mentis_env.py`'s release helpers) |
| Launcher mode | `mentis-launch ... --foreground` (contract, "`--foreground`") |

## What a machine needs

**To run a release (end user):** Linux x86_64 with systemd, and `python3` of the minor version the
release was built with (its `RELEASE.json` says, `components.runtime.python`; Debian 13 ships
3.13). Nothing else: the release carries the launcher, the front and MARS as binaries, the
interface already built, and a `runtime/` venv holding every Python dependency as binary wheels.
No compiler, pip, Node, Rust or network. **Not done:** a release with its own interpreter (as the
Windows installer carries the embeddable Python). Until then a release is tied to the distro's
python3; moving to another minor version means a new build.

**To build a release (developer):** git; Rust via `rustup` (the repo pins its toolchain,
`rust-toolchain.toml`); Node 24 + npm for Fluid; python3 with `venv` (`python3-venv` on Debian),
and network for `npm ci`, crates and wheels. Python dev headers are not needed while every
requirement has a manylinux wheel (true for `pyproject.toml`'s dependencies today; `pip --only-binary=:all:`
refuses rather than compiling if that ever changes). MARS is built from its own repository
(`cargo build --release --locked -p mars`) and given with `--mars-bin`.

## Install

```sh
python3 tools/linux/mentis_linux.py --root ~/mentis build --mars-bin ~/src/mars/rust/target/release/mars
python3 tools/linux/mentis_linux.py --root ~/mentis switch <id>
PYTHONPATH=~/mentis/current/code ~/mentis/current/runtime/bin/python -m mentis.bootstrap ~/mentis-data/brain --owner @me   # a new Brain, once
python3 tools/linux/mentis_linux.py --root ~/mentis service-install --instance main \
    --brain ~/mentis-data/brain --port 8760 --enable
loginctl enable-linger "$USER"          # so it starts at boot, without a login
systemctl --user start mentis@main      # returns once both processes answer (Type=notify)
```

`build` makes `~/mentis/releases/<id>/{bin,code,runtime,route-table.json,RELEASE.json}`, read-only.
`--front-bin DIR` reuses an already built `mentis-launch`/`mentis-server` (said so in
`RELEASE.json`), `--dist-from DIR --dist-reason TEXT` an already built interface.

## Operate

| | |
|---|---|
| Start / stop / restart | `systemctl --user start|stop|restart mentis@main` |
| Health | `systemctl --user is-active mentis@main`; `curl -s http://127.0.0.1:8760/api/server` |
| Logs | `journalctl --user -u mentis@main` (also `front.log`, `python.log` in `MENTIS_RUN_DIR`) |
| A process died | the launcher stops the other and exits 1; the unit stays **failed** (`Restart=no`) with the reason in the journal until the owner starts it |
| Refused (port in use, Brain served elsewhere) | exit 3, never restarted; the reason is in the journal |

**Stopping** sends SIGTERM to the launcher only (`KillMode=mixed`): the front drains (up to 35 s),
then Python closes the Brain (up to 30 s); systemd then SIGKILLs anything still in the unit's
cgroup, so nothing survives a stop. A stop ends live runs: the next start ends them `interrupted`,
as on Windows.

**Restart policy is the owner's decision.** AGENTS.md says nothing restarts Python by itself, so
the unit ships with `Restart=no`. An owner who wants the service manager to bring a crashed server
back can opt in: `systemctl --user edit mentis@main`, add `[Service]` `Restart=on-failure`,
`RestartSec=5`, `RestartPreventExitStatus=3` (a refusal, exit 3, is then still never repeated).

**System-wide instead of per user:** copy the unit to `/etc/systemd/system/`, add `User=` and
`Group=`, replace `%h` with the user's home, and `WantedBy=multi-user.target`. Not exercised.

## Other devices (one owner, several browsers)

Mentis never listens on a network by default. To use one server from a laptop and a desktop, put
an HTTPS front in front of the loopback server (Tailscale Serve, or Caddy with `tls internal`) and
**name the origin browsers use** in the instance's env file:

```
MENTIS_PUBLIC_ORIGIN=https://mentis.example.ts.net    # makes the server "exposed"
#MENTIS_COOKIE_SECURE=1                              # implied by an https origin
```

Behind a proxy every request arrives from 127.0.0.1, so **without `MENTIS_PUBLIC_ORIGIN` the server
does not know it is exposed**: it keeps loopback rules (reads ungated; trusted-local, if set, makes
every caller the owner). Always set it, and set the owner's passphrase first
(`python -m mentis.owner_auth --brain <brain> set`). An exposed server refuses trusted-local at
start, gates every API read and write on an owner session, refuses foreign `Origin`s and unknown
`Host`s, and tells a caller without a session only which release it runs (`/api/server`).

Each browser that logs in is its own session (14 days):

```sh
cd ~/mentis/current/code && ../runtime/bin/python -m mentis.owner_auth --brain <brain> sessions
cd ~/mentis/current/code && ../runtime/bin/python -m mentis.owner_auth --brain <brain> revoke-session <id>
```

(also `GET /api/owner/sessions` and `POST /api/owner/sessions/revoke` from a logged-in browser).
Revoking one device leaves the others working, and takes effect without a restart.

## Update and roll back

```sh
python3 tools/linux/mentis_linux.py --root ~/mentis build --mars-bin ...      # the new release, beside the old
~/mentis/current/runtime/bin/python ~/mentis/current/code/tools/linux/mentis_linux.py \
    --root ~/mentis update --instance main <new id> [--full-backup]
... rollback --instance main
```

`update`: refuses while a run this server holds is open (`/api/working`); stops the unit; backs the
Brain up with the current release (`python -m mentis.brain backup [--portable]`, into
`~/mentis/backups`); applies the new release's migrations (`python -m mentis.migrate --apply`);
points `current` at the new release and `previous` at the old; starts; checks `/api/server` names
the new release. If that fails it goes back to the old release, unless a migration it applied
can't be read by the old one: then it stops and says the `restore-plan` command. `rollback` is the
same to `previous`, without migrating, refused when `previous` can't open the Brain as it is.

## Per-instance state

Each instance keeps its machine-local state beside its own Brain, never per user, so two instances
under one account (or a restored copy, which keeps its original's Brain id) never share it:

| State | Default | Override (instance env file) |
|---|---|---|
| Owner credential | `<brain>.owner-auth.json` | `MENTIS_OWNER_AUTH_FILE` |
| Source bindings (which folder on this machine a collection is) | `<brain>.source-bindings.json` | `MENTIS_SOURCE_BINDINGS` |
| Git mirror cache | `<brain>.source-cache/` | `MENTIS_SOURCE_CACHE` (set both or neither) |

A restored Brain starts with no bindings ("not bound on this machine"); bind again, deliberately.
Bindings made before this default (in the old per-user `~/Mentis/Mark-IV/source-bindings.json`)
are not used and not deleted: the server names them at start, and
`python -m mentis.sources.bindings status|adopt-legacy --brain <brain>` (with `PYTHONPATH` set to
the release code) shows or copies them.

## Backup and restore

```sh
PYTHONPATH=~/mentis/current/code ~/mentis/current/runtime/bin/python -m mentis.brain backup ~/mentis-data/brain --dest ~/backups --portable
systemctl --user stop mentis@main
PYTHONPATH=~/mentis/current/code ~/mentis/current/runtime/bin/python -m mentis.brain restore-plan ~/mentis-data/brain <backup>
PYTHONPATH=~/mentis/current/code ~/mentis/current/runtime/bin/python -m mentis.brain restore ~/mentis-data/brain <backup> --confirm <digest>
systemctl --user start mentis@main
```
