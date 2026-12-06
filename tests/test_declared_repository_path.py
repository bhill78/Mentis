"""A directory a request or a delegation declares for work that may run on
another node is recorded as that node names it (probe defect B3c): a
POSIX-absolute path stays POSIX on a Windows server; anything else is the
server's own ``os.path.normpath``. The Rust door is held to the same answers
(`crates/mentis-server/tests/pypath.rs`)."""
import ntpath
import posixpath

import pytest

from mentis.conversation.posting import declared_normpath


@pytest.mark.parametrize("path, on_windows, elsewhere", [
    ("/home/dev/mentis-node-test/workspace/probe-e",
     "/home/dev/mentis-node-test/workspace/probe-e",
     "/home/dev/mentis-node-test/workspace/probe-e"),
    ("/home/dev//a/./b/../c/", "/home/dev/a/c", "/home/dev/a/c"),
    ("/..", "/", "/"),
    ("C:/Work/Mentis\\..\\MARS\\.", "C:\\Work\\MARS",
     "C:/Work/Mentis\\..\\MARS\\."),
    ("//host/share/x/../y", "\\\\host\\share\\y", "//host/share/y"),
    ("/rooted\\..\\x", "\\x", "/rooted\\..\\x"),
])
def test_a_declared_directory_is_recorded_as_its_node_names_it(
        path, on_windows, elsewhere):
    assert declared_normpath(path, ntpath) == on_windows
    assert declared_normpath(path, posixpath) == elsewhere
