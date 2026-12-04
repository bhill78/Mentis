//! Native HTTP export closure, member bytes and ZIP integrity against Python's seeded oracle.

#[path = "../../mentis-rules/tests/support/mod.rs"]
mod support;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use mentis_ops::window::Window;
use mentis_record::{Brain, BrainOpener, RecordReader};
use mentis_server::front::snapshot::Snapshots;
use mentis_server::handlers::{self, Ask, Context, Reply};
use mentis_server::mars::runs::Runs;

const BUILD: &str = r#"
import json, pathlib, sys
from tests.test_exchange_export import build
from mentis.exchange.export import export
root, out = pathlib.Path(sys.argv[1]), pathlib.Path(sys.argv[2])
out.mkdir(parents=True)
w = build(root)
export(str(root), out=str(out / 'conversation.zip'), conversation=w['cid'])
export(str(root), out=str(out / 'turn.zip'), turn=w['t2'])
print(json.dumps({'conversation': w['cid'], 'turn': w['t2']}))
w['corpus'].close()
"#;

const COMPARE: &str = r#"
import json, struct, sys, zipfile
from mentis.exchange import format as fmt
left, right = sys.argv[1:3]
fmt.read(right)  # member hashes, required members and blob names all verify
with zipfile.ZipFile(left) as a, zipfile.ZipFile(right) as b:
    assert a.namelist() == b.namelist(), (a.namelist(), b.namelist())
    for name in a.namelist():
        if name != 'MANIFEST.json':
            assert a.read(name) == b.read(name), name
            ai, bi = a.getinfo(name), b.getinfo(name)
            assert (ai.create_system, ai.external_attr, ai.compress_type, ai.flag_bits,
                    ai.extract_version) == (bi.create_system, bi.external_attr,
                    bi.compress_type, bi.flag_bits, bi.extract_version), name
            def compressed(z, info):
                z.fp.seek(info.header_offset + 26)
                names, extra = struct.unpack('<HH', z.fp.read(4))
                z.fp.seek(names + extra, 1)
                return z.fp.read(info.compress_size)
            assert compressed(a, ai) == compressed(b, bi), name
    am, bm = json.loads(a.read('MANIFEST.json')), json.loads(b.read('MANIFEST.json'))
    # This clock observation is made independently by the two processes.
    am.pop('exported_at'); bm.pop('exported_at')
    assert am == bm, (am, bm)
    carried = b''.join(b.read(name) for name in b.namelist())
    assert b'ERASED-CONTENT-SECRET' not in carried
    assert b'NEVER-REMATERIALISE' not in carried
"#;

const ERASED_BUILD: &str = r#"
import json, pathlib, sys
from mentis.web import fixture, _State
from mentis.conversation import erasure
from mentis.exchange.export import export
root, out = pathlib.Path(sys.argv[1]), pathlib.Path(sys.argv[2])
out.mkdir(parents=True)
built = fixture.build(str(root)); state = _State(str(root)); cv = state.cv
me = built['who']['@brian']; dead = cv.open_conversation('NEVER-REMATERIALISE', attributed_to=me)
post = cv.say(dead, me, [{'type':'text','text':'ERASED-CONTENT-SECRET'}])
other = cv.open_conversation('Survivor', attributed_to=me)
away = cv.say(other, me, [{'type':'text','text':'surviving'}])
cv.link_into(away, dead, by=me)
cv.change_conversation_state(dead, 'trash', by=me)
impact = erasure.impact(cv, dead)
erasure.delete(cv, dead, by=me, token=impact['token'])
export(str(root), out=str(out / 'survivor.zip'), conversation=other)
print(json.dumps({'dead':dead,'post':post,'other':other}))
state.corpus.close()
"#;

fn context(brain: &Path) -> Context {
    let record: Arc<dyn RecordReader> = Arc::new(Brain::open(brain).unwrap());
    Context {
        dist: brain.with_file_name("no-dist"),
        brain: brain.to_owned(),
        record,
        brain_key: Ok(None),
        snapshots: Arc::new(Snapshots::held_without_record_for_server_test(Arc::new(Runs::new()))),
        window: Arc::new(Window::new(brain, &brain.with_file_name("no-dist"))),
        runs: Arc::new(mentis_ops::working_views::Registry::new(1)),
        needs_you: Arc::new(mentis_ops::working_views::Registry::new(1)),
        current_work: mentis_ops::current_work::CurrentWork::new(),
    }
}

fn native(context: &Context, route: &str, path: String) -> PathBuf {
    let reply = (handlers::find(route).unwrap().answer)(context, &Ask {
        gone: Arc::new(AtomicBool::new(false)), method: "GET".into(), path,
        query: String::new(), headers: Vec::new(),
    });
    let Reply::Download { path, length, .. } = reply else { panic!("{reply:?}") };
    assert_eq!(std::fs::metadata(&path).unwrap().len(), length);
    path
}

fn compare(python: &Path, native: &Path) {
    let done = support::python().args(["-c", COMPARE]).arg(python).arg(native).output().unwrap();
    assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
}

#[test]
fn both_exports_are_python_s_closure_bytes_and_self_verifying_archives() {
    let base = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("exchange-export-{}", std::process::id()));
    let brain = base.join("brain"); let oracle = base.join("oracle");
    let built = support::python().args(["-c", BUILD]).arg(&brain).arg(&oracle).output().unwrap();
    assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));
    let ids: serde_json::Value = serde_json::from_slice(&built.stdout).unwrap();
    let context = context(&brain);
    let conversation = native(&context, "conversation-export", format!("/api/conversations/{}/export", ids["conversation"].as_str().unwrap()));
    compare(&oracle.join("conversation.zip"), &conversation);
    let turn = native(&context, "turn-export", format!("/api/turns/{}/export", ids["turn"].as_str().unwrap()));
    compare(&oracle.join("turn.zip"), &turn);
}

#[test]
fn erased_content_is_refused_as_a_root_and_never_reappears_in_a_related_export() {
    let base = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("exchange-erased-{}", std::process::id()));
    let brain=base.join("brain"); let oracle=base.join("oracle");
    let built=support::python().args(["-c",ERASED_BUILD]).arg(&brain).arg(&oracle).output().unwrap();
    assert!(built.status.success(),"{}",String::from_utf8_lossy(&built.stderr));
    let ids:serde_json::Value=serde_json::from_slice(&built.stdout).unwrap(); let context=context(&brain);
    for (route, kind, id) in [("conversation-export","conversations",ids["dead"].as_str().unwrap()),("turn-export","turns",ids["post"].as_str().unwrap())] {
        let reply=(handlers::find(route).unwrap().answer)(&context,&Ask{gone:Arc::new(AtomicBool::new(false)),method:"GET".into(),path:format!("/api/{kind}/{id}/export"),query:String::new(),headers:Vec::new()});
        let Reply::Answer{status:400,body,..}=reply else{panic!("{reply:?}")};
        assert!(String::from_utf8(body).unwrap().contains("permanently deleted"));
    }
    let survivor=native(&context,"conversation-export",format!("/api/conversations/{}/export",ids["other"].as_str().unwrap()));
    compare(&oracle.join("survivor.zip"),&survivor);
}
