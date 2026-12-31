use foottrace::{GapReason, Trace, Verb};
use serde_json::{Value, json};

const CHILD: &str = "c\u{1f}y";

fn record(initial: Value, rows: Value, overwrite: Value, updates: Value) -> Trace {
    let input = json!({
        "initialState":initial,
        "commitLog":[{"runtimeStageId":"edit#0","trace":rows,
            "overwrite":overwrite,"updates":updates}]
    });
    Trace::from_slice(&serde_json::to_vec(&input).unwrap()).unwrap()
}

fn merges(initial: Value, child: &str, delta: Value) -> Trace {
    record(
        json!({"c":initial,"b":0}),
        json!([
            {"verb":"merge","path":child,"readKeys":["b"]},
            {"verb":"merge","path":"c"},
            {"verb":"set","path":"b"}
        ]),
        json!({"b":2}),
        json!({"c":delta}),
    )
}

#[test]
fn full_mode_parent_merge_replaces_a_child_and_keeps_other_writes() {
    for delta in [json!([1]), json!([]), json!(null), json!(false), json!(9)] {
        let trace = merges(json!({"y":{}}), CHILD, delta.clone());
        let snapshot = trace.state_after(1).unwrap();
        assert_eq!(snapshot.skipped, []);
        assert_eq!(snapshot.state, json!({"c":delta,"b":2}));
        let facts = trace.read_sources(&["b"], 0).unwrap();
        assert!(facts.recorded && facts.gaps.is_empty());
    }
}

#[test]
fn a_replaced_child_still_counts_as_a_recorded_write() {
    let trace = merges(json!({}), CHILD, json!([1]));
    let writer = trace.last_writer(&["c", "y"], 1).unwrap().writer.unwrap();
    assert_eq!((writer.path, writer.verb), (CHILD, Verb::Merge));
}

#[test]
fn a_parent_can_replace_a_branch_deeper_in_its_delta() {
    let trace = merges(
        json!({"keep":1,"y":{"x":1}}),
        "c\u{1f}y\u{1f}x",
        json!({"y":null}),
    );
    let snapshot = trace.state_after(1).unwrap();
    assert_eq!(snapshot.skipped, []);
    assert_eq!(snapshot.state, json!({"c":{"keep":1,"y":null},"b":2}));
}

#[test]
fn union_can_retain_an_index_but_an_empty_list_clears_it() {
    let child = "c\u{1f}1";
    let initial = json!([10, 20]);
    let union = merges(initial.clone(), child, json!([7]));
    let snapshot = union.state_after(1).unwrap();
    assert_eq!(snapshot.state, json!({"c":initial,"b":0}));
    assert_eq!(
        snapshot.skipped[0].reason,
        GapReason::MissingPayload { row: 0 }
    );

    let cleared = merges(initial.clone(), child, json!([]));
    let snapshot = cleared.state_after(1).unwrap();
    assert_eq!(snapshot.skipped, []);
    assert_eq!(snapshot.state, json!({"c":[],"b":2}));

    // When the child's operand exists, apply it before the array union.
    let retained = merges(initial, "c\u{1f}0", json!([7]));
    let snapshot = retained.state_after(1).unwrap();
    assert_eq!(snapshot.skipped, []);
    assert_eq!(snapshot.state, json!({"c":[7,20],"b":2}));
}

#[test]
fn an_absent_delta_needs_a_later_replacing_merge_on_a_strict_ancestor() {
    let initial = json!({"c":{"y":3},"b":0});
    for (other, updates, first) in [
        ("c", json!({"c":{}}), false),
        ("c", json!({"c":[1]}), true),
        ("c", json!({}), false),
        ("cc", json!({"c":[1],"cc":0}), false),
        ("c.y", json!({"c":[1],"c.y":0}), false),
    ] {
        let mut rows = json!([
            {"verb":"set","path":"b"},
            {"verb":"merge","path":CHILD},
            {"verb":"merge","path":other}
        ]);
        if first {
            rows.as_array_mut().unwrap().swap(1, 2);
        }
        let trace = record(initial.clone(), rows, json!({"b":2}), updates);
        let snapshot = trace.state_after(1).unwrap();
        assert_eq!(snapshot.state, initial);
        assert_eq!(
            snapshot.skipped[0].reason,
            GapReason::MissingPayload {
                row: if first { 2 } else { 1 }
            }
        );
    }
}

#[test]
fn a_named_list_property_or_non_list_tail_cancels_all_writes_at_the_original_row() {
    let initial = json!({"list":[],"c":{"y":1},"b":0});
    for (verb, path, data, reason) in [
        (
            "set",
            "list\u{1f}01",
            json!({"01":9}),
            GapReason::InvalidPath { row: 3 },
        ),
        (
            "set",
            "list\u{1f}note",
            json!({"note":9}),
            GapReason::InvalidPath { row: 3 },
        ),
        (
            "append",
            "list",
            json!(7),
            GapReason::InvalidAppend { row: 3 },
        ),
    ] {
        let trace = record(
            initial.clone(),
            json!([
                {"verb":"merge","path":CHILD},
                {"verb":"merge","path":"c"},
                {"verb":"set","path":"b"},
                {"verb":verb,"path":path}
            ]),
            json!({"list":data,"b":2}),
            json!({"c":[1]}),
        );
        let snapshot = trace.state_after(1).unwrap();
        assert_eq!(snapshot.skipped[0].reason, reason);
        assert_eq!(snapshot.state, initial);
    }
}
