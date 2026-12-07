"""Focused check for B0's evidence document: every source citation it makes resolves."""
import json
import sys

ROOT = r"C:\Work\Mentis-workspace\day-to-day\capture-truncation"

# (file, 1-based line, substring that must be on it)
LINES = [
    (r"crates\mentis-server\src\learning.rs", 48, "learning_evaluation"),
    (r"crates\mentis-server\src\learning.rs", 54, "MOVED"),
    (r"crates\mentis-server\src\learning.rs", 62, "TREE_DEPTH"),
    (r"crates\mentis-server\src\learning.rs", 65, "CORRECTIONS: usize = 2"),
    (r"crates\mentis-server\src\learning.rs", 77, "ASKED"),
    (r"crates\mentis-server\src\learning.rs", 80, "observation"),
    (r"crates\mentis-server\src\learning.rs", 88, "outcome_of"),
    (r"crates\mentis-server\src\learning.rs", 91, "fn about"),
    (r"crates\mentis-server\src\learning.rs", 174, "fn ruled"),
    (r"crates\mentis-server\src\learning.rs", 334, "fn scope"),
    (r"crates\mentis-server\src\learning.rs", 487, "told that session directly"),
    (r"crates\mentis-server\src\learning.rs", 490, "fired.push"),
    (r"crates\mentis-server\src\learning.rs", 508, "adapted-and-recorded"),
    (r"crates\mentis-server\src\learning.rs", 546, "adapted-and-recorded"),
    (r"crates\mentis-server\src\learning.rs", 563, "not-met"),
    (r"crates\mentis-server\src\learning.rs", 573, "met"),
    (r"crates\mentis-server\src\learning.rs", 855, "actual use unverified"),
    (r"crates\mentis-server\src\learning.rs", 879, "investigate its effect"),
    (r"crates\mentis-server\src\learning.rs", 891, "fn adopted"),
    (r"crates\mentis-server\src\learning.rs", 896, '"met"'),
    (r"crates\mentis-server\src\learning.rs", 985, "ineffective"),
    (r"crates\mentis-server\src\learning.rs", 1012, "fn considered"),
    (r"crates\mentis-server\src\learning.rs", 1029, "fn facts_words"),
    (r"crates\mentis-server\src\learning.rs", 1048, "fn adopted_before"),
    (r"crates\mentis-server\src\learning.rs", 1272, "fn failure"),
    (r"crates\mentis-server\src\learning.rs", 1385, "QUESTIONS"),
    (r"crates\mentis-server\src\learning.rs", 1647, "fn key_name"),
    (r"crates\mentis-server\src\learning.rs", 2027, "fn consider"),
    (r"crates\mentis-server\src\learning.rs", 2102, "pub fn after_run"),
    (r"crates\mentis-server\src\learning.rs", 2142, "fn after_outcome"),
    (r"crates\mentis-server\src\front\dispatch.rs", 1322, "learning::after_run"),
    (r"crates\mentis-server\src\turns.rs", 2703, "learning::after_outcome"),
    (r"crates\mentis-ops\src\recall\ladder.rs", 637, "fn outcomes_of"),
    (r"crates\mentis-ops\src\recall\ladder.rs", 1140, "why this holds"),
    (r"mentis\conversation\ladder.py", 323, "def outcomes_of"),
    (r"mentis\operational\learning.py", 1063, "outcome_of"),
    (r"mentis\operational\learning.py", 506, "not-met"),
]

# (file, substring, expected number of lines containing it)
COUNTS = [
    (r"crates\mentis-server\src\learning.rs", "outcome_of", 1),
    (r"crates\mentis-server\src\learning.rs", "outcome-of", 0),
    (r"mentis\operational\learning.py", "outcome_of", 1),
    (r"mentis\operational\learning.py", "outcome-of", 0),
]

JSON_FILES = [
    r"tests\fixtures\epistemic-stage1\detector-shapes.json",
    r"tests\fixtures\epistemic-stage1\rail-recurrence.json",
    r"tests\fixtures\epistemic-stage1\verdict-readback-gap.json",
]

LIVE_ID_BAN = JSON_FILES  # fixtures must carry no non-synthetic record ids

passed = failed = 0
problems = []


def text(rel):
    with open(ROOT + "\\" + rel, encoding="utf-8", errors="replace") as f:
        return f.read().splitlines()


for rel, n, needle in LINES:
    lines = text(rel)
    ok = n <= len(lines) and needle in lines[n - 1]
    if ok:
        passed += 1
    else:
        failed += 1
        got = lines[n - 1].strip()[:70] if n <= len(lines) else "(past end of file)"
        problems.append("LINE  %s:%d expected %r, got %r" % (rel, n, needle, got))

for rel, needle, want in COUNTS:
    got = sum(1 for line in text(rel) if needle in line)
    if got == want:
        passed += 1
    else:
        failed += 1
        problems.append("COUNT %s %r expected %d line(s), got %d" % (rel, needle, want, got))

for rel in JSON_FILES:
    try:
        with open(ROOT + "\\" + rel, encoding="utf-8") as f:
            json.load(f)
        passed += 1
    except Exception as exc:
        failed += 1
        problems.append("JSON  %s does not parse: %s" % (rel, exc))

# every ent-/opr-/adm- id in a fixture must be synthetic
import re

for rel in LIVE_ID_BAN:
    body = "\n".join(text(rel))
    bad = [m for m in re.findall(r"\b(?:ent|opr|adm)-[0-9a-f]{6,}\b", body)
           if not m.split("-")[1].startswith("fixture")]
    if not bad:
        passed += 1
    else:
        failed += 1
        problems.append("SCRUB %s carries non-synthetic ids: %s" % (rel, sorted(set(bad))))

for p in problems:
    print(p)
print("\npassed=%d failed=%d" % (passed, failed))
sys.exit(1 if failed else 0)
