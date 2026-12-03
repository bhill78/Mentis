# M5 N5: the owner's console and the server's identity without Python

## Commands

| Python | Native | Notes |
|---|---|---|
| `owner_auth status` | `mentis owner status` | same JSON line, exit codes |
| `owner_auth revoke` | `mentis owner revoke` | |
| `owner_auth trust-local [--accept]` | `mentis owner trust-local` | |
| `owner_auth scheduled status\|revoke\|allow [--why]` | `mentis owner scheduled ...` | the native due runner reads the flag live |
| `owner_auth mfa status\|off\|recovery` | `mentis owner mfa ...` | enrol is the security page's |
| `owner_auth set\|token` | `mentis owner set\|token` | prompt without echo when no `--passphrase-env` |
| `brain status\|verify\|inspect [--json]` | `mentis brain ...` | byte-equal answers, exit 0/1/2 |
| `bootstrap <brain> --owner` | `mentis brain bootstrap` | a new Brain only, see below |
| `GET /api/server` | native where no Python is attached | |

Each owner command names its credential with `--config FILE`, `--brain DIR` or `--file FILE`
(`MENTIS_OWNER_AUTH_FILE` as Python honours it).

Where Python's words name a Python command that has a native equal (set the passphrase, migrate,
resume a restore), the native words name the native command. Words naming a repair with no native
equal (`reconcile`, `rebuild-derived`, `remediate-erasure`, `erasure reapply`, adopting an
unadopted Brain) are Python's unchanged.

Not matched: the text after `OSError:` / `ValueError:` for a damaged `mentis-corpus.json`, and
`status`/`verify` of a file that is not a database (Python ends in a traceback; here one line, exit 1).

Not native (compatibility): `owner_auth sessions|revoke-session|bind|unbind|bindings|mfa enrol`
(signed in, the security page has them), `brain reconcile|rebuild-derived|remediate-erasure`.

## `brain bootstrap`

`crates/mentis-install/src/new_brain_baseline.json` is generated from the library by
`tools/rust/gen_new_brain_baseline.py` (`tests/test_new_brain_baseline.py` fails on drift: change
the baseline, the tour or what writing them records, then regenerate). The command appends those
rows through the one writer in one transaction and holds the screenshots.

It covers: a new Brain (`--check`, `--no-tour`, `--runtime`), the tour later onto a baseline
applied without it, and a second run (nothing written). It refuses, writing nothing: a Brain with
standing material of its own (`--match` is Python's), an earlier baseline version, and appending a
later tour's additions. A second run reports the applied baseline from its record and says it did
not re-check it. Those are upgrade decisions on an existing Brain; before Python is retired
altogether they need a native planner.

## `GET /api/server`

Python's shape for an installed build: commit and version from `BUILD.json`, else
`MENTIS-PACKAGE.json`, beside the program; `process.python` is null; `code_changed_since_start`
compares those stamps. An exposed server tells a signed-out caller only release, commit and drain.
Both route tables claim the route; where the table in force still leaves reads to Python, the front
leaves this one to it, because it is then Python's own identity (and `mentis-launch` waits on it).
