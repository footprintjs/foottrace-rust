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
