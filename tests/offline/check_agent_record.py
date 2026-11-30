"""Check what an air-gapped dispatch left in its Brain, and what its processes tried to reach.

Test instrumentation, run on the build host over copies taken out of the container: the Brain
after the server stopped, and the strace logs of every Mentis, MARS and runtime process.

    python check_agent_record.py acts BRAIN_COPY REQUEST
    python check_agent_record.py record BRAIN SEEDED.json [--local-model]
    python check_agent_record.py network TRACE...
"""

from __future__ import annotations

import argparse
import ipaddress
import json
import pathlib
import re
import sqlite3
import sys


def descendants(db: sqlite3.Connection, request: str) -> list[dict[str, object]]:
    """Every act caused, directly or through others, by this request."""
    rows = db.execute(
        "WITH RECURSIVE under(id) AS (SELECT ?1 UNION "
        "SELECT o.id FROM operational o JOIN under u ON o.caused_by = u.id) "
        "SELECT o.id, o.act, o.runtime, o.detail, o.because FROM operational o "
        "JOIN under u ON o.id = u.id WHERE o.id != ?1 ORDER BY o.seq",
        (request,),
    )
    return [
        {"id": i, "act": act, "runtime": runtime, "detail": json.loads(detail or "{}"), "because": why}
        for i, act, runtime, detail, why in rows
    ]


def require(condition: object, message: str) -> None:
    if not condition:
        raise SystemExit(f"offline agent record: {message}")


def record(brain: str, seeded_file: str, local_model: bool) -> dict[str, object]:
    seeded = json.loads(pathlib.Path(seeded_file).read_text(encoding="utf-8"))
    db = sqlite3.connect(f"file:{pathlib.Path(brain).resolve().as_posix()}/corpus.db?mode=ro", uri=True)
    requests = seeded["requests"]
    found = {name: descendants(db, request) for name, request in requests.items()}
    report = {
        name: [{"act": a["act"], "runtime": a["runtime"]} for a in acts] for name, acts in found.items()
    }

    def acts(name: str, act: str) -> list[dict[str, object]]:
        return [a for a in found[name] if a["act"] == act]

    answer = acts("answer", "result-returned")
    require(len(acts("answer", "execution-started")) == 1, f"one start of the answer: {report}")
    require(acts("answer", "execution-started")[0]["runtime"] == "mentis-test", f"runtime: {report}")
    require(answer and "offline local runtime answer" in answer[-1]["detail"].get("collected_text", ""),
            f"the stand-in's answer is returned: {report}")
    require(acts("answer", "outcome-claimed"), f"the outcome is claimed: {report}")
    require(acts("answer", "expectation-met"), f"the expectation is met: {report}")

    require(len(acts("hold", "execution-started")) == 1,
            f"stopped work started once and not again: {report}")
    require(not acts("hold", "expectation-met"), f"stopped work is not met: {report}")
    stops = [
        {"act": act, "because": because}
        for act, because in db.execute(
            "SELECT act, because FROM operational WHERE because LIKE '%offline owner stop%' ORDER BY seq"
        )
    ]
    require(stops, "the owner's stop and its words are recorded")
    report["owner_stop_acts"] = stops

    require(not acts("remote", "execution-started"), f"no remote runtime started: {report}")
    # Observed, not required: whether the refusal is also on the request's record.
    unavailable = acts("remote", "delivery-failed")
    report["remote_refusal_recorded"] = bool(unavailable)
    if local_model:
        returned = acts("local", "result-returned")
        started = acts("local", "execution-started")
        require(started and started[0]["runtime"] == "local", f"the local runtime ran: {report}")
        require(returned, f"the local model returned a result: {report}")
        text = returned[-1]["detail"].get("collected_text", "")
        require(text.strip(), "the local model's answer is not empty")
        report["local_model_answer"] = text[:2000]
        report["local_model_terminal"] = returned[-1]["detail"].get("terminal")
        report["local_effective_model"] = started[0]["detail"].get("effective_model")
    db.close()
    return report


# Traces are strace's with `-yy`, which names the socket behind each file descriptor, over
# connect and every call that can put bytes on one.
CONNECTING = re.compile(r"\b(connect|sendto|sendmsg|sendmmsg)\(")
QUERY = re.compile(r"\b(?:write|writev|sendto|sendmsg|sendmmsg)\(\d+<UDP(?:v6)?:\[[^,]*->[^,]*:53\]>")
V4 = re.compile(r'sin_port=htons\((\d+)\), sin_addr=inet_addr\("([^"]+)"\)')
V6 = re.compile(r'sin6_port=htons\((\d+)\).*?inet_pton\(AF_INET6, "([^"]+)"')


def network(traces: list[str]) -> dict[str, object]:
    """No traced process may address anything beyond loopback, or send a name query at all.

    A UDP `connect` to loopback port 53 sends nothing: Go orders `localhost`'s addresses that
    way. Those are counted apart, and any byte sent on such a socket is a query.
    """
    seen: dict[str, int] = {}
    refused: list[str] = []
    probes = 0
    lines = 0
    for trace in traces:
        for line in pathlib.Path(trace).read_text(encoding="utf-8", errors="replace").splitlines():
            if QUERY.search(line):
                refused.append(line.strip())
                continue
            call = CONNECTING.search(line)
            if not call:
                continue
            lines += 1
            addresses = V4.findall(line) + V6.findall(line)
            require(addresses or "sa_family=AF_INET" not in line,
                    f"an Internet address this cannot read: {line}")
            for port, host in addresses:
                address = ipaddress.ip_address(host)
                mapped = getattr(address, "ipv4_mapped", None)
                key = f"{host}:{port}"
                seen[key] = seen.get(key, 0) + 1
                if not (mapped or address).is_loopback:
                    refused.append(line.strip())
                elif port == "53":
                    if call.group(1) == "connect" and "<TCP" not in line:
                        probes += 1
                    else:
                        refused.append(line.strip())
    require(lines, "the traces hold no connection at all, so nothing was traced")
    return {
        "traced_connects_and_sends": lines,
        "internet_destinations": seen,
        "loopback_port_53_connects_sending_nothing": probes,
        "outbound_or_dns": refused,
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="check", required=True)
    live = commands.add_parser("acts")
    live.add_argument("brain")
    live.add_argument("request")
    one = commands.add_parser("record")
    one.add_argument("brain")
    one.add_argument("seeded")
    one.add_argument("--local-model", action="store_true")
    two = commands.add_parser("network")
    two.add_argument("traces", nargs="+")
    arguments = parser.parse_args()
    if arguments.check == "acts":
        # A copy taken while the server runs: opened for writing so its log can be recovered.
        db = sqlite3.connect(pathlib.Path(arguments.brain) / "corpus.db")
        for act in descendants(db, arguments.request):
            print(act["act"], act["because"] or "", sep=" | ")
        db.close()
        return 0
    if arguments.check == "record":
        print(json.dumps(record(arguments.brain, arguments.seeded, arguments.local_model), indent=2))
        return 0
    result = network(arguments.traces)
    print(json.dumps(result, indent=2))
    require(not result["outbound_or_dns"], "a process attempted DNS or an address beyond loopback")
    return 0


if __name__ == "__main__":
    sys.exit(main())
