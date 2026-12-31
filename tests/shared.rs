use foottrace::{Basis, Trace};
use serde_json::Value;
use std::collections::BTreeSet;

fn number(v: &Value) -> usize {
    usize::try_from(v.as_u64().unwrap()).unwrap()
}

/// Identical saved records, prefixes and writer queries in the Rust and Swift packages.
#[test]
fn shared_record_replay() {
    let rows: Vec<Value> = serde_json::from_slice(include_bytes!("data/shared.json")).unwrap();
    let mut ids = BTreeSet::new();
    let mut charts = BTreeSet::new();
    let (mut counts, mut checks, mut queries) = ([0; 5], [0; 5], 0);
    for row in &rows {
        let id = row["id"].as_str().unwrap();
        assert!(ids.insert(id), "repeated case {id}");
        let group = match id.split('/').next().unwrap() {
            "core" => {
                charts.insert(id.rsplit_once('/').unwrap().0);
                0
            }
            "optional" => 1,
            "companion" => 2,
            "edge" => 3,
            "order" => 4,
            _ => panic!("unknown case {id}"),
        };
        counts[group] += 1;
        let raw = row["record"].as_str().unwrap().as_bytes();
        let trace = Trace::from_slice(raw).unwrap_or_else(|e| panic!("{id}: {e:?}"));
        let n = number(&row["count"]);
        assert_eq!(trace.commit_count(), n, "{id}");
        assert!(trace.state_after(n + 1).is_err(), "{id}");
        let points = row["points"].as_array().unwrap();
        assert_eq!(points.len(), if group == 3 { 1 } else { n + 1 }, "{id}");

        // Reverse order catches implementations that reuse a later state at an earlier stop.
        for (slot, point) in points.iter().enumerate().rev() {
            let after = number(&point["after"]);
            assert_eq!(after, if group == 3 { n } else { slot });
            let view = trace.state_after(after).unwrap();
            let basis = match row["basis"].as_str().unwrap() {
                "initial+log" => Basis::InitialAndLog,
                "log-only" => Basis::LogOnly,
                _ => panic!("unexpected basis"),
            };
            assert_eq!(view.basis, basis, "{id} at {after}");
            assert_eq!(view.state, point["state"], "{id} at {after}");
            assert_eq!(
                view.skipped.iter().map(|g| g.index).collect::<Vec<_>>(),
                row["gaps"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(number)
                    .collect::<Vec<_>>(),
                "{id} at {after}"
            );
            assert_eq!(
                &serde_json::to_value(view.redacted_paths).unwrap(),
                &row["redacted"],
                "{id} at {after}"
            );
            checks[group] += 1;
        }
        for q in row["queries"].as_array().unwrap() {
            let path = q["path"]
                .as_array()
                .unwrap()
                .iter()
                .map(|k| k.as_str().unwrap())
                .collect::<Vec<_>>();
            let answer = trace.last_writer(&path, number(&q["after"])).unwrap();
            assert!(answer.skipped.is_empty(), "{id}");
            assert_eq!(
                answer.writer.map(|w| w.runtime_stage_id),
                q["writer"].as_str(),
                "{id}: {q}"
            );
            queries += 1;
        }
    }
    assert_eq!(charts.len(), 36);
    assert_eq!(counts, [40, 71, 91, 17, 6]);
    assert_eq!(checks, [168, 289, 379, 17, 42]);
    assert_eq!(queries, 40);
    println!("Verified 36 chart comparisons, 895 state checks and 40 writer queries");
}
