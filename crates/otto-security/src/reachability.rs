//! Preserve existing analyzer evidence, never matched source, variable values
//! or messages. Only sanitized locations in the project's selected roots are navigable.
pub(crate) mod go;
pub(crate) mod polyglot;
use crate::{report::relative_path, ReachState, ReachStep, Reachability};
use percent_encoding::percent_decode_str;
use serde_json::Value;
use std::path::{Path, PathBuf};

const MAX_STEPS: usize = 24;

// A supplied SARIF thread is a flat list, independent of the traversal
// bound above. Reserve up to 64 KiB of path text per saved thread even
// when every location uses the full 512-byte relative path allowance.
const MAX_PATH_BYTES: usize = 512;
const MAX_SAVED_LOCATIONS: usize = 64 * 1024 / MAX_PATH_BYTES;

fn location(raw: &str, line: u64, root: &Path) -> Option<ReachStep> {
    if raw.len() > MAX_PATH_BYTES
        || raw.contains([':', '\\'])
        || raw.chars().any(char::is_control)
        || !(1..=u32::MAX as u64).contains(&line)
    {
        return None;
    }
    Some(ReachStep {
        root_index: None,
        symbol: None,
        path: Some(relative_path(raw, root)?),
        line: Some(line),
    })
}

fn flow(steps: Vec<ReachStep>, truncated: bool) -> Option<Reachability> {
    (steps.len() >= 2).then_some(Reachability {
        state: ReachState::FlowReported,
        steps,
        truncated,
    })
}

/// Opengrep JSON includes nested calls. Walk in display order with a fixed
/// depth/step bound. A missing or excluded hop must never imply adjacency.
pub(crate) fn opengrep(trace: &Value, root: &Path) -> Option<Reachability> {
    let frames = trace.as_array()?;
    let mut stack = vec![frames.iter()];
    let mut steps = Vec::new();
    let mut truncated = false;
    let mut visited = 0;
    while let Some(top) = stack.last_mut() {
        let Some(node) = top.next() else {
            stack.pop();
            continue;
        };
        visited += 1;
        if visited > MAX_STEPS * 4 || steps.len() == MAX_STEPS {
            truncated = true;
            break;
        }
        let loc = &node["location"];
        let step = location(loc["path"].as_str()?, loc["start"]["line"].as_u64()?, root)?;
        if steps.last() != Some(&step) {
            steps.push(step);
        }
        if let Some(children) = node["children"].as_array().filter(|c| !c.is_empty()) {
            stack.push(children.iter());
        }
    }
    flow(steps, truncated)
}

/// One ordered thread per finding. A cross-repository hop requires a
/// declared root for every step and a location in the finding’s own root.
pub(crate) fn sarif(item: &Value, roots: &[PathBuf], base: usize) -> Option<Reachability> {
    for thread in item["codeFlows"]
        .as_array()?
        .iter()
        .take(8)
        .filter_map(|f| f["threadFlows"].as_array())
        .flatten()
        .take(16)
    {
        let Some(locations) = thread["locations"].as_array() else {
            continue;
        };
        if locations.len() < 2 {
            continue;
        }
        let steps = locations
            .iter()
            .take(MAX_SAVED_LOCATIONS)
            .map(|loc| {
                let site = &loc["location"]["physicalLocation"];
                let artifact = &site["artifactLocation"];
                let target = match artifact.get("uriBaseId") {
                    Some(key) => {
                        let n = key.as_str()?.strip_prefix("ROOT_")?.parse::<usize>().ok()?;
                        if key.as_str()? != format!("ROOT_{n}") {
                            return None;
                        }
                        n
                    }
                    None if base == 0 => 0,
                    None => return None,
                };
                let root = roots.get(target)?;
                let raw = artifact["uri"].as_str()?;
                if raw.len() > 1536 {
                    return None;
                }
                let path = percent_decode_str(raw).decode_utf8().ok()?;
                if Path::new(path.as_ref()).is_absolute() {
                    return None;
                }
                let mut step = location(&path, site["region"]["startLine"].as_u64()?, root)?;
                step.root_index = (target != base).then_some(target);
                Some(step)
            })
            .collect::<Option<Vec<_>>>();
        if let Some(steps) = steps {
            if steps.iter().any(|s| s.root_index.is_some())
                && (!steps.iter().any(|s| s.root_index.is_none())
                    || locations.iter().take(MAX_SAVED_LOCATIONS).any(|l| {
                        l["location"]["physicalLocation"]["artifactLocation"]["uriBaseId"].is_null()
                    }))
            {
                continue;
            }
            return flow(steps, locations.len() > MAX_SAVED_LOCATIONS);
        }
    }
    None
}

#[cfg(test)]
mod tests;
