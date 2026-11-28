import os, sqlite3, sys, tempfile
sys.path.insert(0, os.getcwd())
from tests.m2_front import Front
from mentis.spine import writedoor

d = tempfile.mkdtemp()
fronts = {}


def addr(root):
    if root not in fronts:
        fronts[root] = Front(root, secret=os.environ["MENTIS_BOOT_SECRET"]).start()
    return fronts[root].at


if writedoor.enabled():
    writedoor.ADDRESS_FOR = addr
from mentis.web import fixture
w = fixture.build(os.path.join(d, "c"))
c = sqlite3.connect(os.path.join(d, "c", "corpus.db"))
print({t: c.execute(f"select count(*) from {t}").fetchone()[0] for t in ("entry", "operational", "delivery")})
print("design turns:", len(w["cv"].turns(w["design"])), "contributions:", len(w["cv"].contributions(w["design"])))
for f in fronts.values():
    f.kill()
