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
~/mentis/current/runtime/bin/python -m mentis.bootstrap ~/mentis-data/brain --owner @me   # a new Brain, once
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
| A process died | the launcher stops the other and exits 1; `Restart=on-failure` starts the unit again after 5 s, at most 3 starts in 10 min |
| Refused (port in use, Brain served elsewhere) | exit 3, never restarted; the reason is in the journal |

**Stopping** sends SIGTERM to the launcher only (`KillMode=mixed`): the front drains (up to 35 s),
then Python closes the Brain (up to 30 s); systemd then SIGKILLs anything still in the unit's
cgroup, so nothing survives a stop. A stop ends live runs: the next start ends them `interrupted`,
as on Windows.

**Restart policy is the owner's decision.** AGENTS.md says nothing restarts Python by itself;
`Restart=on-failure` is the service manager's, bounded, and never repeats a refusal. To leave a
crashed server down instead: `systemctl --user edit mentis@main`, add `[Service]` `Restart=no`.

**System-wide instead of per user:** copy the unit to `/etc/systemd/system/`, add `User=` and
`Group=`, replace `%h` with the user's home, and `WantedBy=multi-user.target`. Not exercised.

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

## Backup and restore

```sh
~/mentis/current/runtime/bin/python -m mentis.brain backup ~/mentis-data/brain --dest ~/backups --portable
systemctl --user stop mentis@main
~/mentis/current/runtime/bin/python -m mentis.brain restore-plan ~/mentis-data/brain <backup>
~/mentis/current/runtime/bin/python -m mentis.brain restore ~/mentis-data/brain <backup> --confirm <digest>
systemctl --user start mentis@main
```
