# External activity metadata exports

EC3 implements an opt-in collector for **dedicated metadata exports**, separate from
native Mentis Work. It does not discover files, execute jobs, read logs or session
contents, create Work, or establish producer authority. The original application is
untouched. This capability is independent of the first Operations TEST candidate.

## Producers identified and gaps

Source inspection on 2026-12-07 found:

| Existing producer | Existing output | EC3 support |
| --- | --- | --- |
| `tools/env/mentis_env.py`, `build`, `Config.index`, `switch` | Immutable `RELEASE.json`, `INDEX.json`, `serving.json` | Requires a dedicated `releases-v1.json` export by that tool's owner. Original manifests include paths, descriptions, subjects and other unrelated fields; the collector never opens them. |
| `crates/mentis-server/src/bin/mentis-launch.rs`, `Mark`, `is_still` | PID/start-time marks used privately by the launcher | Identity pattern reused through EC1's helper. Marks do not establish a process's running release for this collector. No direct reader added. |
| Native `mars/node_jobs.rs` and `front/jobs.rs` | Mentis-scheduled jobs and result records | Native jobs remain native. They are not an external producer. |
| Prototype job/log/script inventory and CLI metadata | Filesystem projection described in inspection artifact `adm-b6ba5f09deff` | Neither the original path nor the preserved prototype path named in that artifact exists in this runtime. Actual node launcher paths, metadata schemas and owners could not be verified. No job or CLI producer export is claimed implemented. |
| Independent Claude, Codex, Antigravity or Kimi CLI | No verified standalone metadata-only interface identified | Unsupported until its existing launcher's owner supplies a dedicated export. Never inspect transcripts, rollouts, histories, prompts, tool calls, titles or MARS scratch. |

The source contracts below are supported input formats, **not evidence of deployed
producers**. An operator must positively identify the existing producer and install its
minimal export before configuring a binding. Missing support stays unsupported in the
installation; do not point a binding at session directories hoping to infer activity.
No live node, remote filesystem, credential store or Brain was inspected for this work.

Raw script/log stat inventory, per-step labels, job commit/times, CLI version/workspace/
times and native links are not represented by EC1's current wire types. They remain
explicit integration gaps, not fabricated rows or values hidden in arbitrary strings.
An `opr-` filename is not proof of native ownership or liveness.

## Binding and integration

The existing EC1 format-1 config has `enabled`, and at most 16 `sources`. Each source has
`source_id`, a deliberately configured display `label`, an adapter and an absolute local
`root`. Supported metadata adapters and their **only** filenames are:

| Adapter | Fixed filename | Schema | Declared producer |
| --- | --- | --- | --- |
| `job_index_v1` | `jobs-v1.json` | `job-index-v1` | `external_launcher_v1` |
| `cli_index_v1` | `cli-v1.json` | `cli-index-v1` | `external_launcher_v1` |
| `release_index_v1` | `releases-v1.json` | `release-index-v1` | `release_tool_v1` |

No filename, arbitrary JSON selector, command, URL, glob, environment discovery or
fallback path is accepted. The producer atomically replaces a dedicated regular file.
`producer` is a versioned declared interface, not authenticated provenance. The operator
must verify its origin and root permissions. Safe opaque ids identify producer rows;
they must never encode credentials, free text, session titles or paths. The schema can
restrict syntax but cannot determine whether a producer placed a secret in an id.

Integrator seam: export `pub mod manifests` from `mars/external/mod.rs`. After admitting
an enabled binding, hold the EC1 `CyclePermit` through blocking collection and call
`manifests::collect(binding, &mut permit.budget, observed_at, native_job_ids)` in rotated
source order. `native_job_ids` is a set of **positively identified** native job ids
supplied by the native owner. Matching external job rows are suppressed; absence of a
native set is not evidence of native absence. No prefix heuristic is used. Native
cross-links need their own typed, verified seam. `project` is a bounded bytes projection
for producer/fixture verification; it is not a browser or worker endpoint.

EC1's `Binding::collection_state` remains `Unsupported` until its owner enables reviewed
adapters. No collector scheduling, node/frontend wiring, startup config reader, browser
endpoint or shared contract was changed by EC3. Required seams were recorded in Mentis
as `ent-ea3037a41419`; this runtime exposes no participant-message tool. The release
tool's owner must add a minimal export in its own file if rollout needs release rows.
No producer file, credentials or shared owner file was changed here.

## Exact JSON schema

This single Draft 2020-12 schema defines the union of the three files. Each adapter
accepts only its corresponding branch. All objects reject additional properties, even
when the unknown field is called `summary`, `token` or `log`. Optional fields may be
absent or null. No arbitrary message/summary text is accepted.

```json
{
  "$schema": "https://json-schema.org/draft/2020-12/schema",
  "oneOf": [{"$ref":"#/$defs/jobs"},{"$ref":"#/$defs/clis"},{"$ref":"#/$defs/releases"}],
  "$defs": {
    "id": {"type":"string","minLength":1,"maxLength":96,"pattern":"^[A-Za-z0-9_-]+$"},
    "u32": {"type":"integer","minimum":0,"maximum":4294967295},
    "u64": {"type":"integer","minimum":0,"maximum":18446744073709551615},
    "counts": {
      "type":"object","additionalProperties":false,
      "required":["passed","failed","skipped","errors"],
      "properties":{"passed":{"$ref":"#/$defs/u32"},"failed":{"$ref":"#/$defs/u32"},"skipped":{"$ref":"#/$defs/u32"},"errors":{"$ref":"#/$defs/u32"}}
    },
    "identity": {
      "oneOf":[
        {"type":"object","additionalProperties":false,"required":["platform","created_filetime"],
         "properties":{"platform":{"const":"windows"},"created_filetime":{"$ref":"#/$defs/u64"}}},
        {"type":"object","additionalProperties":false,"required":["platform","boot_id","pid_namespace","start_ticks"],
         "properties":{"platform":{"const":"linux"},"boot_id":{"type":"string"},"pid_namespace":{"$ref":"#/$defs/u64"},"start_ticks":{"$ref":"#/$defs/u64"}}}
      ]
    },
    "process": {
      "type":"object","additionalProperties":false,"required":["pid"],
      "properties":{"pid":{"$ref":"#/$defs/u32"},"identity":{"anyOf":[{"type":"null"},{"$ref":"#/$defs/identity"}]}}
    },
    "job": {
      "type":"object","additionalProperties":false,"required":["id","status"],
      "properties":{
        "id":{"$ref":"#/$defs/id"},
        "status":{"enum":["unknown","queued","running","succeeded","failed","cancelled"]},
        "process":{"anyOf":[{"type":"null"},{"$ref":"#/$defs/process"}]},
        "exit_code":{"type":["integer","null"],"minimum":-2147483648,"maximum":2147483647},
        "duration_ms":{"anyOf":[{"type":"null"},{"$ref":"#/$defs/u64"}]},
        "checks":{"anyOf":[{"type":"null"},{"$ref":"#/$defs/counts"}]},
        "diagnostic":{"enum":[null,"exit_failure","checks_failed"]}
      }
    },
    "cli": {
      "type":"object","additionalProperties":false,"required":["id","runtime","status"],
      "properties":{
        "id":{"$ref":"#/$defs/id"},"runtime":{"enum":["claude","codex","antigravity","kimi","other"]},
        "status":{"enum":["unknown","running","succeeded","failed","cancelled"]},
        "process":{"anyOf":[{"type":"null"},{"$ref":"#/$defs/process"}]}
      }
    },
    "release": {
      "type":"object","additionalProperties":false,"required":["id","commit","status"],
      "properties":{
        "id":{"$ref":"#/$defs/id"},"commit":{"type":"string","pattern":"^([a-fA-F0-9]{40}|[a-fA-F0-9]{64})$"},
        "status":{"enum":["built","installed"]}
      }
    },
    "jobs": {
      "type":"object","additionalProperties":false,"required":["format","schema","producer","records"],
      "properties":{"format":{"const":1},"schema":{"const":"job-index-v1"},"producer":{"const":"external_launcher_v1"},
        "records":{"type":"array","maxItems":256,"items":{"$ref":"#/$defs/job"}}}
    },
    "clis": {
      "type":"object","additionalProperties":false,"required":["format","schema","producer","records"],
      "properties":{"format":{"const":1},"schema":{"const":"cli-index-v1"},"producer":{"const":"external_launcher_v1"},
        "records":{"type":"array","maxItems":256,"items":{"$ref":"#/$defs/cli"}}}
    },
    "releases": {
      "type":"object","additionalProperties":false,"required":["format","schema","producer","records"],
      "properties":{"format":{"const":1},"schema":{"const":"release-index-v1"},"producer":{"const":"release_tool_v1"},
        "records":{"type":"array","maxItems":256,"items":{"$ref":"#/$defs/release"}}}
    }
  }
}
```

Additional semantic constraints: ids must be unique within each file. A succeeded job
cannot have a nonzero exit code or nonzero failed/error count. Producers may supply only
`exit_failure` and `checks_failed` diagnostics; process diagnostics are collector-owned.
Numeric summaries are producer assertions, not independent test verification. Unknown
fields/versions, duplicate JSON fields, malformed numbers and recursive input over
serde_json's default depth bound fail closed with no parser text or source bytes logged.
JSON schema permits any boot id string because the helper compares the complete value
against observed identity; a forged identity never establishes running.

Example `jobs-v1.json`:

```json
{"format":1,"schema":"job-index-v1","producer":"external_launcher_v1","records":[{"id":"build-42","status":"succeeded","exit_code":0,"duration_ms":3000,"checks":{"passed":7,"failed":0,"skipped":2,"errors":0}}]}
```

## Evidence and bounds

Producer status never proves liveness. A running job needs matching observed process
identity to carry `process_observed`; otherwise its status is unknown with a fixed
diagnostic. CLI rows carry separate process state; their running status is also unknown
unless identity matches. Terminal CLI status remains producer-reported by this contract
(the wire type currently has no CLI basis field). PID reuse is mismatch; missing start
identity is unavailable; platform mismatch is unsupported. Access denied remains denied
in process state and never means running. PID/start references are local only, stripped
from reports. No arguments, environment, open files, process enumeration or signals.

Release built/installed states remain `producer_reported`. `serving` is rejected. Presence
of an export is not direct observation of `RELEASE.json`, an installed binary, a verified
build or current service. A prior `serving.json` verification is history only. Even a
matching live PID would not prove its release matches an artifact; current serving needs
a separate launcher-identity seam and security review. No HTTP probing is introduced.

EC1 no-follow handles confine each root/leaf read; symlinks, reparse points, hard links,
devices and non-regular exports are rejected. There is no enumeration. Each file is at
most 64 KiB. The collector reserves 64 KiB per attempt before reading, including failed
attempts: at most 1 MiB in 16 attempts per cycle. EC1 shared row budget caps at 256;
each row is charged before querying a PID or appending output. A failing source discards
its prefix atomically. Limit failures yield `truncated`, empty rows and unknown `more`;
deadline failures yield `timeout`. Schema errors yield `malformed` and no rows. Current
EC1 file opens map missing files and filesystem permission failures both to `denied`;
no existence oracle or alternate path is attempted. Git is unsupported by this module.

EC1 enforces a cooperative 10-second deadline, 60-second cadence and 256-KiB report cap.
Local filesystem/kernel calls can block beyond the cooperative deadline; this work does
not claim OS preemption. The integrator must retain the permit until work really ends
and keep collection off heartbeat/ACP/job paths. No source roots/PIDs/errors with local
details are serialized. Labels originate in operator config, not producer strings.

## Verification and rollout boundary

Focused Windows command: `cargo test -p mentis-server --test external_metadata`.
Tests cover numeric summaries, native deduplication, matching/reused/missing/platform
process identity, strict schema rejection and secret canaries, release state, bounded
input/rows/depth/cycle budget/deadline, ignored transcripts and original release files,
hardlinks/non-files, malformed reports and root path validation. The Linux-only boot/
namespace test runs when executed on Linux; no Linux execution is claimed by Windows.

Before enabling: integration owner must admit operator config outside collected trees
with OS ownership/ACL checks; validate actual producers and their metadata-only exports;
declare specific existing `FILE_DOORS` for metadata/config/kernel reads; wire bounded
authenticated reporting; gate browser snapshots with the security read's owner check;
and obtain the planned independent security verification of races, Windows junctions,
permissions, canaries, process access denial, node replay/revocation and browser gates.
Same-OS-principal agents remain a producer/config integrity trust limit. Unit tests do
not establish running-node provenance, integrated privacy or original-versus-TEST parity.
No merge, deployment or new production service is part of EC3.
