"""The offline harness's network check refuses what it is there to refuse."""

from __future__ import annotations

import importlib.util
import pathlib

import pytest


ROOT = pathlib.Path(__file__).resolve().parents[1]
SPEC = importlib.util.spec_from_file_location(
    "check_agent_record", ROOT / "tests" / "offline" / "check_agent_record.py"
)
assert SPEC and SPEC.loader
MODULE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MODULE)

LOOPBACK = (
    '7 connect(3<TCP:[11]>, {sa_family=AF_INET, sin_port=htons(8760), '
    'sin_addr=inet_addr("127.0.0.1")}, 16) = 0'
)
PROBE = (
    '9 connect(8<UDPv6:[12]>, {sa_family=AF_INET6, sin6_port=htons(53), sin6_flowinfo=htonl(0), '
    'inet_pton(AF_INET6, "::1", &sin6_addr), sin6_scope_id=0}, 28) = 0'
)


def checked(tmp_path: pathlib.Path, *lines: str) -> dict[str, object]:
    trace = tmp_path / "trace"
    trace.write_text("\n".join(lines) + "\n", encoding="utf-8")
    return MODULE.network([str(trace)])


def test_loopback_and_a_silent_address_probe_pass(tmp_path):
    found = checked(
        tmp_path, LOOPBACK, PROBE, '7 write(2</srv/log>, "sa_family=AF_INET", 17) = 17'
    )
    assert found["outbound_or_dns"] == []
    assert found["loopback_port_53_connects_sending_nothing"] == 1


@pytest.mark.parametrize(
    "line",
    [
        # Beyond loopback.
        '7 connect(3<TCP:[13]>, {sa_family=AF_INET, sin_port=htons(443), '
        'sin_addr=inet_addr("192.0.2.9")}, 16) = -1 ENETUNREACH',
        # A resolver reaching its configured name server.
        '7 connect(3<UDP:[14]>, {sa_family=AF_INET, sin_port=htons(53), '
        'sin_addr=inet_addr("192.0.2.53")}, 16) = -1 ENETUNREACH',
        # A query written on a connected socket, to a loopback resolver, either family.
        '9 write(8<UDP:[127.0.0.1:40000->127.0.0.1:53]>, "\1\2", 30) = 30',
        '9 write(8<UDPv6:[[::1]:40000->[::1]:53]>, "\1\2", 30 <unfinished ...>',
        '9 sendmmsg(8<UDP:[127.0.0.1:40000->127.0.0.53:53]>, [{msg_hdr=1}], 2, MSG_NOSIGNAL) = 2',
        # A query sent without connecting.
        '9 sendto(8<UDP:[15]>, "q", 30, 0, {sa_family=AF_INET, sin_port=htons(53), '
        'sin_addr=inet_addr("127.0.0.53")}, 16) = 30',
        # A name server spoken to over TCP.
        '9 connect(8<TCP:[16]>, {sa_family=AF_INET, sin_port=htons(53), '
        'sin_addr=inet_addr("127.0.0.1")}, 16) = 0',
    ],
)
def test_anything_beyond_loopback_or_any_name_query_is_refused(tmp_path, line):
    assert checked(tmp_path, LOOPBACK, line)["outbound_or_dns"] == [line]


def test_an_empty_trace_proves_nothing(tmp_path):
    with pytest.raises(SystemExit, match="nothing was traced"):
        checked(tmp_path, "7 exit_group(0) = ?")
