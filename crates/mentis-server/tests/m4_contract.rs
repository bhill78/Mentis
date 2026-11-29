//! Drift check for the checked M4 migration contract.
//!
//! This test starts no server and invokes no Python. It keeps Stage A useful while M4 moves in
//! pieces: a renamed durable act, public operation, answer field, bound or oracle test must be
//! reconciled deliberately with `docs/rust/contracts/m4-dispatch.json`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde_json::Value;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn text(path: &str) -> String {
    std::fs::read_to_string(root().join(path))
        .unwrap_or_else(|error| panic!("M4 contract path {path}: {error}"))
}

fn manifest() -> Value {
    serde_json::from_str(&text("docs/rust/contracts/m4-dispatch.json"))
        .expect("the M4 contract is JSON")
}

fn strings<'a>(value: &'a Value, at: &str) -> Vec<&'a str> {
    value
        .pointer(at)
        .unwrap_or_else(|| panic!("M4 contract has {at}"))
        .as_array()
        .unwrap_or_else(|| panic!("M4 contract {at} is an array"))
        .iter()
        .map(|value| {
            value
                .as_str()
                .unwrap_or_else(|| panic!("M4 contract {at} contains strings"))
        })
        .collect()
}

fn unique<'a>(what: &str, values: impl IntoIterator<Item = &'a str>) {
    let mut seen = BTreeSet::new();
    for value in values {
        assert!(seen.insert(value), "duplicate {what}: {value}");
    }
}

#[test]
fn the_checked_contract_names_the_current_public_surface_and_oracles() {
    let contract = manifest();
    assert_eq!(contract["format"], "mentis-m4-contract/1");
    assert_eq!(
        contract["authority"]["dispatch_order"],
        serde_json::json!(["execution-node", "runtime"])
    );
    assert_eq!(
        contract["authority"]["python_runtime_dependency_allowed"],
        false
    );

    let tools: Value = serde_json::from_str(&text("crates/mentis-mcp/tools.json"))
        .expect("the MCP tool catalogue is JSON");
    let public: BTreeSet<&str> = tools["tools"]
        .as_array()
        .expect("tools is an array")
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    let operations = contract["worker_operations"]
        .as_array()
        .expect("worker_operations");
    unique(
        "M4 operation",
        operations.iter().map(|op| op["name"].as_str().unwrap()),
    );
    for operation in operations {
        let name = operation["name"].as_str().expect("operation name");
        assert!(
            public.contains(name),
            "M4 operation {name} left the public MCP catalogue"
        );
        assert!(
            operation["family"].as_str().is_some(),
            "M4 operation {name} has a family"
        );
    }

    let acts = contract["durable_acts"].as_array().expect("durable_acts");
    unique(
        "durable act",
        acts.iter().map(|act| act["name"].as_str().unwrap()),
    );
    for act in acts {
        let name = act["name"].as_str().expect("act name");
        let oracle = act["oracle"].as_str().expect("act oracle");
        assert!(
            text(oracle).contains(&format!("\"{name}\"")),
            "durable act {name} is no longer named by {oracle}"
        );
    }

    let groups = contract["oracle_tests"].as_object().expect("oracle_tests");
    let mut tests = Vec::new();
    for (group, paths) in groups {
        let paths = paths
            .as_array()
            .unwrap_or_else(|| panic!("oracle group {group} is an array"));
        assert!(!paths.is_empty(), "oracle group {group} is not empty");
        for path in paths {
            let path = path.as_str().expect("oracle path");
            assert!(
                root().join(path).is_file(),
                "M4 oracle test went away: {path}"
            );
            tests.push(path);
        }
    }
    unique("oracle test", tests);
}

#[test]
fn run_answers_and_recovery_bounds_still_match_the_python_oracle() {
    let contract = manifest();
    let dispatch = text("mentis/web/dispatch.py");
    let conversation = text("mentis/conversation/__init__.py");

    assert_eq!(contract["durable_run"]["start_act"], "execution-started");
    for act in strings(&contract, "/durable_run/end_acts") {
        assert!(
            conversation.contains(&format!("\"{act}\"")),
            "run end {act} changed"
        );
    }
    for pointer in [
        "/durable_run/record_fields",
        "/durable_run/start_detail_fields/always",
        "/durable_run/start_detail_fields/when_applicable",
        "/durable_run/returned_detail_fields/always",
        "/durable_run/returned_detail_fields/when_applicable",
        "/durable_run/public_dispatch_answer_fields",
    ] {
        unique(pointer, strings(&contract, pointer));
        for field in strings(&contract, pointer) {
            assert!(
                dispatch.contains(&format!("\"{field}\"")),
                "M4 answer field {field} at {pointer} is no longer named by dispatch.py"
            );
        }
    }

    let held = &contract["bounded_recovery"]["release_held"];
    let delegated = &contract["bounded_recovery"]["recover_delegations"];
    for (constant, value) in [
        ("HOLD_WINDOW_S", held["window_seconds"].as_u64().unwrap()),
        (
            "HOLD_RELEASE_LIMIT",
            held["starts_per_pass"].as_u64().unwrap(),
        ),
        ("HOLD_RELEASE_ATTEMPTS", held["attempts"].as_u64().unwrap()),
        (
            "RECOVERY_WINDOW_S",
            delegated["window_seconds"].as_u64().unwrap(),
        ),
        (
            "RECOVERY_LIMIT",
            delegated["starts_per_pass"].as_u64().unwrap(),
        ),
        ("RECOVERY_ATTEMPTS", delegated["attempts"].as_u64().unwrap()),
    ] {
        let decimal = value.to_string();
        let day = value == 86_400 && dispatch.contains(&format!("{constant} = 24 * 3600"));
        assert!(
            day || dispatch.contains(&format!("{constant} = {decimal}")),
            "{constant} no longer has the checked M4 value {value}"
        );
    }
    assert_eq!(
        contract["bounded_recovery"]["startup_order"],
        serde_json::json!(["release-held", "recover-delegations"])
    );
    assert_eq!(contract["bounded_recovery"]["timer_or_poll_allowed"], false);
}
