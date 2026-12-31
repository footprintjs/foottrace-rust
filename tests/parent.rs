use foottrace::{GapReason, Trace, Verb};
use serde_json::{Value, json};

const CHILD: &str = "a\u{1f}x";

fn record(initial: Value, rows: Value, overwrite: Value, updates: Value) -> Trace {
    let input = json!({
        "initialState":initial,
        "commitLog":[{"runtimeStageId":"edit#0","trace":rows,
            "overwrite":overwrite,"updates":updates}]
    });
    Trace::from_slice(&serde_json::to_vec(&input).unwrap()).unwrap()
}

#[test]
fn later_parent_replacement_uses_the_final_tree_and_preserves_sibling_edits() {
    for verb in ["set", "append"] {
        for (parent, overwrite, expected) in [
            ("set", json!({"a":{},"b":2}), json!({"a":{},"b":2})),
            ("set", json!({"a":null,"b":2}), json!({"a":null,"b":2})),
            ("delete", json!({"b":2}), json!({"b":2})),
        ] {
            let trace = record(
                json!({"a":{"x":[3]},"b":1}),
                json!([
                    {"verb":verb,"path":CHILD,"readKeys":["b"]},
                    {"verb":"set","path":"b"},
                    {"verb":parent,"path":"a"}
                ]),
                overwrite,
                json!({}),
            );
            let snapshot = trace.state_after(1).unwrap();
            assert_eq!(snapshot.skipped, []);
            assert_eq!(snapshot.state, expected);
            let facts = trace.read_sources(&["b"], 0).unwrap();
            assert!(facts.recorded && facts.gaps.is_empty());
            let write = trace.last_writer(&["a", "x"], 1).unwrap().writer.unwrap();
            assert_eq!((write.index, write.path), (0, "a"));
        }
    }
}

#[test]
fn a_missing_child_can_still_be_direct_evidence_when_absence_did_not_change() {
    let trace = record(
        json!({"a":{}}),
        json!([{"verb":"set","path":CHILD},{"verb":"set","path":"a"}]),
        json!({"a":{}}),
        json!({}),
    );
    let write = trace.last_writer(&["a", "x"], 1).unwrap().writer.unwrap();
    assert_eq!((write.index, write.path, write.verb), (0, CHILD, Verb::Set));
}

#[test]
fn multiple_missing_levels_can_have_one_surviving_parent() {
    let trace = record(
        json!({}),
        json!([
            {"verb":"set","path":"\u{1f}a.b\u{1f}x"},
            {"verb":"set","path":"\u{1f}a.b"},
            {"verb":"set","path":""}
        ]),
        json!({"":{"kept":1}}),
        json!({}),
    );
    let snapshot = trace.state_after(1).unwrap();
    assert_eq!(snapshot.skipped, []);
    assert_eq!(snapshot.state, json!({"":{"kept":1}}));
}

#[test]
fn only_the_last_whole_write_of_an_exact_ancestor_can_supply_the_value() {
    for (child, rejected) in [(CHILD, false), ("ab\u{1f}x", true), ("a.x", true)] {
        let trace = record(
            json!({}),
            json!([{"verb":"set","path":"a"},{"verb":"set","path":child},
                {"verb":"set","path":"a"}]),
            json!({"a":{}}),
            json!({}),
        );
        let snapshot = trace.state_after(1).unwrap();
        assert_eq!(snapshot.skipped.len(), usize::from(rejected));
    }
}

#[test]
fn unrelated_or_non_replacing_rows_cannot_excuse_a_missing_payload() {
    for (child, parent, path) in [
        ("set", "set", "ab"),
        ("set", "set", "a.x"),
        ("append", "set", "a\u{1f}y"),
        ("set", "append", "a"),
        ("set", "merge", "a"),
        ("merge", "set", "a"),
        ("set", "delete", CHILD),
    ] {
        let trace = record(
            json!({"b":1}),
            json!([{"verb":"set","path":"b"},{"verb":child,"path":CHILD},
                {"verb":parent,"path":path}]),
            json!({"b":2,"a":[],"a.x":3,"ab":4}),
            json!({"a":{}}),
        );
        let snapshot = trace.state_after(1).unwrap();
        assert_eq!(snapshot.state, json!({"b":1}));
        assert_eq!(
            snapshot.skipped[0].reason,
            GapReason::MissingPayload { row: 1 }
        );
    }
}

#[test]
fn a_damaged_parent_or_reversed_order_keeps_the_original_row_position() {
    for (first, second, overwrite) in [
        (CHILD, "a", json!({})),
        ("a", CHILD, json!({"a":{}})),
    ] {
        let trace = record(
            json!({"a":1}),
            json!([{"verb":"set","path":first},{"verb":"set","path":second}]),
            overwrite,
            json!({}),
        );
        let snapshot = trace.state_after(1).unwrap();
        assert_eq!(snapshot.state, json!({"a":1}));
        assert_eq!(
            snapshot.skipped[0].reason,
            GapReason::MissingPayload { row: 1 }
        );
    }
}

#[test]
fn an_independent_sparse_edit_still_rolls_back_the_whole_commit() {
    let initial = json!({"a":{"x":1},"list":[]});
    let trace = record(
        initial.clone(),
        json!([{"verb":"set","path":CHILD},{"verb":"set","path":"a"},
            {"verb":"set","path":"list\u{1f}1"}]),
        json!({"a":{},"list":{"1":9}}),
        json!({}),
    );
    let snapshot = trace.state_after(1).unwrap();
    assert_eq!(snapshot.state, initial);
    assert_eq!(snapshot.skipped[0].reason, GapReason::InvalidPath { row: 2 });
}

#[test]
fn parent_replacing_a_tail_with_a_scalar_supplies_the_only_surviving_value() {
    let trace = record(
        json!({"a":{"x":[1,2]}}),
        json!([{"verb":"append","path":CHILD},{"verb":"set","path":"a"}]),
        json!({"a":{"x":5}}),
        json!({}),
    );
    let snapshot = trace.state_after(1).unwrap();
    assert_eq!(snapshot.skipped, []);
    assert_eq!(snapshot.state, json!({"a":{"x":5}}));
    let write = trace.last_writer(&["a", "x"], 1).unwrap().writer.unwrap();
    assert_eq!((write.path, write.verb), ("a", Verb::Set));
}
