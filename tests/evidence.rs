use foottrace::{Error, InitialPresence, ReadGap, Trace, WriteGapReason};
use serde_json::{Value, json};

fn parse(record: &Value) -> Trace {
    Trace::from_slice(&serde_json::to_vec(record).unwrap()).unwrap()
}

fn record() -> Value {
    json!({
        "runId":"r", "logAddress":{"logRunId":"r","drillPath":[]},
        "initialState":{"units":null},
        "commitLog":[
            {"idx":0,"stageId":"load","runtimeStageId":"load#0",
             "trace":[{"path":"units","verb":"set"}],"overwrite":{"units":2}},
            {"idx":1,"stageId":"bump","runtimeStageId":"bump#1",
             "trace":[{"path":"units","verb":"set"}],"overwrite":{"units":5}},
            {"idx":2,"stageId":"copy","runtimeStageId":"copy#2",
             "trace":[{"path":"copy","verb":"set","readKeys":["units"]}],
             "overwrite":{"copy":2}}
        ],
        "executionTree":[
            {"id":"copy","runtimeStageId":"copy#2",
             "stageWrites":{"units":"private-value"},
             "stageReads":{"stock":10},"undefinedReadKeys":["ask","stock"]}
        ]
    })
}

#[test]
fn positions_distinguish_earlier_views_from_overlapping_writes() {
    let mut input = record();
    for (start, end, before, during) in [
        (None, None, Some(1), vec![]),
        (Some(1), None, Some(0), vec![]),
        (Some(1), Some(2), Some(0), vec![1]),
        (Some(0), Some(2), None, vec![0, 1]),
    ] {
        let reader = &mut input["commitLog"][2];
        if let Some(n) = start {
            reader["beganAt"] = json!(n);
        }
        if let Some(n) = end {
            reader["sawUntil"] = json!(n);
        }
        let facts = parse(&input).read_sources(&["units"], 2).unwrap();
        assert!(facts.recorded);
        assert_eq!(facts.initial, InitialPresence::Present);
        assert!(facts.gaps.is_empty());
        assert_eq!((facts.before, facts.during), (before, during));
    }
}

#[test]
fn missing_payload_cannot_win_attribution_or_hide_missing_read_evidence() {
    let mut input = record();
    input["commitLog"][1]["overwrite"] = json!({});
    input["commitLog"][2]["trace"] = json!([]);
    let trace = parse(&input);
    let facts = trace.read_sources(&["units"], 2).unwrap();
    assert_eq!(facts.before, None);
    assert!(!facts.recorded);
    assert!(facts.gaps.contains(&ReadGap::CommitGap));
    assert!(facts.gaps.contains(&ReadGap::UnconfirmedRead));
    assert_eq!(trace.state_after(3).unwrap().state["units"], 2);
}

#[test]
fn retained_keys_are_evidence_not_a_value_comparison() {
    let trace = parse(&record());
    let facts = trace.unchanged_writes("units", 3).unwrap();
    assert_eq!(facts.writes.len(), 1);
    assert!(facts.gaps.is_empty());
    let write = &facts.writes[0];
    assert_eq!(write.index, 2);
    assert_eq!(write.runtime_stage_id, "copy#2");
    assert_eq!(write.stage_id, "copy");
    assert_eq!(write.read_keys, ["ask", "stock"]);
    assert!(!format!("{facts:?}").contains("private-value"));
    assert!(
        trace
            .unchanged_writes("units", 2)
            .unwrap()
            .writes
            .is_empty()
    );
}

#[test]
fn evidence_cannot_cross_a_run_boundary() {
    let mut input = record();
    input["logAddress"]["logRunId"] = json!("other");
    let trace = parse(&input);
    let facts = trace.unchanged_writes("units", 3).unwrap();
    assert!(facts.writes.is_empty());
    assert_eq!(facts.gaps.len(), 1);
    assert_eq!(facts.gaps[0].reason, WriteGapReason::ScopeMismatch);
    assert_eq!(facts.gaps[0].index, None);
}

#[test]
fn invalid_questions_do_not_escape_the_supplied_scope() {
    let trace = parse(&record());
    assert!(matches!(
        trace.read_sources(&["units"], 3),
        Err(Error::OutOfBounds { .. })
    ));
    assert_eq!(trace.read_sources(&[], 0), Err(Error::InvalidPath));
    assert!(matches!(
        trace.read_sources(&[], 3),
        Err(Error::OutOfBounds { .. })
    ));
    assert_eq!(
        trace.read_sources(&["a\u{1f}b"], 0),
        Err(Error::InvalidPath)
    );
    assert!(matches!(
        trace.unchanged_writes("units", 4),
        Err(Error::OutOfBounds { .. })
    ));
}

#[test]
fn masks_follow_enclosing_arrays_but_leave_object_siblings_alone() {
    for (items, masked) in [(json!([1, 2]), true), (json!({"0":1,"1":2}), false)] {
        let trace = parse(&json!({
            "initialState":{"items":items},
            "commitLog":[
                {"runtimeStageId":"hide","trace":[],"redactedPaths":["items\u{1f}0"]},
                {"runtimeStageId":"check","trace":[
                    {"verb":"delete","path":"other","readKeys":["items\u{1f}1"]}
                ]}
            ]
        }));
        let facts = trace.read_sources(&["items", "1"], 1).unwrap();
        assert!(facts.recorded);
        assert_eq!(facts.gaps.contains(&ReadGap::Redacted), masked);
        assert_eq!(
            trace.state_after(1).unwrap().redacted_paths,
            ["items\u{1f}0"]
        );
    }
}

#[test]
fn stage_masks_hide_observations_from_the_last_change_up_to_the_cutoff() {
    for index in [1, 2] {
        let mut input = record();
        input["commitLog"][index]["redactedPaths"] = json!(["units\u{1f}child"]);
        let trace = parse(&input);
        let facts = trace.unchanged_writes("units", 3).unwrap();
        assert!(facts.writes.is_empty());
        assert_eq!(facts.gaps[0].reason, WriteGapReason::Redacted);
        assert_eq!(facts.gaps[0].index, Some(index));
        assert!(
            trace
                .unchanged_writes("units", index)
                .unwrap()
                .gaps
                .is_empty()
        );
    }
    let mut input = record();
    input["commitLog"][0]["redactedPaths"] = json!(["units"]);
    let trace = parse(&input);
    assert_eq!(trace.unchanged_writes("units", 3).unwrap().writes.len(), 1);
}

#[test]
fn integer_stamps_survive_json_spelling_and_silent_indices_widen_sources() {
    let raw = br#"{"commitLog":[
        {"runtimeStageId":"a","idx":0.0,"trace":[{"verb":"delete","path":"x"}]},
        {"runtimeStageId":"b","trace":[{"verb":"delete","path":"x"}]},
        {"runtimeStageId":"c","idx":5e0,"beganAt":3.0,"trace":[
            {"verb":"delete","path":"y","readKeys":["x"]}]}
    ]}"#;
    let facts = Trace::from_slice(raw)
        .unwrap()
        .read_sources(&["x"], 2)
        .unwrap();
    assert_eq!(facts.initial, InitialPresence::Unknown);
    assert_eq!(facts.before, Some(0));
    assert_eq!(facts.during, [1]);
    assert!(facts.gaps.is_empty());
}

#[test]
fn stamps_cannot_make_impossible_views_look_certain() {
    let mut input = record();
    input["commitLog"][2]["beganAt"] = json!(1);
    input["commitLog"][2]["sawUntil"] = json!(0);
    let facts = parse(&input).read_sources(&["units"], 2).unwrap();
    assert_eq!(facts.gaps, [ReadGap::InvalidWindow]);
    assert_eq!(facts.before, Some(0));
    assert_eq!(facts.during, [1]);

    input["commitLog"][0]["idx"] = json!(10);
    input["commitLog"][1]["idx"] = json!(5);
    input["commitLog"][2]["idx"] = json!(6);
    input["commitLog"][2]["sawUntil"] = json!(6);
    let facts = parse(&input).read_sources(&["units"], 2).unwrap();
    assert_eq!(facts.before, None);
    assert_eq!(facts.during, [0, 1]);
    assert_eq!(facts.gaps, [ReadGap::InvalidWindow]);
}

#[test]
fn repeated_ids_cannot_attest_a_new_read_or_an_unchanged_write() {
    let mut input = record();
    input["commitLog"][1]["runtimeStageId"] = json!("copy#2");
    let trace = parse(&input);
    let facts = trace.read_sources(&["units"], 2).unwrap();
    assert_eq!(facts.before, Some(1));
    assert!(!facts.recorded);
    assert_eq!(
        facts.gaps,
        [ReadGap::Continuation, ReadGap::UnconfirmedRead]
    );
    let retained = trace.unchanged_writes("units", 3).unwrap();
    assert!(retained.writes.is_empty());
    assert_eq!(retained.gaps[0].reason, WriteGapReason::RepeatedStage);
}

#[test]
fn a_saved_notice_can_restrict_evidence_only_within_its_scope_and_interval() {
    let mut input = record();
    input["capture"] = json!({
        "scope":"log","runId":"r","logAddress":{"logRunId":"r","drillPath":[]},
        "commits":{"from":2,"to":3},
        "channels":{"writes":{"status":"partial","reasons":["redacted"]}}
    });
    let trace = parse(&input);
    let retained = trace.unchanged_writes("units", 3).unwrap();
    assert!(retained.writes.is_empty());
    assert_eq!(retained.gaps[0].reason, WriteGapReason::Redacted);
    input["capture"]["channels"]["writes"] = json!({"status":"disabled","reasons":[]});
    let trace = parse(&input);
    let retained = trace.unchanged_writes("units", 3).unwrap();
    assert_eq!(retained.gaps[0].reason, WriteGapReason::TrackingDisabled);
    for (field, replacement) in [
        ("runId", json!("another")),
        ("commits", json!({"from":0,"to":2})),
    ] {
        let mut wrong = input.clone();
        wrong["capture"][field] = replacement;
        let trace = parse(&wrong);
        assert_eq!(trace.unchanged_writes("units", 3).unwrap().writes.len(), 1);
    }
}

#[test]
fn a_claim_of_live_capture_in_saved_json_cannot_prove_no_write_occurred() {
    let mut input = record();
    input["captureWitness"] = json!({"source":"live","boundary":"completed"});
    input["executionTree"][0]["stageWrites"] = json!({});
    let trace = parse(&input);
    let result = trace.unchanged_writes("units", 3).unwrap();
    assert!(result.writes.is_empty());
    assert_eq!(result.gaps[0].reason, WriteGapReason::TrackingUnverified);
}

#[test]
fn malformed_logs_and_child_namespaces_provide_no_retained_evidence() {
    let mut input = record();
    let tree = input["executionTree"].take();
    input["executionTree"] = json!({"branches":[tree]});
    let trace = parse(&input);
    let retained = trace.unchanged_writes("units", 3).unwrap();
    assert_eq!(retained.gaps[0].reason, WriteGapReason::ChildNamespace);
    input["commitLog"][0]["stageId"] = Value::Null;
    let trace = parse(&input);
    let retained = trace.unchanged_writes("units", 3).unwrap();
    assert!(retained.writes.is_empty());
    assert_eq!(retained.gaps[0].reason, WriteGapReason::CommitGap);
    assert_eq!(retained.gaps[0].index, None);
}

#[test]
fn matching_restrictions_survive_missing_scope_and_extra_address_fields() {
    let mut input = record();
    input["capture"] = json!({
        "scope":"log","runId":"r","logAddress":{"logRunId":"r","drillPath":[]},
        "commits":{"from":2,"to":3},
        "channels":{"writes":{"status":"partial","reasons":["redacted"]}}
    });
    let mut implicit = input.clone();
    implicit["capture"].as_object_mut().unwrap().remove("scope");
    let mut extended = input.clone();
    extended["capture"]["logAddress"]["extra"] = json!("ignored");
    for same_run in [implicit, extended] {
        let trace = parse(&same_run);
        let result = trace.unchanged_writes("units", 3).unwrap();
        assert!(result.writes.is_empty());
        assert_eq!(result.gaps[0].reason, WriteGapReason::Redacted);
    }
    for (field, replacement) in [
        ("scope", json!("other")),
        ("logAddress", json!({"logRunId":"r","drillPath":["child"]})),
        ("logAddress", json!({"logRunId":"wrong","drillPath":[]})),
        ("logAddress", json!({"logRunId":"r"})),
    ] {
        let mut wrong = input.clone();
        wrong["capture"][field] = replacement;
        let trace = parse(&wrong);
        assert_eq!(trace.unchanged_writes("units", 3).unwrap().writes.len(), 1);
    }
}

#[test]
fn validate_scope_then_replay_then_stage_tree() {
    let mut input = record();
    input["executionTree"] = json!([false]);
    let issue = |input: &Value| parse(input).unchanged_writes("units", 3).unwrap().gaps[0].reason;
    assert_eq!(issue(&input), WriteGapReason::Malformed);
    for field in ["verb", "path"] {
        let mut broken = input.clone();
        broken["commitLog"][0]["trace"][0][field] = Value::Null;
        assert_eq!(issue(&broken), WriteGapReason::CommitGap);
        broken["logAddress"]["logRunId"] = json!("other");
        assert_eq!(issue(&broken), WriteGapReason::ScopeMismatch);
    }
    input["commitLog"][1]["overwrite"] = json!({});
    assert_eq!(issue(&input), WriteGapReason::CommitGap);
}
