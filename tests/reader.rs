use foottrace::{Basis, Error, GapReason, Trace, Verb};
use serde_json::{Value, json};

fn read(record: Value) -> Trace {
    Trace::from_slice(&serde_json::to_vec(&record).unwrap()).unwrap()
}

fn log(bundles: Value) -> Trace {
    read(json!({"commitLog": bundles}))
}

fn set(stage: &str, path: &str, payload: Value) -> Value {
    json!({"runtimeStageId":stage,"trace":[{"verb":"set","path":path}],"overwrite":payload})
}

#[test]
fn reject_lossy_and_ambiguous_inputs() {
    for raw in [
        r#"{"commitLog":[],"commitLog":[]}"#,
        r#"{"commitLog":[],"extra":[{"k":1,"\u006b":2}]}"#,
        r#"{"commitLog":[],"extra":{"\ud83d\ude03":1,"😃":2}}"#,
        r#"{"commitLog":[{"trace":[],"trace":[]}]}"#,
    ] {
        assert_eq!(
            Trace::from_slice(raw.as_bytes()).unwrap_err(),
            Error::DuplicateKey
        );
    }
    for raw in [
        r#"{"commitLog":[}"#,
        r#"{"commitLog":[],}"#,
        r#"{"commitLog":[1,]}"#,
        r#"{"commitLog":[1 2]}"#,
        r#"{"commitLog":[] "extra":1}"#,
        r#"{"commitLog":[],"n":01}"#,
        r#"{"commitLog":[],"n":1e}"#,
        r#"{"commitLog":[],"n":1e500}"#,
        r#"{"commitLog":[],"n":false0}"#,
        r#"{"commitLog":[],"n" 2}"#,
        r#"{"commitLog":[],"n":{123:1}}"#,
        r#"{"commitLog":[]}false"#,
        r#"{"commitLog":[],"x":"\ud800"}"#,
        r#"{"initialState":null,"commitLog":[]}"#,
        r#"{"commitLog":[],"n":9007199254740992}"#,
        r#"{"commitLog":[],"n":-9007199254740992}"#,
        r#"{"commitLog":{}}"#,
        r#"{}"#,
        r#"null"#,
    ] {
        assert!(Trace::from_slice(raw.as_bytes()).is_err());
    }
    assert!(Trace::from_slice(b"\xff").is_err());
}

#[test]
fn keys_keep_their_spelling_and_scope() {
    let input = r#"{"initialState":{"é":1,"e\u0301":2,"nested":{"é":3}},"commitLog":[]}"#;
    let trace = Trace::from_slice(input.as_bytes()).unwrap();
    let point = trace.state_after(0).unwrap();
    assert_eq!(point.state["é"], 1);
    assert_eq!(point.state["e\u{301}"], 2);
    assert_eq!(point.state["nested"]["é"], 3);
}

#[test]
fn count_includes_empty_stops_and_keeps_snapshots_independent() {
    let trace = log(json!([
        set("right#2","a",json!({"a":null})),
        {"runtimeStageId":"right#2","trace":[],"phase":"repeat"},
        set("left#1","a",json!({"a":-1}))
    ]));
    assert_eq!(trace.commit_count(), 3);
    assert_eq!(trace.state_after(0).unwrap().basis, Basis::LogOnly);
    let mut first = trace.state_after(1).unwrap();
    assert_eq!(first.state.get("a"), Some(&Value::Null));
    assert_eq!(trace.state_after(2).unwrap(), first);
    assert_eq!(trace.state_after(3).unwrap().state["a"], -1);
    first.state["a"] = json!(3);
    assert_eq!(trace.state_after(1).unwrap().state["a"], Value::Null);
    assert!(trace.state_after(4).is_err());
    assert!(trace.last_writer(&["a"], usize::MAX).is_err());
    assert!(trace.last_writer(&[], 2).is_err());
    assert!(trace.last_writer(&["a\u{1f}b"], 2).is_err());
    let last = trace.last_writer(&["a"], 3).unwrap().writer.unwrap();
    assert_eq!((last.runtime_stage_id, last.index), ("left#1", 2));
    assert_eq!(last.verb, Verb::Set);
}

#[test]
fn payloads_distinguish_merging_from_appending() {
    let trace = read(json!({
        "initialState":{"parent":{"list":[0,1,{"a":1}],"keep":true},"tail":[1]},
        "commitLog":[{"runtimeStageId":"change#0",
            "trace":[{"verb":"merge","path":"parent"},{"verb":"append","path":"tail"}],
            "updates":{"parent":{"list":[-0.0,1.0,2,2,{"a":1},[3],[3]],"x":null}},
            "overwrite":{"tail":[1,1]}}]
    }));
    let answer = trace.state_after(1).unwrap();
    assert_eq!(answer.basis, Basis::InitialAndLog);
    assert_eq!(
        answer.state,
        json!({"parent":{"list":[0,1,{"a":1},2,{"a":1},[3],[3]],"keep":true,"x":null},
               "tail":[1,1,1]})
    );
    assert!(
        trace
            .last_writer(&["parent", "keep"], 1)
            .unwrap()
            .writer
            .is_none()
    );
}

#[test]
fn a_bad_row_discards_its_siblings_and_interrupts_attribution() {
    let trace = log(json!([
        set("seed#0","a",json!({"a":1})),
        {"runtimeStageId":"broken#1",
         "trace":[{"path":"a","verb":"set"},{"path":"b","verb":"set"}],
         "overwrite":{"a":42}},
        set("other#2","sibling",json!({"sibling":true})),
        set("repair#3","a",json!({"a":9}))
    ]));
    let point = trace.state_after(3).unwrap();
    assert_eq!(point.state, json!({"a":1,"sibling":true}));
    assert_eq!(point.skipped.len(), 1);
    assert_eq!(point.skipped[0].index, 1);
    assert_eq!(
        point.skipped[0].reason,
        GapReason::MissingPayload { row: 1 }
    );
    let uncertain = trace.last_writer(&["a"], 3).unwrap();
    assert_eq!(uncertain.skipped, point.skipped);
    assert!(uncertain.writer.is_none());
    assert_eq!(
        trace.last_writer(&["a"], 4).unwrap().writer.unwrap().index,
        3
    );
}

#[test]
fn malformed_envelopes_and_traces_are_gaps() {
    let trace = log(json!([
        null, [], {}, {"runtimeStageId":"s","trace":null},
        {"runtimeStageId":"s","trace":[],"updates":[]},
        {"runtimeStageId":"s","trace":[{"path":"a","verb":"other"}]},
        {"runtimeStageId":"s","trace":[{"path":3,"verb":"delete"}]},
        {"runtimeStageId":"s","trace":[],"redactedPaths":[42]},
        {"runtimeStageId":"s","trace":[{"path":"a","verb":"append"}],"overwrite":{"a":3}},
        set("done#9","",json!({"":true}))
    ]));
    let point = trace.state_after(10).unwrap();
    assert_eq!(point.skipped.len(), 9);
    assert_eq!(point.state, json!({"":true}));
    assert_eq!(
        trace.last_writer(&[""], 10).unwrap().writer.unwrap().index,
        9
    );
}

#[test]
fn distinguish_literal_dots_and_parent_writes() {
    let trace = log(json!([
        set("flat#0","a.b",json!({"a.b":1})),
        set("deep#1","a\u{1f}b",json!({"a":{"b":2}})),
        {"runtimeStageId":"sibling#2","trace":[{"path":"a","verb":"merge"}],
         "updates":{"a":{"c":true}}},
        set("replace#3","a",json!({"a":{"b":3}})),
        {"runtimeStageId":"drop#4","trace":[{"path":"a","verb":"delete"}]},
        {"runtimeStageId":"drop#5","trace":[{"path":"a\u{1f}b","verb":"delete"}]}
    ]));
    let who = |keys: &[&str], n| trace.last_writer(keys, n).unwrap().writer.unwrap().index;
    assert_eq!(who(&["a.b"], 5), 0);
    assert_eq!(who(&["a", "b"], 3), 1);
    assert_eq!(who(&["a"], 2), 1);
    assert_eq!(who(&["a", "b"], 4), 3);
    assert_eq!(who(&["a", "b"], 5), 4);
    assert_eq!(trace.state_after(6).unwrap().state, json!({"a.b":1}));
}

#[test]
fn masks_survive_plain_payloads_and_keep_safe_siblings() {
    let raw = json!({"commitLog":[
        {"runtimeStageId":"save#0","trace":[{"verb":"set","path":"user"}],
         "overwrite":{"user":{"id":12345,"ok":true}},"redactedPaths":["user\u{1f}id"]},
        {"runtimeStageId":"tail#1","trace":[{"verb":"append","path":"list"}],
         "overwrite":{"list":"REDACTED"},"redactedPaths":["list"]},
        set("replace#2","user",json!({"user":{"id":0}})),
        set("text#3","literal",json!({"literal":"REDACTED"}))
    ]});
    let trace = read(raw);
    let hidden = trace.state_after(2).unwrap();
    assert_eq!(
        hidden.state,
        json!({"user":{"id":"REDACTED","ok":true},"list":"REDACTED"})
    );
    assert!(!format!("{trace:?}").contains("12345"));
    let later = trace.state_after(4).unwrap();
    assert_eq!(later.state["user"]["id"], 0);
    assert_eq!(later.redacted_paths, ["user\u{1f}id", "list"]);
    assert_eq!(
        trace.last_writer(&["list"], 2).unwrap().redacted_paths,
        hidden.redacted_paths
    );
}

#[test]
fn merge_handles_empty_arrays_absent_targets_and_numeric_fields() {
    let trace = read(json!({
        "initialState":{"clear":[1],"union":[1,1],"data":[{"x":1},2]},
        "commitLog":[{"runtimeStageId":"patch#0",
            "trace":[{"verb":"merge","path":"clear"},{"verb":"merge","path":"union"},
                     {"verb":"merge","path":"new"},{"verb":"merge","path":"data"}],
            "updates":{"clear":[],"union":[2,2],"new":[1,1],"data":{"0":{"y":2}}}}]
    }));
    let answer = trace.state_after(1).unwrap();
    assert_eq!(
        answer.state,
        json!({"clear":[],"union":[1,2],"new":[1,1],"data":{"0":{"x":1,"y":2},"1":2}})
    );
}

#[test]
fn mask_hides_scalars_or_arrays_under_an_inconsistent_path() {
    let trace = log(json!([{
        "runtimeStageId":"mask#0",
        "trace":[{"verb":"set","path":"users"},{"verb":"set","path":"plain"}],
        "overwrite":{"users":[{"value":123}],"plain":456},
        "redactedPaths":["users\u{1f}value","plain\u{1f}child"]
    }]));
    let point = trace.state_after(1).unwrap();
    assert_eq!(point.state, json!({"users":"REDACTED","plain":"REDACTED"}));
}

#[test]
fn numeric_range_and_depth_are_bounded() {
    let trace = read(json!({"commitLog":[],"initialState":{"x":0.25,"max":9007199254740991i64}}));
    assert_eq!(trace.state_after(0).unwrap().state["x"], 0.25);
    let deep = format!(
        r#"{{"commitLog":[],"extra":{}0{}}}"#,
        "[".repeat(120),
        "]".repeat(120)
    );
    assert_eq!(
        Trace::from_slice(deep.as_bytes()).unwrap_err(),
        Error::TooDeep
    );
}

#[test]
fn boundary_ancestor_writes_compare_whole_commits() {
    let trace = log(json!([
        set("seed","p",json!({"p":{"x":1}})),
        set("same","p",json!({"p":{"x":1,"y":2}})),
        {"runtimeStageId":"merge","trace":[{"path":"p","verb":"merge"}],"updates":{"p":{"x":1}}},
        {"runtimeStageId":"restore","trace":[{"path":"p","verb":"delete"},{"path":"p","verb":"set"}],"overwrite":{"p":{"x":1}}},
        set("direct","p\u{1f}x",json!({"p":{"x":1}})),
        set("remove","p",json!({"p":{}})),
        set("restore-null","p",json!({"p":{"x":null}}))
    ]));
    for (i, expected) in [0, 0, 0, 0, 4, 5, 6].into_iter().enumerate() {
        let answer = trace.last_writer(&["p", "x"], i + 1).unwrap();
        assert_eq!(answer.writer.unwrap().index, expected);
    }
}

#[test]
fn boundary_underflow_is_not_zero() {
    for literal in ["1e-500", "-3.1E-900", &format!("0.{}1", "0".repeat(345))] {
        let input = format!(r#"{{"commitLog":[],"n":{literal}}}"#);
        assert_eq!(
            Trace::from_slice(input.as_bytes()).unwrap_err(),
            Error::NumberOutOfRange
        );
    }
    Trace::from_slice(br#"{"commitLog":[],"zero":[0e-500,-0.0,1e-323],"s":"a \" 1e-500"}"#)
        .unwrap();
}

#[test]
fn boundary_parent_mask_covers_appended_payload() {
    let trace = log(json!([{"runtimeStageId":"hide",
        "trace":[{"path":"p\u{1f}x","verb":"append"}],
        "overwrite":{"p":{"x":"REDACTED"}},"redactedPaths":["p","p\u{1f}x"]}]));
    let point = trace.state_after(1).unwrap();
    assert!(point.skipped.is_empty());
    assert_eq!(point.state, json!({"p":"REDACTED"}));
    let parent = log(json!([{"runtimeStageId":"hide",
        "trace":[{"path":"p\u{1f}x","verb":"append"}],
        "overwrite":{"p":{"x":"masked"}},"redactedPaths":["p"]}]));
    assert_eq!(
        parent.state_after(1).unwrap().state,
        json!({"p":"REDACTED"})
    );
}

#[test]
fn merge_arrays_match_the_record_reader() {
    // Five one-commit records checked against Foottrace 4.6.3.
    for (initial, patch, expected) in [
        (json!({}), json!([1, 1, 2]), json!([1, 1, 2])),
        (json!({"a":[0,0]}), json!([1, 1, 2]), json!([0, 1, 2])),
        (json!({"a":[1,2]}), json!([]), json!([])),
        (
            json!({"a":[1,2]}),
            json!({"extra":3}),
            json!({"0":1,"1":2,"extra":3}),
        ),
        (
            json!({"a":{"x":1}}),
            json!({"extra":3}),
            json!({"x":1,"extra":3}),
        ),
    ] {
        let trace = read(json!({"initialState":initial,"commitLog":[{
            "runtimeStageId":"stage#0","trace":[{"path":"a","verb":"merge"}],"updates":{"a":patch}
        }]}));
        let point = trace.state_after(1).unwrap();
        assert!(point.skipped.is_empty());
        assert_eq!(point.state, json!({"a":expected}));
    }
}

#[test]
fn writer_depends_only_on_visible_changes() {
    for mask in ["p", "p\u{1f}x"] {
        for hidden in [1, 2] {
            let trace = log(json!([
                set("seed","p",json!({"p":{"x":1}})),
                {"runtimeStageId":"hide","trace":[{"path":"p","verb":"set"}],
                    "overwrite":{"p":{"x":hidden}},"redactedPaths":[mask]},
                {"runtimeStageId":"repeat","trace":[{"path":"p","verb":"set"}],
                    "overwrite":{"p":{"x":3}},"redactedPaths":[mask]}
            ]));
            for count in [2, 3] {
                let answer = trace.last_writer(&["p", "x"], count).unwrap();
                assert_eq!(
                    answer.writer.unwrap().index,
                    1,
                    "mask={mask:?}, count={count}"
                );
            }
        }
    }
}

#[test]
fn numbers_are_never_reinterpreted_as_objects() {
    let source=br#"{"initialState":{"ratio":1.25,"literal":{"$serde_json::private::Number":"1.25"}},"commitLog":[]}"#;
    let snapshot = Trace::from_slice(source).unwrap().state_after(0).unwrap();
    assert_eq!(snapshot.state["ratio"].as_f64(), Some(1.25));
    assert_eq!(
        snapshot.state["literal"]["$serde_json::private::Number"],
        "1.25"
    );
}

#[test]
fn overlap_always_hides_the_subtree() {
    for masks in [json!(["p", "p\u{1f}x"]), json!(["p\u{1f}x", "p"])] {
        for value in [json!({}), json!({"x":"REDACTED"}), json!({"x":1})] {
            let trace = log(json!([
                set("seed","p",json!({"p":{"x":"REDACTED"}})),
                {"runtimeStageId":"hide","trace":[{"path":"p","verb":"set"},{"path":"p","verb":"merge"}],
                 "overwrite":{"p":value},"updates":{"p":{"x":1}},"redactedPaths":masks}
            ]));
            assert_eq!(trace.state_after(2).unwrap().state, json!({"p":"REDACTED"}));
            let writer = trace.last_writer(&["p", "x"], 2).unwrap().writer.unwrap();
            assert_eq!((writer.index, writer.verb), (1, Verb::Set));
        }
    }
}

#[test]
fn dense_indices_and_unrepresentable_holes() {
    let trace = log(json!([
        set("numbers","a",json!({"a":[1,2]})),
        set("update","a\u{1f}1",json!({"a":{"1":3}})),
        set("extend","a\u{1f}2",json!({"a":[0,0,4]})),
        {"runtimeStageId":"skip","trace":[{"path":"n","verb":"set"},{"path":"a\u{1f}0","verb":"delete"}],"overwrite":{"n":1}},
        set("sparse","a\u{1f}8",json!({"a":{"8":4}})),
        set("named","a\u{1f}other",json!({"a":{"other":42}})),
        set("nested","b",json!({"b":[{"item":[3]}]})),
        {"runtimeStageId":"extend-inner","trace":[{"path":"b\u{1f}0\u{1f}item","verb":"append"}],"overwrite":{"b":{"0":{"item":[7]}}}}
    ]));
    assert_eq!(trace.state_after(2).unwrap().state, json!({"a":[1,3]}));
    assert_eq!(
        trace
            .last_writer(&["a", "1"], 1)
            .unwrap()
            .writer
            .unwrap()
            .index,
        0
    );
    assert_eq!(
        trace
            .last_writer(&["a", "1"], 2)
            .unwrap()
            .writer
            .unwrap()
            .index,
        1
    );
    let end = trace.state_after(8).unwrap();
    assert_eq!(end.state, json!({"a":[1,3,4],"b":[{"item":[3,7]}]}));
    assert_eq!(
        end.skipped.iter().map(|g| g.index).collect::<Vec<_>>(),
        vec![3, 4, 5]
    );
    assert!(trace.last_writer(&["a", "1"], 8).unwrap().writer.is_none());
}

#[test]
fn array_positions_must_fit_a_native_signed_offset() {
    // A representable absent element makes deletion a no-op. An offset
    // that cannot address a collection is an invalid path on both platforms.
    let trace = log(json!([
        set("list","a",json!({"a":[1]})),
        {"runtimeStageId":"absent","trace":[{"path":"a\u{1f}2","verb":"delete"}]},
        {"runtimeStageId":"impossible","trace":[{"path":"a\u{1f}9223372036854775808","verb":"delete"}]}
    ]));
    let point = trace.state_after(3).unwrap();
    assert_eq!(point.state, json!({"a":[1]}));
    assert_eq!(
        point
            .skipped
            .iter()
            .map(|gap| gap.index)
            .collect::<Vec<_>>(),
        vec![2]
    );
}
