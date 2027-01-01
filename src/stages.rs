//! Match one root execution tree to its log while the decoded record is still
//! available. Retain names alone. A saved capture witness cannot attest to a
//! live recorder, so it never grants authority to infer that a write was absent.
use crate::{GapReason, WriteGapReason as Reason, commit::Commit, paths};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::ops::Range;

pub struct Stage {
    pub id: String,
    pub keys: HashSet<String>,
    pub reads: Vec<String>,
}

pub type Stages = Result<Vec<Result<Stage, Reason>>, Reason>;

fn valid(name: &str, path: bool) -> bool {
    !name.is_empty()
        && name.encode_utf16().count() <= 1024
        && !name
            .chars()
            .any(|c| c.is_control() && !(path && c == paths::SEP))
}

fn id(value: Option<&Value>) -> Option<&str> {
    value?.as_str().filter(|s| valid(s, false))
}

fn check_root(root: &Map<String, Value>) -> Result<(), Reason> {
    let run = id(root.get("runId")).ok_or(Reason::Malformed)?;
    let address = root.get("logAddress").ok_or(Reason::Malformed)?;
    let log = id(address.get("logRunId")).ok_or(Reason::Malformed)?;
    let drill = address["drillPath"].as_array().ok_or(Reason::Malformed)?;
    if drill.len() > 16 {
        return Err(Reason::Malformed);
    }
    let mut length = log.encode_utf16().count();
    for item in drill {
        length += id(Some(item))
            .ok_or(Reason::Malformed)?
            .encode_utf16()
            .count();
    }
    if length > 1536 {
        return Err(Reason::Malformed);
    }
    if !drill.is_empty() {
        return Err(Reason::ChildNamespace);
    }
    if run != log {
        return Err(Reason::ScopeMismatch);
    }
    Ok(())
}

struct Node<'a> {
    data: &'a Value,
    child: bool,
}

type Tree<'a> = HashMap<&'a str, Option<Node<'a>>>;

fn tree_index(tree: &Value) -> Result<Tree<'_>, Reason> {
    let roots = tree
        .as_array()
        .map_or(std::slice::from_ref(tree), Vec::as_slice);
    let mut pending: Vec<_> = roots.iter().map(|data| (data, false)).collect();
    let mut tree = Tree::new();
    while let Some((data, child)) = pending.pop() {
        let fields = data.as_object().ok_or(Reason::Malformed)?;
        if let Some(key) = fields.get("runtimeStageId") {
            let runtime = id(Some(key)).ok_or(Reason::Malformed)?;
            let node = Node {
                data,
                child: child || fields.contains_key("subflowId"),
            };
            tree.entry(runtime)
                .and_modify(|v| *v = None)
                .or_insert(Some(node));
        }
        if let Some(next) = fields.get("next") {
            pending.push((next, child));
        }
        if let Some(children) = fields.get("children") {
            for item in children.as_array().ok_or(Reason::Malformed)? {
                pending.push((item, true));
            }
        }
        if let Some(branches) = fields.get("branches") {
            for chain in branches.as_array().ok_or(Reason::Malformed)? {
                for item in chain.as_array().ok_or(Reason::Malformed)? {
                    pending.push((item, true));
                }
            }
        }
    }
    Ok(tree)
}

fn names(node: &Value, stage: &str) -> Result<Stage, Reason> {
    let bag = node.get("stageWrites").ok_or(Reason::WriteBagMissing)?;
    let keys: HashSet<_> = bag
        .as_object()
        .ok_or(Reason::Malformed)?
        .keys()
        .filter(|name| !name.contains(['.', paths::SEP]))
        .cloned()
        .collect();
    if keys.is_empty() {
        return Err(Reason::TrackingUnverified);
    }
    let mut reads = Vec::new();
    if let Some(values) = node.get("stageReads") {
        reads.extend(values.as_object().ok_or(Reason::Malformed)?.keys().cloned());
    }
    if let Some(missing) = node["undefinedReadKeys"].as_array() {
        reads.extend(missing.iter().filter_map(Value::as_str).map(str::to_owned));
    }
    reads.sort_unstable();
    reads.dedup();
    Ok(Stage {
        id: stage.to_owned(),
        keys,
        reads,
    })
}

struct Bundle<'a> {
    runtime: &'a str,
    stage: &'a str,
    phased: bool,
}

impl<'a> Bundle<'a> {
    fn identify(entry: &'a Value, commit: &'a Commit, position: usize) -> Result<Self, Reason> {
        if let Some(idx) = entry.get("idx")
            && idx.as_u64() != Some(position as u64)
        {
            return Err(Reason::CommitGap);
        }
        let phased = match entry.get("phase") {
            None => false,
            Some(p) if matches!(p.as_str(), Some("repeat" | "exit")) => true,
            Some(_) => return Err(Reason::CommitGap),
        };
        if !valid(&commit.stage, false)
            || commit.rows.iter().any(|row| !valid(&row.path, true))
            || commit.masks.iter().any(|path| !valid(path, true))
        {
            return Err(Reason::CommitGap);
        }
        Ok(Self {
            runtime: &commit.stage,
            stage: id(entry.get("stageId")).ok_or(Reason::CommitGap)?,
            phased,
        })
    }

    fn join(&self, tree: Option<&Tree<'_>>, repeated: bool) -> Result<Stage, Reason> {
        if repeated || self.phased {
            return Err(Reason::RepeatedStage);
        }
        let tree = tree.ok_or(Reason::WriteBagMissing)?;
        let matched = tree.get(self.runtime).ok_or(Reason::ScopeMismatch)?;
        let node = matched.as_ref().ok_or(Reason::RepeatedStage)?;
        if node.data["id"].as_str() != Some(self.stage) {
            return Err(Reason::ScopeMismatch);
        }
        if node.child {
            return Err(Reason::ChildNamespace);
        }
        names(node.data, self.stage)
    }
}

// A matching saved notice can restrict evidence, never upgrade it. In
// particular, a string claiming a live witness is not an attestation.
fn restriction(root: &Map<String, Value>, count: usize) -> Option<(Range<usize>, Reason)> {
    let capture = root.get("capture")?;
    // check_root already established the log's identity and empty drill path.
    // Extension fields on either address do not change that identity.
    let address = capture.get("logAddress")?;
    if capture.get("runId") != root.get("runId")
        || address.get("logRunId") != root.get("runId")
        || !address["drillPath"].as_array()?.is_empty()
        || capture.get("scope").is_some_and(|scope| scope != "log")
    {
        return None;
    }
    let from = usize::try_from(capture["commits"]["from"].as_u64()?).ok()?;
    let to = usize::try_from(capture["commits"]["to"].as_u64()?).ok()?;
    if from >= to || to > count {
        return None;
    }
    let writes = &capture["channels"]["writes"];
    let redacted = writes["reasons"]
        .as_array()
        .is_some_and(|reasons| reasons.iter().any(|reason| reason == "redacted"));
    if redacted {
        Some((from..to, Reason::Redacted))
    } else if writes["status"] == "disabled" {
        Some((from..to, Reason::TrackingDisabled))
    } else {
        None
    }
}

// Validate the scope, then the entire log, before consulting the tree.
// A damaged row must remain a commit gap even if the tree is also invalid.
pub fn join(
    root: &Map<String, Value>,
    log: &[Value],
    commits: &[Result<Commit, GapReason>],
) -> Stages {
    check_root(root)?;
    let mut seen = HashSet::new();
    let mut repeated = HashSet::new();
    let mut bundles = Vec::with_capacity(log.len());
    for (position, entry) in log.iter().enumerate() {
        let commit = commits[position].as_ref().map_err(|_| Reason::CommitGap)?;
        let bundle = Bundle::identify(entry, commit, position)?;
        if !seen.insert(bundle.runtime) {
            repeated.insert(bundle.runtime);
        }
        bundles.push(bundle);
    }
    let tree = root.get("executionTree").map(tree_index).transpose()?;
    let restriction = restriction(root, log.len());
    Ok(bundles
        .into_iter()
        .enumerate()
        .map(|(index, bundle)| {
            if let Some((range, reason)) = &restriction
                && range.contains(&index)
            {
                return Err(*reason);
            }
            bundle.join(tree.as_ref(), repeated.contains(bundle.runtime))
        })
        .collect())
}
