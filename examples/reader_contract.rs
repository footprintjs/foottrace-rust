//! Development adapter for the language-independent saved reader cases.
use foottrace::{Basis, Error, InitialPresence, ReadGap, Trace, WriteGapReason};
use serde_json::{Value, json};
use std::io;
use std::process::ExitCode;

fn read_gap(reason: ReadGap) -> &'static str {
    match reason {
        ReadGap::CommitGap => "commit-gap",
        ReadGap::Continuation => "continuation",
        ReadGap::InvalidWindow => "invalid-window",
        ReadGap::Redacted => "redacted",
        ReadGap::UnconfirmedRead => "unconfirmed-read",
        _ => unreachable!("unknown read limitation"),
    }
}

fn write_gap(reason: WriteGapReason) -> &'static str {
    match reason {
        WriteGapReason::AmbiguousKey => "ambiguous-key",
        WriteGapReason::ChildNamespace => "child-namespace",
        WriteGapReason::CommitGap => "commit-gap",
        WriteGapReason::Malformed => "malformed",
        WriteGapReason::Redacted => "redacted",
        WriteGapReason::RepeatedStage => "repeated-stage",
        WriteGapReason::ScopeMismatch => "scope-mismatch",
        WriteGapReason::TrackingDisabled => "tracking-disabled",
        WriteGapReason::TrackingUnverified => "tracking-unverified",
        WriteGapReason::WriteBagMissing => "write-bag-missing",
        _ => unreachable!("unknown write limitation"),
    }
}

fn error(problem: Error) -> &'static str {
    match problem {
        Error::InvalidPath => "invalid-path",
        Error::OutOfBounds { .. } => "out-of-bounds",
        _ => "invalid-record",
    }
}

fn position(value: &Value) -> Result<usize, &'static str> {
    let number = value.as_f64().ok_or("out-of-bounds")?;
    if number < 0.0 || number.fract() != 0.0 || number >= usize::MAX as f64 {
        return Err("out-of-bounds");
    }
    Ok(number as usize)
}

fn path(value: &Value) -> Result<Vec<&str>, &'static str> {
    value
        .as_array()
        .ok_or("invalid-path")?
        .iter()
        .map(|part| part.as_str().ok_or("invalid-path"))
        .collect()
}

fn answer(input: &Value) -> Result<Value, &'static str> {
    let record = input["record"].as_str().ok_or("invalid-record")?;
    let trace = Trace::from_slice(record.as_bytes()).map_err(error)?;
    let question = &input["question"];
    match question["kind"].as_str() {
        Some("readSources") => {
            let facts = trace
                .read_sources(&path(&question["path"])?, position(&question["at"])?)
                .map_err(error)?;
            let initial = match facts.initial {
                InitialPresence::Present => "present",
                InitialPresence::Absent => "absent",
                InitialPresence::Unknown => "unknown",
            };
            let mut gaps: Vec<_> = facts.gaps.into_iter().map(read_gap).collect();
            gaps.sort_unstable();
            Ok(json!({
                "before":facts.before, "during":facts.during,
                "initial":initial, "recorded":facts.recorded, "gaps":gaps
            }))
        }
        Some("unchangedWrites") => {
            let key = question["key"].as_str().ok_or("invalid-path")?;
            let facts = trace
                .unchanged_writes(key, position(&question["before"])?)
                .map_err(error)?;
            let writes: Vec<_> = facts
                .writes
                .into_iter()
                .map(|w| {
                    json!({
                        "index":w.index, "runtimeStageId":w.runtime_stage_id,
                        "stageId":w.stage_id, "readKeys":w.read_keys
                    })
                })
                .collect();
            let gaps: Vec<_> = facts
                .gaps
                .into_iter()
                .map(|g| json!({"reason":write_gap(g.reason), "index":g.index}))
                .collect();
            Ok(json!({"writes":writes, "gaps":gaps}))
        }
        Some("state") => {
            let snapshot = trace
                .state_after(position(&question["after"])?)
                .map_err(error)?;
            let basis = match snapshot.basis {
                Basis::InitialAndLog => "initial+log",
                Basis::LogOnly => "log-only",
            };
            let gaps: Vec<_> = snapshot.skipped.iter().map(|g| g.index).collect();
            Ok(json!({
                "state":snapshot.state, "basis":basis,
                "gaps":gaps, "redacted":snapshot.redacted_paths
            }))
        }
        Some("lastWriter") => {
            let attribution = trace
                .last_writer(&path(&question["path"])?, position(&question["before"])?)
                .map_err(error)?;
            Ok(json!({"writer":attribution.writer.map(|w| w.runtime_stage_id)}))
        }
        _ => Err("invalid-question"),
    }
}

fn main() -> ExitCode {
    let Ok(requests) = serde_json::from_reader::<_, Vec<Value>>(io::stdin().lock()) else {
        return ExitCode::FAILURE;
    };
    let mut results = Vec::with_capacity(requests.len());
    for request in requests {
        let Some(id) = request["id"].as_str() else {
            return ExitCode::FAILURE;
        };
        let answer = answer(&request).unwrap_or_else(|reason| json!({"error":reason}));
        results.push(json!({"id":id, "answer":answer}));
    }
    if serde_json::to_writer(io::stdout().lock(), &results).is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
