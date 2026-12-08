//! Fixed oracle outputs from the preserved Antigravity source's pure classifiers.
//! Each case checks category, label, waiting_for, column and column_reason.
#[path = "../src/ops_view.rs"]
mod ops_view;
use ops_view::*;
use serde_json::{Value, json};

#[test]
fn timestamp_formats_and_invalids() {
    let expected = 1_704_067_200.0;
    for v in [
        json!(expected),
        json!(expected * 1000.0),
        json!("2024-01-01T00:00:00Z"),
        json!("2024-01-01T01:00:00+01:00"),
        json!("2024-01-01T00:00:00"),
        json!(" 2024-01-01 00:00:00 "),
        json!("2024-01-01"),
    ] {
        assert_eq!(parse_timestamp_s(&v), Some(expected), "{v}");
    }
    assert_eq!(
        parse_timestamp_s(&json!("2024-01-01T00:00:00.125")),
        Some(expected + 0.125)
    );
    for v in [
        Value::Null,
        json!(true),
        json!(""),
        json!("yesterday"),
        json!({}),
        json!("1704067200"),
    ] {
        assert_eq!(parse_timestamp_s(&v), None, "{v}");
    }
}

#[test]
fn duration_detached_met_activity_precedence_and_basis() {
    let item = json!({"objective_met":true,"met_at":150,"last_activity_at":180,
        "detached":[{"armed_at":100}]});
    let d = compute_state_duration(&item, None, 200.0);
    assert_eq!(d["seconds"], 100.0);
    assert_eq!(d["basis"], "detached.armed_at");
    assert_eq!(d["label"], "Armed");
    assert_eq!(parse_timestamp_s(&d["since"]), Some(100.0));
    let summary = json!({"detached":[{"armed_at":90,"report_because":"Reported failure"}]});
    let d = compute_state_duration(&item, Some(&summary), 200.0);
    assert_eq!(
        d,
        json!({"seconds":50.0,"since":150,"basis":"met_at","label":"Met"})
    );
    let d = compute_state_duration(
        &json!({"objective_met":false,"met_at":150,"last_activity_at":180}),
        None,
        200.0,
    );
    assert_eq!(
        d,
        json!({"seconds":20.0,"since":180,"basis":"last_activity_at","label":"In state"})
    );
}

#[test]
fn duration_first_valid_arm_and_detail_fallback() {
    let item = json!({"detached":[{"armed_at":"invalid"},{"armed_at":120},{"armed_at":100}]});
    assert_eq!(compute_state_duration(&item, None, 200.0)["seconds"], 80.0);
    assert_eq!(
        compute_state_duration(&item, Some(&json!({"detached":[]})), 200.0)["seconds"],
        80.0
    );
    assert_eq!(
        compute_state_duration(&item, Some(&json!({"detached":[{"armed_at":150}]})), 200.0)["seconds"],
        50.0
    );
}

#[test]
fn duration_reported_arms_invalid_met_and_unknowns() {
    let item = json!({"objective_met":true,"met_at":"bad","last_activity_at":180,
        "detached":[{"armed_at":100,"report":{"at":110}},{"armed_at":110,"report_because":"failed"}]});
    assert_eq!(
        compute_state_duration(&item, None, 200.0)["basis"],
        "last_activity_at"
    );
    assert!(compute_state_duration(&json!({}), None, 200.0).is_null());
    assert!(compute_state_duration(&json!({"last_activity_at":"bad"}), None, 200.0).is_null());
    assert!(compute_state_duration(&item, None, f64::NAN).is_null());
}

#[test]
fn duration_utc_clamp_and_python_rounding() {
    let item = json!({"last_activity_at":"1970-01-01T00:01:40"});
    assert_eq!(compute_state_duration(&item, None, 102.5)["seconds"], 2.0);
    assert_eq!(compute_state_duration(&item, None, 103.5)["seconds"], 4.0);
    assert_eq!(compute_state_duration(&item, None, 99.0)["seconds"], 0.0);
    assert_eq!(
        compute_state_duration(&json!({"last_activity_at":0}), None, 1.0)["seconds"],
        1.0
    );
}

#[test]
fn default_markers_match_source_vocabulary_boundaries_and_overlap() {
    let config = TestMarkerConfig::default();
    let hits = detect_test_markers(
        &[
            "DISPOSABLE test nativecoord e2e",
            "LH123456 lh12345 xE2E e2e_x (e2e)",
            "perf check DEMOE cliconv evaluation only test only boundary probe fictional sample load harness",
        ],
        &config,
    );
    assert_eq!(
        hits,
        vec![
            "boundary probe",
            "cliconv",
            "demoe",
            "disposable",
            "e2e",
            "evaluation only",
            "fictional sample",
            "lh123456",
            "load harness",
            "nativecoord e2e",
            "perf check",
            "test only"
        ]
    );
    assert!(
        detect_test_markers(
            &["contest only disposableX prédisposable disposableé _e2e"],
            &config
        )
        .is_empty()
    );
}

#[test]
fn marker_vocabulary_is_configurable() {
    let config = TestMarkerConfig {
        phrases: vec!["fixture only".into()],
        numbered_prefixes: vec![("qa".into(), 3)],
    };
    assert_eq!(
        detect_test_markers(&["DISPOSABLE fixture only QA123 qa12 qa123x"], &config),
        vec!["fixture only", "qa123"]
    );
    assert!(
        detect_test_markers(
            &["e2e"],
            &TestMarkerConfig {
                phrases: vec![],
                numbered_prefixes: vec![]
            }
        )
        .is_empty()
    );
}

#[test]
fn numbered_markers_use_decimal_digits_only() {
    assert_eq!(
        detect_test_markers(
            &["lh١٢٣٤٥٦ LH１２３４５６ lh¹²³⁴⁵⁶ lh½½½½½½"],
            &TestMarkerConfig::default()
        ),
        vec!["lh١٢٣٤٥٦", "lh１２３４５６"]
    );
}

#[test]
fn guard_missing_fields_are_unreported() {
    let g = build_load_test_guard(
        Some(&json!({})),
        Some(&json!({})),
        Some(&json!({})),
        None,
        None,
        None,
    );
    assert!(g["draining"].is_null());
    assert!(g["open_runs"].is_null());
    assert!(g["running_jobs"].is_null());
}

#[test]
fn harness_signals_are_specific() {
    for item in [
        json!({"origin":{"conversation_name":"Load Harness Alpha"}}),
        json!({"origin":{"conversation_name":"prefix Load Harness LH123456"}}),
        json!({"title":"[R11 LOAD 1]"}),
    ] {
        assert!(is_load_harness_item(&item));
    }
    for item in [
        json!({}),
        json!({"title":"Load Harness only in title"}),
        json!({"origin":{"conversation_name":"load harness"}}),
    ] {
        assert!(!is_load_harness_item(&item));
    }
}

#[test]
fn staleness_threshold_and_missing_evidence() {
    assert!(is_stale_work(
        &json!({"state":"started-no-end"}),
        &Value::Null
    ));
    for group in ["in_flight", "needs_you"] {
        let item = json!({"group":group});
        assert!(!is_stale_work(&item, &json!({"seconds":86400})));
        assert!(is_stale_work(&item, &json!({"seconds":86401})));
        assert!(!is_stale_work(&item, &Value::Null));
    }
    assert!(!is_stale_work(
        &json!({"group":"completed"}),
        &json!({"seconds":999999})
    ));
}

#[test]
fn blocked_count_uses_actual_column_field() {
    assert_eq!(
        blocked_work_count(&[
            json!({"column":"blocked"}),
            json!({"column":"pending","kanban_column":"blocked"}),
            json!({"column":"blocked"}),
            json!({})
        ]),
        2
    );
}

#[test]
fn guard_all_thresholds_and_ordered_reasons() {
    let working = json!({"open":[{"title":"R11 load"},{},{},{},{},{}]});
    let guard = build_load_test_guard(
        Some(&json!({"draining":true})),
        Some(&working),
        Some(&json!({"running":[{},{}]})),
        Some(503),
        Some(123.0),
        Some(&json!({"memory":{"free_gb":0.34}})),
    );
    assert_eq!(guard["should_pause"], true);
    assert_eq!(guard["open_runs"], 6);
    assert_eq!(guard["running_jobs"], 2);
    assert_eq!(guard["draining"], true);
    assert_eq!(guard["work_api_ms"], 123.0);
    assert_eq!(
        guard["reasons"],
        json!([
            "Mentis server is draining",
            "Mentis /api/work busy or unreachable (status=503)",
            "High concurrent load (6 open runs)",
            "Active R11 / load harness run observed in /api/working",
            "Local free RAM critically low (0.34 GB free)"
        ])
    );
}

#[test]
fn guard_threshold_edges_and_unknown_observations() {
    let g = build_load_test_guard(
        Some(&json!({"draining":false})),
        Some(&json!({"open":[{},{},{},{},{}],"draining":false})),
        Some(&json!({"running":[]})),
        Some(200),
        None,
        Some(&json!({"memory":{"free_gb":0.35}})),
    );
    assert_eq!(g["should_pause"], false);
    assert_eq!(g["reasons"], json!([]));
    assert_eq!(g["draining"], false);
    let g = build_load_test_guard(None, None, None, None, None, None);
    for field in [
        "open_runs",
        "running_jobs",
        "draining",
        "local_host",
        "work_api_ms",
    ] {
        assert!(g[field].is_null(), "{field}");
    }
    for marker in ["load harness", "LH12", "r11"] {
        let g = build_load_test_guard(
            None,
            Some(&json!({"open":[{"title":marker}]})),
            None,
            None,
            None,
            None,
        );
        assert_eq!(g["should_pause"], true);
    }
    assert_eq!(
        build_load_test_guard(None, None, None, Some(0), None, None)["should_pause"],
        true
    );
    assert_eq!(
        build_load_test_guard(
            None,
            Some(&json!({"draining":true})),
            None,
            None,
            None,
            None
        )["draining"],
        true
    );
}

fn hygiene(items: Value, work: Value, conv: Value, fconv: Value, now: f64) -> Value {
    build_needs_you_hygiene(
        &json!({"items":items,"counts":{"decisions":7},"words":"Original words"}),
        &work,
        &conv,
        &fconv,
        now,
        &TestMarkerConfig::default(),
    )
}

#[test]
fn hygiene_every_bucket_and_precedence_preserves_all_items() {
    let items = json!([
        {"key":"action","question":"Current question","conversation":"active","at":699900},
        {"key":"park","question":"DISPOSABLE question","conversation":"archived","at":0},
        {"key":"test","question":"E2E question","conversation":"archived"},
        {"key":"archive","conversation":"archived"},
        {"key":"trash","conversation":"trashed"},
        {"key":"legacy","questions":[{"presentation_status":{"state":"legacy"}}]},
        {"key":"incomplete","questions":[{"presentation_status":{"state":"incomplete"}}]},
        {"key":"old","at":1},
        {"key":"no-date"}
    ]);
    let g = hygiene(
        items,
        json!({"park":{"stage":"parked","title":"Parent","expectation":"park"}}),
        json!({}),
        json!({"archived":{"state":"archived"},"trashed":{"state":"trashed"}}),
        700000.0,
    );
    assert_eq!(g["total"], 9);
    assert_eq!(
        g["bucket_counts"],
        json!({"actionable":3,"parked":1,"historical_legacy":4,"test_related":1})
    );
    assert_eq!(g["buckets"]["parked"][0]["key"], "park");
    assert_eq!(g["buckets"]["test_related"][0]["key"], "test");
    assert_eq!(g["server_counts"], json!({"decisions":7}));
    assert!(
        g["hygiene_policy"]
            .as_str()
            .unwrap()
            .contains("Historical Work is never inferred abandoned")
    );
}

#[test]
fn hygiene_matches_decision_parent_by_conversation_and_detail() {
    let g = hygiene(
        json!([{"key":"decision","conversation":"c","questions":[{"conversation":"c","turn":"t",
        "question":"Pick","options":["A","B"],"presentation_status":{"state":"incomplete"}}]}]),
        json!({"parent":{"expectation":"parent","title":"Parent title","stage":"parked","origin":{"conversation":"c"},
            "detail":{"decisions":[{"expectation":"decision"}]}}}),
        json!({"c":{"name":"Canonical name"}}),
        json!({"c":{"name":"Fallback name","state":"active"}}),
        100.0,
    );
    let row = &g["buckets"]["parked"][0];
    assert_eq!(row["work_expectation"], "parent");
    assert_eq!(row["conversation_name"], "Canonical name");
    assert_eq!(row["options"], json!(["A", "B"]));
    assert_eq!(
        row["links"],
        json!({"turn_url":"/?c=c&record=t","conversation_url":"/?c=c"})
    );
    assert_eq!(
        row["signals"],
        json!(["Parent Work stage=parked", "presentation_status=incomplete"])
    );
}

#[test]
fn hygiene_row_outside_the_conversation_list_keeps_its_own_name_and_test_marker() {
    // D6: the conversation list is capped; a row whose conversation is outside it is named by
    // the row's own conversation_name, and that name still marks it as test-related.
    let g = hygiene(
        json!([{"key":"d1","kind":"decision","conversation":"ent-far","conversation_name":"DISPOSABLE TEST combined-review process",
            "questions":[{"conversation":"ent-far","question":"Keep it?"}]},
            {"key":"d2","conversation":"ent-far2","conversation_name":"Release planning","questions":[{"conversation":"ent-far2","question":"Ship?"}]}]),
        json!({"work":{"expectation":"work","title":"Parent","stage":"building","origin":{"conversation":"ent-far"},
            "open_decisions":[{"expectation":"d1"}]}}),
        json!({}),
        json!({}),
        100.0,
    );
    let test = &g["buckets"]["test_related"][0];
    assert_eq!(test["key"], "d1");
    assert_eq!(test["conversation_name"], "DISPOSABLE TEST combined-review process");
    assert_eq!(test["work_expectation"], "work", "linked through the Work's open decisions");
    let actionable = &g["buckets"]["actionable"][0];
    assert_eq!(actionable["conversation_name"], "Release planning");
}

#[test]
fn hygiene_age_boundary_future_unknown_and_signal_wording() {
    let g = hygiene(
        json!([{"key":"edge","at":1},{"key":"old","at":-1},{"key":"future","at":9999999},
        {"key":"unknown","at":"bad"}]),
        json!({}),
        json!({}),
        json!({}),
        604801.0,
    );
    assert_eq!(g["bucket_counts"]["actionable"], 3);
    assert_eq!(g["bucket_counts"]["historical_legacy"], 1);
    let old = &g["buckets"]["historical_legacy"][0];
    assert_eq!(
        old["signals"],
        json!(["Open 7.0d (unresolved — not inferred abandoned)"])
    );
    assert!(old["work_stage"].is_null());
    assert!(old["links"]["turn_url"].is_null());
    let rows = g["buckets"]["actionable"].as_array().unwrap();
    assert_eq!(rows[1]["age_s"], 0.0);
    assert!(rows[2]["age_s"].is_null());
}

#[test]
fn hygiene_configurable_markers_empty_and_safe_native_links() {
    assert_eq!(
        hygiene(json!([]), json!({}), json!({}), json!({}), 100.0)["total"],
        0
    );
    let g = build_needs_you_hygiene(
        &json!({"items":[{"key":"k","conversation":"c&x=1","turn":"t#x","question":"fixture"}]}),
        &json!({}),
        &json!({}),
        &json!({}),
        100.0,
        &TestMarkerConfig {
            phrases: vec!["fixture".into()],
            numbered_prefixes: vec![],
        },
    );
    let row = &g["buckets"]["test_related"][0];
    assert_eq!(row["links"]["turn_url"], "/?c=c%26x%3D1&record=t%23x");
    assert!(row["age_s"].is_null());
    assert!(row["work_expectation"].is_null());
}

macro_rules! original_case {
    ($name:ident, $data:literal) => {
        #[test]
        fn $name() {
            let v: Value = serde_json::from_str($data).unwrap();
            let detail = (!v["detail"].is_null()).then_some(&v["detail"]);
            let (category, label, reason) =
                classify_wait_state(&v["item"], detail, &v["jobs"], &v["labels"]);
            assert_eq!(json!([category, label, reason]), v["wait"]);
            let (column, reason) = classify_kanban_column(&v["item"], detail, &v["jobs"]);
            assert_eq!(json!([column, reason]), v["column"]);
        }
    };
}
original_case!(
    deployed_over_failed,
    r#"{"item":{"stage":"deployed","group":"custom","state":"","executions":{"failed":1},"decisions_open":1},"detail":null,"jobs":{},"labels":{},"wait":["completed_ended","Completed","Objective met"],"column":["completed","Mentis stage=deployed"]}"#
);
original_case!(
    completed_group,
    r#"{"item":{"stage":"custom","group":"completed","state":"failed"},"detail":null,"jobs":{},"labels":{},"wait":["completed_ended","Completed","Objective met"],"column":["completed","Mentis group=completed, state=failed"]}"#
);
original_case!(
    objective_met,
    r#"{"item":{"stage":"blocked","group":"custom","state":"","objective_met":true},"detail":null,"jobs":{},"labels":{},"wait":["completed_ended","Completed","Objective met"],"column":["completed","Mentis group=custom, state="]}"#
);
original_case!(
    completed_owner_exception,
    r#"{"item":{"stage":"awaiting_owner","group":"completed","state":"","objective_met":true,"decisions_open":2},"detail":null,"jobs":{},"labels":{},"wait":["owner_intervention","Needs Owner","Awaiting owner decision"],"column":["awaiting_review","Mentis stage=awaiting_owner (objective met, open owner decision)"]}"#
);
original_case!(
    deployed_owner_decisions,
    r#"{"item":{"stage":"deployed","group":"completed","state":"","decisions_open":2},"detail":null,"jobs":{},"labels":{},"wait":["completed_ended","Completed","Objective met"],"column":["completed","Mentis stage=deployed"]}"#
);
original_case!(
    running_count,
    r#"{"item":{"stage":"custom","group":"custom","state":"","executions":{"running":1}},"detail":null,"jobs":{},"labels":{},"wait":["active_execution","Active","Agent running ()"],"column":["in_development","Mentis stage=custom, state="]}"#
);
original_case!(
    building,
    r#"{"item":{"stage":"building","group":"custom","state":""},"detail":null,"jobs":{},"labels":{},"wait":["active_execution","Active","Agent running ()"],"column":["in_development","Mentis stage=building, state="]}"#
);
original_case!(
    running_state,
    r#"{"item":{"stage":"custom","group":"custom","state":"running"},"detail":null,"jobs":{},"labels":{},"wait":["active_execution","Active","Agent running (running)"],"column":["in_development","Mentis stage=custom, state=running"]}"#
);
original_case!(
    continuing_state,
    r#"{"item":{"stage":"custom","group":"custom","state":"continuing"},"detail":null,"jobs":{},"labels":{},"wait":["active_execution","Active","Agent running (continuing)"],"column":["in_development","Mentis stage=custom, state=continuing"]}"#
);
original_case!(
    running_review_exception,
    r#"{"item":{"stage":"custom","group":"custom","state":"running"},"detail":{"has_active_review_member":true},"jobs":{},"labels":{},"wait":["review_waiting","In Review","Review execution active"],"column":["in_review","Active running review member in work lineage"]}"#
);
original_case!(
    review_without_running,
    r#"{"item":{"stage":"custom","group":"custom","state":""},"detail":{"has_active_review_member":true},"jobs":{},"labels":{},"wait":["review_waiting","In Review","Review execution active"],"column":["in_review","Active running review member in work lineage"]}"#
);
original_case!(
    awaiting_review,
    r#"{"item":{"stage":"awaiting_review","group":"custom","state":""},"detail":null,"jobs":{},"labels":{},"wait":["review_waiting","Awaiting Review","Awaiting review"],"column":["awaiting_review","Mentis stage=awaiting_review"]}"#
);
original_case!(
    awaiting_review_words,
    r#"{"item":{"stage":"awaiting_review","group":"custom","state":"","stage_words":"Review this result"},"detail":null,"jobs":{},"labels":{},"wait":["review_waiting","Awaiting Review","Review this result"],"column":["awaiting_review","Mentis stage=awaiting_review"]}"#
);
original_case!(
    claim_pending,
    r#"{"item":{"stage":"custom","group":"custom","state":"claim-pending"},"detail":null,"jobs":{},"labels":{},"wait":["review_waiting","Verification","Claim pending verification"],"column":["verification","Mentis state=claim-pending"]}"#
);
original_case!(
    claim_recorded_pending,
    r#"{"item":{"stage":"custom","group":"custom","state":"","claim":{"recorded":"pending","reasons":["First","Second","Omitted"]}},"detail":null,"jobs":{},"labels":{},"wait":["review_waiting","Verification","First; Second"],"column":["verification","Mentis state=claim-pending"]}"#
);
original_case!(
    claim_numeric_reasons,
    r#"{"item":{"stage":"custom","group":"custom","state":"","claim":{"recorded":"pending","reasons":[1,null,false]}},"detail":null,"jobs":{},"labels":{},"wait":["review_waiting","Verification","1; None"],"column":["verification","Mentis state=claim-pending"]}"#
);
original_case!(
    ready_to_deploy,
    r#"{"item":{"stage":"ready_to_deploy","group":"custom","state":""},"detail":null,"jobs":{},"labels":{},"wait":["review_waiting","Ready to Deploy","Merged, ready for deployment"],"column":["verification","Mentis stage=ready_to_deploy"]}"#
);
original_case!(
    ready_to_deploy_words,
    r#"{"item":{"stage":"ready_to_deploy","group":"custom","state":"","stage_words":"Release prepared"},"detail":null,"jobs":{},"labels":{},"wait":["review_waiting","Ready to Deploy","Release prepared"],"column":["verification","Mentis stage=ready_to_deploy"]}"#
);
original_case!(
    waiting_child,
    r#"{"item":{"stage":"custom","group":"custom","state":"waiting-on-child"},"detail":null,"jobs":{},"labels":{},"wait":["dependency_waiting","Dependency Wait","Waiting on dependent work (waiting-on-child)"],"column":["in_development","Mentis stage=custom, state=waiting-on-child"]}"#
);
original_case!(
    waiting_work,
    r#"{"item":{"stage":"custom","group":"custom","state":"waiting-on-work","status_words":"Waiting for branch A"},"detail":null,"jobs":{},"labels":{},"wait":["dependency_waiting","Dependency Wait","Waiting for branch A"],"column":["pending","Mentis stage=custom, state=waiting-on-work"]}"#
);
original_case!(
    detached_wait,
    r#"{"item":{"stage":"custom","group":"custom","state":"waiting-detached","detached":[{"operation":"o","armed_at":100,"what":"Build candidate"}]},"detail":null,"jobs":{},"labels":{},"wait":["dependency_waiting","Waiting on Job","Build candidate"],"column":["blocked","Mentis stage=custom, state=waiting-detached"]}"#
);
original_case!(
    detached_wait_status,
    r#"{"item":{"stage":"custom","group":"custom","state":"waiting-detached","status_words":"Recorded job wait","detached":[{"armed_at":100}]},"detail":null,"jobs":{},"labels":{},"wait":["dependency_waiting","Waiting on Job","Recorded job wait"],"column":["blocked","Mentis stage=custom, state=waiting-detached"]}"#
);
original_case!(
    detached_wait_default,
    r#"{"item":{"stage":"custom","group":"custom","state":"waiting-detached","detached":[{"armed_at":100}]},"detail":null,"jobs":{},"labels":{},"wait":["dependency_waiting","Waiting on Job","Waiting on detached operation"],"column":["blocked","Mentis stage=custom, state=waiting-detached"]}"#
);
original_case!(
    detached_expired,
    r#"{"item":{"stage":"custom","group":"custom","state":"waiting-detached","detached":[{"armed_at":100,"expired":true,"report_because":"expired lease"}]},"detail":null,"jobs":{},"labels":{},"wait":["infra_blocker","Infra Blocker","expired lease"],"column":["blocked","Mentis stage=custom, state=waiting-detached"]}"#
);
original_case!(
    owner_question,
    r#"{"item":{"stage":"awaiting_owner","group":"custom","state":""},"detail":{"decisions":[{"answered":true,"question":"Old"},{"question":"Which release?"}]},"jobs":{},"labels":{},"wait":["owner_intervention","Needs Owner","Which release?"],"column":["awaiting_review","Mentis stage=awaiting_owner"]}"#
);
original_case!(
    owner_first_unanswered_no_question,
    r#"{"item":{"stage":"awaiting_owner","group":"custom","state":""},"detail":{"decisions":[{},{"question":"Not the first"}]},"jobs":{},"labels":{},"wait":["owner_intervention","Needs Owner","Awaiting owner decision"],"column":["awaiting_review","Mentis stage=awaiting_owner"]}"#
);
original_case!(
    owner_status,
    r#"{"item":{"stage":"awaiting_owner","group":"custom","state":"","status_words":"Owner decision pending"},"detail":null,"jobs":{},"labels":{},"wait":["owner_intervention","Needs Owner","Owner decision pending"],"column":["awaiting_review","Mentis stage=awaiting_owner"]}"#
);
original_case!(
    waiting_owner,
    r#"{"item":{"stage":"custom","group":"custom","state":"waiting-on-you"},"detail":null,"jobs":{},"labels":{},"wait":["owner_intervention","Needs Owner","Waiting on owner"],"column":["pending","Mentis stage=custom, state=waiting-on-you"]}"#
);
original_case!(
    waiting_owner_status,
    r#"{"item":{"stage":"custom","group":"custom","state":"waiting-on-you","status_words":"Owner response"},"detail":null,"jobs":{},"labels":{},"wait":["owner_intervention","Needs Owner","Owner response"],"column":["pending","Mentis stage=custom, state=waiting-on-you"]}"#
);
original_case!(
    open_decisions,
    r#"{"item":{"stage":"custom","group":"custom","state":"","decisions_open":3},"detail":null,"jobs":{},"labels":{},"wait":["owner_intervention","Needs Owner","3 open decision(s) for owner"],"column":["pending","Mentis stage=custom, state="]}"#
);
original_case!(
    owner_failed,
    r#"{"item":{"stage":"awaiting_owner","group":"custom","state":"","executions":{"failed":1},"decisions_open":3},"detail":null,"jobs":{},"labels":{},"wait":["infra_blocker","Blocked","Blocked ()"],"column":["blocked","Mentis stage=awaiting_owner with failed execution"]}"#
);
original_case!(
    failed_count,
    r#"{"item":{"stage":"custom","group":"custom","state":"","executions":{"failed":1}},"detail":null,"jobs":{},"labels":{},"wait":["infra_blocker","Blocked","Blocked ()"],"column":["pending","Mentis stage=custom, state="]}"#
);
original_case!(
    blocked_evidence,
    r#"{"item":{"stage":"blocked","group":"custom","state":"","stage_evidence":{"blocked":{"why":"Disk full"}},"why_unknown":"Lower priority"},"detail":null,"jobs":{},"labels":{},"wait":["infra_blocker","Infra Blocker","Disk full"],"column":["blocked","Mentis stage=blocked, state="]}"#
);
original_case!(
    unknown_reason,
    r#"{"item":{"stage":"unknown","group":"custom","state":"","why_unknown":"No linked node"},"detail":null,"jobs":{},"labels":{},"wait":["infra_blocker","Infra Blocker","No linked node"],"column":["blocked","Mentis stage=unknown, state="]}"#
);
original_case!(
    unknown_no_reason,
    r#"{"item":{"stage":"unknown","group":"custom","state":""},"detail":null,"jobs":{},"labels":{},"wait":["infra_blocker","Blocked","Blocked ()"],"column":["blocked","Mentis stage=unknown, state="]}"#
);
original_case!(
    blocked_status,
    r#"{"item":{"stage":"blocked","group":"custom","state":"","status_words":"Waiting for dependency"},"detail":null,"jobs":{},"labels":{},"wait":["infra_blocker","Blocked","Waiting for dependency"],"column":["blocked","Mentis stage=blocked, state="]}"#
);
original_case!(
    failure_failed,
    r#"{"item":{"stage":"custom","group":"custom","state":"failed"},"detail":null,"jobs":{},"labels":{},"wait":["infra_blocker","Blocked","Blocked (failed)"],"column":["blocked","Mentis stage=custom, state=failed"]}"#
);
original_case!(
    failure_stopped_no_continuation,
    r#"{"item":{"stage":"custom","group":"custom","state":"stopped-no-continuation"},"detail":null,"jobs":{},"labels":{},"wait":["infra_blocker","Blocked","Blocked (stopped-no-continuation)"],"column":["blocked","Mentis stage=custom, state=stopped-no-continuation"]}"#
);
original_case!(
    failure_handoff_failed,
    r#"{"item":{"stage":"custom","group":"custom","state":"handoff-failed"},"detail":null,"jobs":{},"labels":{},"wait":["infra_blocker","Blocked","Blocked (handoff-failed)"],"column":["blocked","Mentis stage=custom, state=handoff-failed"]}"#
);
original_case!(
    failure_consent_stopped,
    r#"{"item":{"stage":"custom","group":"custom","state":"consent-stopped"},"detail":null,"jobs":{},"labels":{},"wait":["infra_blocker","Blocked","Blocked (consent-stopped)"],"column":["blocked","Mentis stage=custom, state=consent-stopped"]}"#
);
original_case!(
    failure_not_resumed,
    r#"{"item":{"stage":"custom","group":"custom","state":"not-resumed"},"detail":null,"jobs":{},"labels":{},"wait":["infra_blocker","Blocked","Blocked (not-resumed)"],"column":["blocked","Mentis stage=custom, state=not-resumed"]}"#
);
original_case!(
    failure_resumable_not_resumed,
    r#"{"item":{"stage":"custom","group":"custom","state":"resumable-not-resumed"},"detail":null,"jobs":{},"labels":{},"wait":["infra_blocker","Blocked","Blocked (resumable-not-resumed)"],"column":["blocked","Mentis stage=custom, state=resumable-not-resumed"]}"#
);
original_case!(
    failure_started_no_end,
    r#"{"item":{"stage":"custom","group":"custom","state":"started-no-end"},"detail":null,"jobs":{},"labels":{},"wait":["infra_blocker","Blocked","Blocked (started-no-end)"],"column":["blocked","Mentis stage=custom, state=started-no-end"]}"#
);
original_case!(
    failure_waiting_detached,
    r#"{"item":{"stage":"custom","group":"custom","state":"waiting-detached"},"detail":null,"jobs":{},"labels":{},"wait":["infra_blocker","Blocked","Blocked (waiting-detached)"],"column":["blocked","Mentis stage=custom, state=waiting-detached"]}"#
);
original_case!(
    not_started,
    r#"{"item":{"stage":"not_started","group":"custom","state":"","stage_words":"Recorded stage"},"detail":null,"jobs":{},"labels":{},"wait":["queued_parked","Pending","Recorded stage"],"column":["pending","Mentis stage=not_started, state="]}"#
);
original_case!(
    parked,
    r#"{"item":{"stage":"parked","group":"custom","state":"","stage_words":"Recorded stage"},"detail":null,"jobs":{},"labels":{},"wait":["queued_parked","Parked","Recorded stage"],"column":["pending","Mentis stage=parked, state="]}"#
);
original_case!(
    owed,
    r#"{"item":{"stage":"custom","group":"custom","state":"owed"},"detail":null,"jobs":{},"labels":{},"wait":["queued_parked","Pending","owed"],"column":["pending","Mentis stage=custom, state=owed"]}"#
);
original_case!(
    unassigned,
    r#"{"item":{"stage":"custom","group":"custom","state":"unassigned"},"detail":null,"jobs":{},"labels":{},"wait":["queued_parked","Pending","unassigned"],"column":["pending","Mentis stage=custom, state=unassigned"]}"#
);
original_case!(
    parked_failed,
    r#"{"item":{"stage":"parked","group":"custom","state":"failed"},"detail":null,"jobs":{},"labels":{},"wait":["infra_blocker","Blocked","Blocked (failed)"],"column":["blocked","Mentis stage=parked, state=failed"]}"#
);
original_case!(
    parked_stopped_no_continuation,
    r#"{"item":{"stage":"parked","group":"custom","state":"stopped-no-continuation"},"detail":null,"jobs":{},"labels":{},"wait":["infra_blocker","Blocked","Blocked (stopped-no-continuation)"],"column":["blocked","Mentis stage=parked, state=stopped-no-continuation"]}"#
);
original_case!(
    parked_handoff_failed,
    r#"{"item":{"stage":"parked","group":"custom","state":"handoff-failed"},"detail":null,"jobs":{},"labels":{},"wait":["infra_blocker","Blocked","Blocked (handoff-failed)"],"column":["blocked","Mentis stage=parked, state=handoff-failed"]}"#
);
original_case!(
    parked_consent_stopped,
    r#"{"item":{"stage":"parked","group":"custom","state":"consent-stopped"},"detail":null,"jobs":{},"labels":{},"wait":["infra_blocker","Blocked","Blocked (consent-stopped)"],"column":["pending","Mentis stage=parked, state=consent-stopped"]}"#
);
original_case!(
    ended,
    r#"{"item":{"stage":"ended","group":"custom","state":""},"detail":null,"jobs":{},"labels":{},"wait":["completed_ended","Ended","Ended without met claim"],"column":["completed","Mentis stage=ended, group=custom (ended; not marked met)"]}"#
);
original_case!(
    ended_words,
    r#"{"item":{"stage":"ended","group":"custom","state":"","stage_words":"Ended explicitly"},"detail":null,"jobs":{},"labels":{},"wait":["completed_ended","Ended","Ended explicitly"],"column":["completed","Mentis stage=ended, group=custom (ended; not marked met)"]}"#
);
original_case!(
    returned,
    r#"{"item":{"stage":"custom","group":"returned","state":"","status_words":"Returned result"},"detail":null,"jobs":{},"labels":{},"wait":["completed_ended","Ended","Returned result"],"column":["completed","Mentis stage=custom, group=returned (ended; not marked met)"]}"#
);
original_case!(
    fallback,
    r#"{"item":{"stage":"custom","group":"custom","state":""},"detail":null,"jobs":{},"labels":{},"wait":["queued_parked","Other",""],"column":["pending","Mentis stage=custom, state="]}"#
);
original_case!(
    case_folding,
    r#"{"item":{"stage":"BUILDING","group":"custom","state":"RUNNING"},"detail":null,"jobs":{},"labels":{},"wait":["active_execution","Active","Agent running (running)"],"column":["in_development","Mentis stage=building, state=running"]}"#
);
original_case!(
    missing_stage,
    r#"{"item":{"stage":null,"group":"custom","state":""},"detail":null,"jobs":{},"labels":{},"wait":["infra_blocker","Blocked","Blocked ()"],"column":["blocked","Mentis stage=unknown, state="]}"#
);
original_case!(
    indexed_running_job,
    r#"{"item":{"stage":"custom","group":"custom","state":"","detached":[{"operation":"o"}]},"detail":null,"jobs":{"o":{"operation":"o","job_state":"running","node":"n"}},"labels":{"n":"Machine A"},"wait":["active_execution","Active Job","Running on Machine A"],"column":["verification","Detached job o running"]}"#
);
original_case!(
    indexed_running_unknown_node,
    r#"{"item":{"stage":"custom","group":"custom","state":"","detached":[{"operation":"o"}]},"detail":null,"jobs":{"o":{"operation":"o","job_state":"running","node":"n"}},"labels":{},"wait":["active_execution","Active Job","Running on n"],"column":["verification","Detached job o running"]}"#
);
original_case!(
    queued_job,
    r#"{"item":{"stage":"custom","group":"custom","state":"","detached":[{"operation":"q"}]},"detail":null,"jobs":{"q":{"operation":"q","job_state":"queued","node":"n"}},"labels":{},"wait":["dependency_waiting","Queued Job","Queued for node capacity (q)"],"column":["verification","Detached job q queued"]}"#
);
original_case!(
    enriched_job,
    r#"{"item":{"stage":"custom","group":"custom","state":""},"detail":{"detached":[{"live_job":{"operation":"o","job_state":"running","node":"n"}}]},"jobs":{},"labels":{"n":"Machine A"},"wait":["active_execution","Active Job","Running on Machine A"],"column":["verification","Detached job o running"]}"#
);
original_case!(
    job_different_first_last,
    r#"{"item":{"stage":"custom","group":"custom","state":"","detached":[{"operation":"o"},{"operation":"q"}]},"detail":null,"jobs":{"o":{"operation":"o","job_state":"running","node":"n"},"q":{"operation":"q","job_state":"queued","node":"n"}},"labels":{},"wait":["dependency_waiting","Queued Job","Queued for node capacity (q)"],"column":["verification","Detached job o running"]}"#
);
original_case!(
    detail_replaces_wait_detached,
    r#"{"item":{"stage":"custom","group":"custom","state":"","detached":[{"operation":"o"}]},"detail":{"detached":[{"live_job":{"operation":"q","job_state":"queued","node":"n"}}]},"jobs":{"o":{"operation":"o","job_state":"running","node":"n"}},"labels":{},"wait":["dependency_waiting","Queued Job","Queued for node capacity (q)"],"column":["verification","Detached job o running"]}"#
);
original_case!(
    detached_failure_reason,
    r#"{"item":{"stage":"blocked","group":"custom","state":""},"detail":{"detached":[{"report_because":"delivery timeout"}]},"jobs":{},"labels":{},"wait":["infra_blocker","Infra Blocker","delivery timeout"],"column":["blocked","Mentis stage=blocked, state="]}"#
);
original_case!(
    detached_failure_evidence_priority,
    r#"{"item":{"stage":"blocked","group":"custom","state":"","why_unknown":"Recorded unknown"},"detail":{"detached":[{"report_because":"delivery timeout"}]},"jobs":{},"labels":{},"wait":["infra_blocker","Blocked","Recorded unknown"],"column":["blocked","Mentis stage=blocked, state="]}"#
);
original_case!(
    review_over_ready,
    r#"{"item":{"stage":"ready_to_deploy","group":"custom","state":""},"detail":{"has_active_review_member":true},"jobs":{},"labels":{},"wait":["review_waiting","In Review","Review execution active"],"column":["in_review","Active running review member in work lineage"]}"#
);
original_case!(
    active_job_over_review_wait,
    r#"{"item":{"stage":"custom","group":"custom","state":""},"detail":{"has_active_review_member":true,"detached":[{"live_job":{"operation":"o","job_state":"running","node":"n"}}]},"jobs":{},"labels":{},"wait":["active_execution","Active Job","Running on n"],"column":["in_review","Active running review member in work lineage"]}"#
);

// Owner feedback 2026-12-07: running work with an open owner decision keeps running. Its wait
// state was already Active (running precedes the owner rules); its SDLC column now stays In
// Development instead of moving to the owner's column. Waiting work and failed runs are unchanged.
original_case!(
    running_with_open_decision_stays_in_development,
    r#"{"item":{"stage":"awaiting_owner","group":"in_flight","state":"running","executions":{"running":1},"decisions_open":1},"detail":{"decisions":[{"question":"Which release?"}]},"jobs":{},"labels":{},"wait":["active_execution","Active","Agent running (running)"],"column":["in_development","Mentis stage=awaiting_owner, state=running (running; open owner decision)"]}"#
);
original_case!(
    continuing_with_open_decision_stays_in_development,
    r#"{"item":{"stage":"awaiting_owner","group":"in_flight","state":"continuing","decisions_open":2},"detail":null,"jobs":{},"labels":{},"wait":["active_execution","Active","Agent running (continuing)"],"column":["in_development","Mentis stage=awaiting_owner, state=continuing (running; open owner decision)"]}"#
);
original_case!(
    waiting_with_open_decision_still_awaits_owner,
    r#"{"item":{"stage":"awaiting_owner","group":"needs_you","state":"waiting-on-you","decisions_open":1},"detail":null,"jobs":{},"labels":{},"wait":["owner_intervention","Needs Owner","Awaiting owner decision"],"column":["awaiting_review","Mentis stage=awaiting_owner"]}"#
);
original_case!(
    running_with_failure_and_open_decision_still_blocked,
    r#"{"item":{"stage":"awaiting_owner","group":"in_flight","state":"running","executions":{"running":1,"failed":1},"decisions_open":1},"detail":null,"jobs":{},"labels":{},"wait":["active_execution","Active","Agent running (running)"],"column":["blocked","Mentis stage=awaiting_owner with failed execution"]}"#
);
