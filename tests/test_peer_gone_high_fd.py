"""`_peer_gone` must not call a live client gone just because the server holds many descriptors.

On Linux select() refuses descriptors >= 1024 (FD_SETSIZE). A long-running server over a large
Brain with many clients can hold that many; before the fix every costly request was then dropped
unanswered (seen as `RemoteDisconnected` across the test suite once its descriptor count grew)."""
import os
import socket
import sys

import pytest

from mentis.web import _peer_gone

pytestmark = pytest.mark.skipif(sys.platform == "win32", reason="FD_SETSIZE numbering is a POSIX limit")


def _connected_pair():
    srv = socket.socket()
    srv.bind(("127.0.0.1", 0))
    srv.listen(1)
    cli = socket.create_connection(srv.getsockname())
    conn, _ = srv.accept()
    srv.close()
    return conn, cli


def test_a_live_client_on_a_high_descriptor_is_not_gone():
    import resource
    soft, _ = resource.getrlimit(resource.RLIMIT_NOFILE)
    if soft < 1200:
        pytest.skip(f"open-file limit {soft} too low to reach fd 1024")
    filler = []
    try:
        while not filler or filler[-1] <= 1100:
            filler.extend(os.pipe())
        conn, cli = _connected_pair()
        try:
            assert conn.fileno() >= 1024
            assert _peer_gone(conn) is False      # True before the fix (select ValueError)
            cli.close()
            assert _peer_gone(conn) is True       # a real hang-up is still seen
        finally:
            conn.close()
    finally:
        for f in filler:
            os.close(f)


def test_low_descriptors_behave_as_before():
    conn, cli = _connected_pair()
    try:
        assert _peer_gone(conn) is False
        cli.sendall(b"x")
        assert _peer_gone(conn) is False          # readable with data is not gone
    finally:
        conn.close(); cli.close()
    conn, cli = _connected_pair()
    try:
        cli.close()
        assert _peer_gone(conn) is True           # a hang-up with nothing unread is gone
    finally:
        conn.close()
