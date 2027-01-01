use foottrace::{Trace, Verb};
use serde_json::{Value, json};

fn record(log: Value) -> Trace {
    let data = json!({"initialState":{"x":2,"list":[7,8]},"commitLog":log});
    Trace::from_slice(&serde_json::to_vec(&data).unwrap()).unwrap()
}

fn clear() -> Value {
    json!({"runtimeStageId":"clear","trace":[
        {"path":"x","verb":"set","cleared":true},
        {"path":"list\u{1f}0","verb":"set","cleared":true},
        {"path":"total","verb":"set"}],"overwrite":{"list":[null],"total":1}})
}

#[test]
fn clears_preserve_other_writes_and_list_positions() {
    let trace = record(json!([clear()]));
    let snapshot = trace.state_after(1).unwrap();
    assert!(snapshot.skipped.is_empty());
    assert_eq!(snapshot.state, json!({"list":[null,8],"total":1}));
    assert_eq!(
        trace.last_writer(&["x"], 1).unwrap().writer.unwrap().verb,
        Verb::Set
    );
}

#[test]
fn missing_or_conflicting_evidence_refuses_the_whole_step() {
    let mut missing = clear();
    missing["trace"][0]
        .as_object_mut()
        .unwrap()
        .remove("cleared");
    let mut conflict = clear();
    conflict["overwrite"]["x"] = Value::Null;
    for bad in [missing, conflict] {
        let trace = record(json!([bad]));
        let state = trace.state_after(1).unwrap();
        assert_eq!(state.skipped.len(), 1);
        assert_eq!(state.state, json!({"x":2,"list":[7,8]}));
        assert!(trace.last_writer(&["total"], 1).unwrap().writer.is_none());
    }
}

#[test]
fn a_later_mask_sees_a_clear_but_does_not_revive_a_delete() {
    let mask = json!({"runtimeStageId":"mask","trace":[],"redactedPaths":["x\u{1f}child"]});
    let delete = json!({"runtimeStageId":"delete","trace":[{"path":"x","verb":"delete"}]});
    let trace = record(json!([clear(), mask]));
    assert_eq!(trace.state_after(2).unwrap().state["x"], "REDACTED");
    let trace = record(json!([clear(), delete, mask]));
    assert!(trace.state_after(3).unwrap().state.get("x").is_none());
}
#[test]
fn a_cleared_position_is_distinct_from_null_until_the_snapshot() {
    let log = json!([clear(), {"runtimeStageId":"union","trace":[{"path":"list","verb":"merge"}],
        "updates":{"list":[null,9]}}, {"runtimeStageId":"replace","trace":[{"path":"list","verb":"set"}],
        "overwrite":{"list":[null,9]}}]);
    let trace = record(log);
    assert_eq!(
        trace.state_after(2).unwrap().state["list"],
        json!([null, 8, null, 9])
    );
    assert_eq!(
        trace
            .last_writer(&["list", "0"], 3)
            .unwrap()
            .writer
            .unwrap()
            .index,
        2
    );
    assert_eq!(
        trace.state_after(1).unwrap().state,
        json!({"list":[null,8],"total":1})
    );
}

#[test]
fn restoring_the_shared_operand_also_repairs_superseded_rows() {
    let trace = record(json!([
        {"runtimeStageId":"save","trace":[{"path":"box\u{1f}x","verb":"set","cleared":true},
            {"path":"box","verb":"set"}],"overwrite":{"box":{"y":2}}},
        {"runtimeStageId":"update","trace":[{"path":"box","verb":"merge"}],
            "updates":{"box":{"y":3}},"redactedPaths":["box\u{1f}x"]}
    ]));
    assert_eq!(trace.state_after(1).unwrap().state["box"], json!({"y":2}));
    assert_eq!(
        trace.state_after(2).unwrap().state["box"],
        json!({"x":"REDACTED","y":3})
    );
    assert_eq!(
        trace
            .last_writer(&["box", "x"], 2)
            .unwrap()
            .writer
            .unwrap()
            .index,
        1
    );
}

#[test]
fn a_number_cannot_impersonate_a_cleared_slot() {
    let invalid = br#"{"initialState":{"x":-9223372036854775808},"commitLog":[]}"#;
    assert!(matches!(
        Trace::from_slice(invalid),
        Err(foottrace::Error::NumberOutOfRange)
    ));
    let trace = record(
        json!([clear(),{"runtimeStageId":"limit","trace":[{"path":"n","verb":"set"}],
        "overwrite":{"n":-9007199254740991i64}}]),
    );
    assert_eq!(
        trace.state_after(2).unwrap().state["n"],
        json!(-9007199254740991i64)
    );
}
