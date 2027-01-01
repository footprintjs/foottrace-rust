# Foottrace for Rust

Open a saved flowchart and inspect it one commit at a time. This crate reads JSON in memory and never runs a stage. It depends on Serde and serde_json. Applications can use it without a JavaScript runtime, a FootPrint engine or a database.

This is an early, read-only library for Rust 1.88 and later. Registry publication is disabled. Add the GitHub release under `[dependencies]` in Cargo.toml.

```toml
foottrace = { git = "https://github.com/footprintjs/foottrace-rust", tag = "v0.2.0" }
```

## Who changed the quantity?

The following example keeps the quantity at the point where a stage copied it. A later write changes the current quantity.

```rust
use foottrace::Trace;

fn main() -> Result<(), foottrace::Error> {
    let bytes = br#"{
        "initialState": {},
        "commitLog": [
            {"runtimeStageId":"load#0","trace":[{"path":"units","verb":"set"}],
             "overwrite":{"units":2}},
            {"runtimeStageId":"save#1","trace":[{"path":"before","verb":"set","readKeys":["units"]}],
             "overwrite":{"before":2}},
            {"runtimeStageId":"bump#2","trace":[{"path":"units","verb":"set","readKeys":["units"]}],
             "overwrite":{"units":5}}
        ]
    }"#;
    let trace = Trace::from_slice(bytes)?;
    let saved = trace.state_after(2)?;
    assert!(saved.skipped.is_empty());
    assert_eq!(saved.state["units"], 2);

    let end = trace.commit_count();
    let current = trace.state_after(end)?;
    assert_eq!(current.state["units"], 5);
    assert_eq!(current.state["before"], 2);

    let result = trace.last_writer(&["units"], end)?;
    assert!(result.skipped.is_empty());
    let writer = result.writer.expect("the example has a writer");
    assert_eq!(writer.runtime_stage_id, "bump#2");
    assert_eq!(writer.index, 2);
    Ok(())
}
```

The record identifies the write that stored 5. The explanation stops there. The saved value alone cannot prove what arithmetic the stage performed or what a concurrent reader saw.

## Reading a record

Use one `Trace` per scope. Open a child’s record separately. The reader decodes the input once and replays the requested prefix on each query. Snapshots own their JSON values, so modifying one cannot change another. A writer borrows only metadata from the trace.

| Question | Reader behavior |
| --- | --- |
| Where does replay start? | `state_after(0)` returns the supplied initial object with `Basis::InitialAndLog`. Without it the reader starts at an empty object with `Basis::LogOnly`. |
| What does a position count? | `state_after(n)` includes the first n entries in recorded order. Empty and unreadable entries count. Indices in `Write` and `Gap` start at zero. A count past the end is an error. |
| How do I address fields? | Pass `&["user", "name"]` for a nested field or `&["user.name"]` for the literal key. The wire separator is U+001F. Empty keys are allowed. |
| What happens to bad commits? | A damaged commit is skipped as a whole. Snapshots and last-writer queries return `skipped` with its index and reason. Replay continues from the prior known state. |
| What does the writer mean? | The last recorded operation affecting that key in the visible prefix. It can be a deletion, a write below the key or a parent replacement. A direct write counts even if the value stays the same. A parent write counts only if the visible child changes across the complete commit. Masked data cannot establish whether the underlying value changed. A gap clears the previous writer until another relevant write occurs. |

Use `snapshot.state.get("key")` to distinguish missing (`None`) from explicit JSON null (`Some(Value::Null)`). This reader consumes explicit delta records. It does not guess whether a missing value in a legacy JavaScript log meant deletion.

**Migration:** Older readers could skip a commit that wrote a child and then replaced its parent. The record stores one final overwrite tree per commit. A later `set` or `delete` of a parent supersedes an earlier `set` or `append` beneath it. The earlier row still counts as write and read evidence. Replay uses the replacement for state. For example, writing `a.x` and then setting `a` to `{}` leaves an empty object. A missing value without such a replacement still causes a gap.

Merges share a separate `updates` tree. An earlier child merge can lose its stored value when a later parent merge replaces that branch with a scalar, null or an empty list. A nonempty list replaces named fields but can retain indexed items through a union. An omitted object field can also survive. Replay skips the whole commit when it cannot prove that the later merge erased the missing value. A present child value still applies in order.

List writes require consecutive decimal indices without leading zeros. Object fields can still be named `01` or `note`. An append needs a list tail unless a declared mask covers its value. A bad path or tail leaves the entire step unapplied.

## What could the stage have read?

Version 0.2.0 adds `read_sources` and `unchanged_writes` for inspecting saved records. Both follow the [saved-record reader contract](https://github.com/footprintjs/footprint-spec/tree/reader-v0.1.0/reader).

```rust
let sources = trace.read_sources(&["units"], 2)?;
let retained = trace.unchanged_writes("units", 3)?;
```

Suppose two stages wrote `units` at positions 0 and 1. A third stage at 2 recorded `beganAt: 1` and `sawUntil: 2`. The reader returns `before: Some(0)` and `during: [1]`. Either write could have supplied the read. Without timing information the reader falls back to commit order. The positions always refer to the supplied array, even when the producer's indices skip or restart.

- Check `recorded` for an exact path in the first commit's read list. Read evidence is unconfirmed on a continuation. Check `initial` for a value present before the first commit, including null.
- Inspect `gaps` before relying on the answer. An invalid stamp widens the window. A damaged commit clears earlier candidates. A redaction can cover the enclosing array even if the declared mask names one element.

## Which stages kept a write without logging a change?

`unchanged_writes` searches after the last logged change and strictly before its cutoff. It joins one root run, log address and execution tree by their recorded IDs. The key must be a single name without a dot or U+001F. Matching entries include stage IDs, positions and read names, including missing reads. Values remain private. The record alone cannot prove that two values were equal.

Missing or repeated stages, masks and uncertain tracking appear in `gaps`. A saved capture notice can restrict visibility within its interval. A claim of live tracking in a saved file cannot prove complete coverage. An empty list alone cannot rule out an attempted write.

## Limits and privacy

- The root must be an object containing a `commitLog` array. An optional `initialState` must be an object. Duplicate decoded keys, including escaped aliases, are rejected in any object. Rust preserves distinct Unicode spellings. For portable records avoid combining canonically equivalent spellings in one object.
- Use integers in the inclusive range −9007199254740991 to 9007199254740991. Fractional numbers use binary64 rounding. A nonzero value that rounds to zero is rejected. The reader limits nesting and paths to 120 levels. Set an application-specific byte limit before reading a file.
- Each successful commit applies its declared masks after processing all rows. A marked value becomes `REDACTED`. A mask through an array or scalar hides the enclosing value. `redacted_paths` lists previously marked paths even after later writes. A literal string matching the placeholder alone carries no redaction evidence.
- Protect the original record and snapshots. A producer may leave sensitive data unmarked or in earlier states. Error messages never quote payloads. Do not use a snapshot with gaps as proof of complete history.
- The writer describes a recorded operation. A merge, append or nested operation may preserve contributions from many earlier writers. History before a restart may be unavailable. The reader cannot recover omitted writes or infer causality.

## Verification

Run `cargo test --locked --test evidence` for the development queries. Build the shared-test adapter with `cargo build --locked --example reader_contract`. The [adapter](examples/reader_contract.rs) reads one JSON array from standard input. Each request carries an ID, the original record as a string and a question. Only a `state` question returns the snapshot payload.

Run `cargo test --locked` and `cargo test --locked --release` from the checkout. The tests exercise record replay and writer attribution. See the [record contract](https://github.com/footprintjs/foottrace/blob/0d50d8c394cb17dd9d6aef7cc8737e3ff2e57bd4/docs/guides/record-contract.md), [shared examples](https://github.com/footprintjs/footprint-spec/tree/v1.0.0/cases) and [MIT license](LICENSE).

## Array positions and initial values

A segment such as `"1"` addresses the second element in an existing array.
It remains an ordinary key on an object. A write can update an element or
extend the array by one. A named array property or a hole created by a write
or deletion cannot be preserved in JSON. The reader reports an invalid path
and skips that whole commit. Use a whole-array set to remove or reorder items.

When an initial state is supplied, a write above a child is compared against
that starting value. A log-only query can give a different answer because
it has no evidence of the previous value. For example, deleting a parent
that was present only in the initial state removes its child, even if no
earlier commit wrote the child.

## Cleared values in saved records

A JavaScript recorder can mark a retained `set` with `cleared: true`.
In JSON, a cleared object field disappears and a cleared list item stays
in place as null. The writer still counts, and a later mask can hide the
cleared slot. A delete removes the slot. An ordinary null remains a value.

The mark requires an existing parent in `overwrite` and either an omitted
object field or a null list item. Conflicting evidence or an unexplained
missing value leaves a gap for the whole step. Keep the original record
when a snapshot alone would lose the distinction.

## Shared tests

The native test suite includes the same JSON examples in [Rust](https://github.com/footprintjs/foottrace-rust) and [Swift](https://github.com/footprintjs/foottrace-swift). The dataset has SHA-256 `4742b80c4bffd74e0e16248f6bab18554b8dad1fe01863f8de9ddb3139ace778`. It contains only synthetic records. Each row keeps the record as a JSON string so the reader sees its original path spelling and each commit in the order supplied.

| Source of the expectations | Records | State checks |
| --- | ---: | ---: |
| [Footprint Spec 1.0.0](https://github.com/footprintjs/footprint-spec/tree/v1.0.0) core charts | 40 | 168 |
| Optional scenarios | 71 | 289 |
| Failure and recovery scenarios | 91 | 379 |
| Boundary cases | 17 | 17 |
| All six legal fork orders | 6 | 42 |

The nine core charts are each represented by the fixture, FootPrintJS 17.0.1, Rust 0.2.0 and Swift 0.1.0. These 36 chart comparisons include four separate child records. The remaining scenarios check replay of visible history. Execution policy belongs to the engines. Of the optional positions, 150 came solely from TypeScript Foottrace 4.6.3. Tests also ask 40 last-writer questions.

Two deliberately inconsistent records exercise stricter behavior than the historical TypeScript reference in Foottrace 4.6.3. A missing set payload produces a gap. A value marked as redacted is masked even when the producer left its original payload in place. Review [the record contract](https://github.com/footprintjs/foottrace/blob/0d50d8c394cb17dd9d6aef7cc8737e3ff2e57bd4/docs/guides/record-contract.md) before writing your own records.
