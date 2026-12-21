//! Iterative VM + static pre-execution work analyzer (OT-24.03).
//!
//! Charge cumulative materialization, including every variable copy, so even
//! self-appends and nested loops have a fixed upper bound. Before executing the
//! first tool call, [`analyze`] inspects the compiled bytecode to predict tool
//! invocations, write operations, loop nesting depth, and call fan-out, and
//! blocks provably unbounded or runaway programs before any side effect occurs.
mod parser;

use super::Host;
use otto_core::redact::redact_json;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::time::{Duration, Instant};

pub const DEFAULT_MAX_CALLS: usize = 16;
pub const DEFAULT_MAX_IO_BYTES: usize = 256 * 1024;
pub const DEFAULT_MAX_ARG_BYTES: usize = 64 * 1024;
pub const DEFAULT_MAX_RETURN_BYTES: usize = 64 * 1024;
pub const DEFAULT_MAX_INSTRUCTIONS: usize = 50_000;
pub const DEFAULT_MAX_MEMORY_BYTES: usize = 16 * 1024 * 1024;
/// Programs whose static call fan-out exceeds this ceiling (e.g. a 100×100
/// nested loop = 10,000 calls) are rejected before executing a single call.
pub const HARD_STATIC_FANOUT_LIMIT: usize = 256;

#[derive(Debug)]
pub(super) enum Op {
    Const(Value),
    Load(usize),
    Store(usize),
    Push(usize),
    Object(Vec<String>),
    Array(usize),
    Index,
    Len,
    Equal(bool),
    Branch(usize),
    Jump(usize),
    Iter,
    Next(usize, usize),
    Call(String),
    Return,
}

/// Hard execution bounds enforced by the Code Mode VM. Callers may tighten
/// these limits per invocation, never widen them past the daemon ceilings.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct ExecutionLimits {
    pub max_calls: usize,
    pub max_io_bytes: usize,
    pub max_wall_ms: u64,
    pub max_instructions: usize,
    pub max_memory_bytes: usize,
    pub hard_static_fanout_limit: usize,
}

impl Default for ExecutionLimits {
    fn default() -> Self {
        Self {
            max_calls: DEFAULT_MAX_CALLS,
            max_io_bytes: DEFAULT_MAX_IO_BYTES,
            max_wall_ms: super::TIMEOUT.as_millis() as u64,
            max_instructions: DEFAULT_MAX_INSTRUCTIONS,
            max_memory_bytes: DEFAULT_MAX_MEMORY_BYTES,
            hard_static_fanout_limit: HARD_STATIC_FANOUT_LIMIT,
        }
    }
}

/// Pre-execution static prediction of the real work behind a Code Mode program.
#[derive(Debug, Clone, Serialize)]
pub struct WorkPrediction {
    pub invoked_tools: Vec<String>,
    pub write_tools: Vec<String>,
    pub static_call_sites: usize,
    pub max_loop_depth: usize,
    pub max_call_loop_depth: usize,
    pub predicted_min_calls: usize,
    /// Upper bound on tool calls when every loop enclosing a `call()` has a
    /// statically known length; `None` when a call occurs inside a dynamic loop.
    pub predicted_max_calls: Option<usize>,
    pub unbounded_calls: bool,
    pub max_fanout: Option<usize>,
    pub has_writes_in_loop: bool,
    pub exceeds_call_ceiling: bool,
    pub blocked_before_execution: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub block_reason: Option<String>,
    pub limits: ExecutionLimits,
}

/// Accounting record for one completed tool call during a Code Mode run.
#[derive(Debug, Clone, Serialize)]
pub struct CallRecord {
    pub index: usize,
    pub tool: String,
    pub is_write: bool,
    pub arg_bytes: usize,
    pub result_bytes: usize,
    pub elapsed_ms: u64,
}

/// Scrubbed intermediate value captured during a Code Mode execution (OT-24.09).
#[derive(Debug, Clone, Serialize)]
pub struct IntermediateValueTrace {
    pub step_index: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub call_index: Option<usize>,
    pub tool: String,
    pub decision: String,
    pub executed: bool,
    pub scrubbed_value: Value,
    pub redaction_count: usize,
    pub truncated: bool,
    pub byte_size: usize,
}

/// Links a failed Code Mode expression back to the exact underlying tool call
/// and scrubbed tool result that produced the failing value (OT-24.10).
#[derive(Debug, Clone, Serialize)]
pub struct ExpressionFailureLink {
    pub expression: String,
    pub error_message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin_call_index: Option<usize>,
    pub origin_tool: String,
    pub origin_decision: String,
    pub origin_executed: bool,
    pub origin_result_scrubbed: Value,
}

/// Runtime accounting returned alongside both complete and partial executions.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ExecutionAccounting {
    pub completed_calls: usize,
    pub completed_writes: Vec<String>,
    pub total_io_bytes: usize,
    pub elapsed_ms: u64,
    pub ceiling_hit: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<String>,
    pub partial_results: Vec<CallRecord>,
    /// Scrubbed intermediate call results inspectable without leaking secrets (OT-24.09).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub intermediates: Vec<IntermediateValueTrace>,
    /// Link from a failed expression back to its originating tool result (OT-24.10).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure_link: Option<ExpressionFailureLink>,
}

const MAX_INTERMEDIATE_TRACE_BYTES: usize = 2048;
const MAX_INTERMEDIATE_TRACES: usize = 32;

fn truncate_for_inspection(value: &Value, depth: usize) -> (Value, bool) {
    if depth > 6 {
        return (json!("<truncated>"), true);
    }
    match value {
        Value::String(s) if s.len() > 256 => {
            let cut: String = s.chars().take(256).collect();
            (Value::String(format!("{cut}…")), true)
        }
        Value::Array(items) if items.len() > 16 => {
            let mut out = Vec::with_capacity(17);
            for item in items.iter().take(16) {
                let (v, _) = truncate_for_inspection(item, depth + 1);
                out.push(v);
            }
            out.push(json!(format!("… ({} more item(s))", items.len() - 16)));
            (Value::Array(out), true)
        }
        Value::Array(items) => {
            let mut any_trunc = false;
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                let (v, t) = truncate_for_inspection(item, depth + 1);
                any_trunc |= t;
                out.push(v);
            }
            (Value::Array(out), any_trunc)
        }
        Value::Object(map) => {
            let mut any_trunc = false;
            let mut out = serde_json::Map::new();
            for (idx, (k, val)) in map.iter().enumerate() {
                if idx >= 24 {
                    out.insert(
                        "_truncated_keys".into(),
                        json!(map.len().saturating_sub(24)),
                    );
                    any_trunc = true;
                    break;
                }
                let (v, t) = truncate_for_inspection(val, depth + 1);
                any_trunc |= t;
                out.insert(k.clone(), v);
            }
            (Value::Object(out), any_trunc)
        }
        other => (other.clone(), false),
    }
}

fn scrub_intermediate(value: &Value) -> (Value, usize, bool, usize) {
    let redacted = redact_json(value);
    let redaction_count: usize = redacted.hits.iter().map(|h| h.count).sum();
    let (mut preview, mut truncated) = truncate_for_inspection(&redacted.value, 0);
    let mut byte_size = json_byte_len(&preview, MAX_INTERMEDIATE_TRACE_BYTES + 1);
    if byte_size > MAX_INTERMEDIATE_TRACE_BYTES {
        preview = json!({
            "truncated": true,
            "summary": format!("Scrubbed intermediate value exceeded {} bytes", MAX_INTERMEDIATE_TRACE_BYTES)
        });
        truncated = true;
        byte_size = json_byte_len(&preview, MAX_INTERMEDIATE_TRACE_BYTES + 1);
    }
    (preview, redaction_count, truncated, byte_size)
}

/// Result metadata captured during `program::run` so callers get both the
/// static prediction and exact partial-result accounting even on early stop.
#[derive(Debug, Clone, Default)]
pub(super) struct RunOutcomeMeta {
    pub preview_only: bool,
    pub prediction: Option<WorkPrediction>,
    pub accounting: ExecutionAccounting,
}

fn error(why: &str) -> Value {
    json!({"error":why})
}

/// Classify whether a tool name represents a mutating/write operation.
pub fn is_write_tool(name: &str) -> bool {
    let bare = name.strip_prefix("otto.").unwrap_or(name);
    if crate::outward::tool_is_dangerous(bare) {
        return true;
    }
    if bare.starts_with("rest_post_")
        || bare.starts_with("rest_put_")
        || bare.starts_with("rest_patch_")
        || bare.starts_with("rest_delete_")
    {
        return true;
    }
    let lower = bare.to_ascii_lowercase();
    let tail = lower.rsplit("__").next().unwrap_or(&lower);
    const WRITE_PREFIXES: &[&str] = &[
        "create_", "delete_", "remove_", "update_", "write_", "post_", "put_", "patch_", "merge_",
        "deploy_", "sync_", "produce_", "send_", "exec_", "run_", "drop_", "set_", "mutate_",
        "cancel_", "abort_", "restart_", "revoke_",
    ];
    WRITE_PREFIXES.iter().any(|p| tail.starts_with(p))
}

#[derive(Debug, Clone, Copy)]
enum StaticVal {
    ArrayLen(usize),
    Unknown,
}

/// Static pre-execution analysis over compiled bytecode.
///
/// Tracks literal array lengths across variables and loop nesting to bound
/// expected calls, detect dynamic/unbounded loops containing tool calls, and
/// identify write operations inside loops BEFORE executing a single call.
fn analyze_ops(ops: &[Op], limits: ExecutionLimits, strict_bounds: bool) -> WorkPrediction {
    let mut invoked_ordered: Vec<String> = Vec::new();
    let mut invoked_seen: BTreeSet<String> = BTreeSet::new();
    let mut write_ordered: Vec<String> = Vec::new();
    let mut write_seen: BTreeSet<String> = BTreeSet::new();

    // Pre-scan `Push(slot)` targets: any array mutated by `push(...)` does not
    // have a fixed static length when iterated later.
    let mut pushed_slots: HashSet<usize> = HashSet::new();
    for op in ops {
        if let Op::Push(slot) = op {
            pushed_slots.insert(*slot);
        }
    }

    let mut stack: Vec<StaticVal> = Vec::new();
    let mut vars: HashMap<usize, StaticVal> = HashMap::new();
    // Active enclosing loops: `(end_pc, known_trip_count, contains_return)`.
    let mut active_loops: Vec<(usize, Option<usize>, bool)> = Vec::new();
    // Active `if` branches: `else_or_end_pc` (calls inside branches may be skipped).
    let mut active_branches: Vec<usize> = Vec::new();
    // True once an unconditional `Op::Return` has executed at depth 0 (outside
    // branches/loops), or inside any reachable loop/branch that can return
    // from the program before subsequent instructions execute (OT-24.03).
    let mut returned_at_top_level = false;
    let mut may_have_returned = false;

    let mut static_call_sites = 0usize;
    let mut max_loop_depth = 0usize;
    let mut max_call_loop_depth = 0usize;
    let mut predicted_min_calls = 0usize;
    let mut predicted_max_calls: Option<usize> = Some(0);
    let mut unbounded_calls = false;
    let mut max_fanout: Option<usize> = Some(1);
    let mut has_writes_in_loop = false;

    for (pc, op) in ops.iter().enumerate() {
        while active_loops.last().is_some_and(|(end, _, _)| pc >= *end) {
            active_loops.pop();
        }
        while active_branches.last().is_some_and(|end| pc >= *end) {
            active_branches.pop();
        }

        match op {
            Op::Const(Value::Array(a)) => stack.push(StaticVal::ArrayLen(a.len())),
            Op::Const(_) => stack.push(StaticVal::Unknown),
            Op::Load(slot) => {
                let val = if pushed_slots.contains(slot) {
                    StaticVal::Unknown
                } else {
                    vars.get(slot).copied().unwrap_or(StaticVal::Unknown)
                };
                stack.push(val);
            }
            Op::Store(slot) => {
                let val = stack.pop().unwrap_or(StaticVal::Unknown);
                vars.insert(*slot, val);
            }
            Op::Push(slot) => {
                let _ = stack.pop();
                vars.insert(*slot, StaticVal::Unknown);
            }
            Op::Array(n) => {
                let keep = stack.len().saturating_sub(*n);
                stack.truncate(keep);
                stack.push(StaticVal::ArrayLen(*n));
            }
            Op::Object(keys) => {
                let keep = stack.len().saturating_sub(keys.len());
                stack.truncate(keep);
                stack.push(StaticVal::Unknown);
            }
            Op::Index | Op::Equal(_) => {
                let _ = stack.pop();
                let _ = stack.pop();
                stack.push(StaticVal::Unknown);
            }
            Op::Len => {
                let _ = stack.pop();
                stack.push(StaticVal::Unknown);
            }
            Op::Branch(to) => {
                let _ = stack.pop();
                active_branches.push(*to);
            }
            Op::Jump(to) => {
                // Forward jump from end of `if` arm skips the `else` arm.
                if *to > pc {
                    active_branches.push(*to);
                }
            }
            Op::Iter => {
                // Leave the popped iterable's static length on top for `Op::Next` immediately following.
            }
            Op::Next(slot, end_pc) => {
                let iter_len = match stack.pop().unwrap_or(StaticVal::Unknown) {
                    StaticVal::ArrayLen(n) => Some(n),
                    StaticVal::Unknown => None,
                };
                vars.insert(*slot, StaticVal::Unknown);
                let body_end = (*end_pc).min(ops.len());
                let contains_return = ops
                    .get(pc + 1..body_end)
                    .is_some_and(|slice| slice.iter().any(|o| matches!(o, Op::Return)));
                active_loops.push((*end_pc, iter_len, contains_return));
                max_loop_depth = max_loop_depth.max(active_loops.len());
            }
            Op::Call(name) => {
                let _ = stack.pop();
                stack.push(StaticVal::Unknown);
                static_call_sites += 1;
                if invoked_seen.insert(name.clone()) {
                    invoked_ordered.push(name.clone());
                }
                let is_write = is_write_tool(name);
                if is_write && write_seen.insert(name.clone()) {
                    write_ordered.push(name.clone());
                }
                let depth = active_loops.len();
                max_call_loop_depth = max_call_loop_depth.max(depth);
                if is_write && depth > 0 {
                    has_writes_in_loop = true;
                }

                // Compute multiplicative trip factor for this call site.
                // For `predicted_min_calls`, any enclosing loop whose body can
                // execute `Op::Return` may short-circuit on its first iteration,
                // so its minimum contribution is conservatively capped at 1
                // (when trip >= 1), and calls after an unconditional return in
                // the same path contribute 0 (OT-24.03).
                let mut factor: Option<usize> = Some(1);
                let mut min_factor: Option<usize> =
                    if returned_at_top_level || may_have_returned || !active_branches.is_empty() {
                        Some(0)
                    } else {
                        Some(1)
                    };
                for &(_, trip, has_return) in &active_loops {
                    factor = match (factor, trip) {
                        (Some(acc), Some(n)) => Some(acc.saturating_mul(n)),
                        _ => None,
                    };
                    min_factor = match (min_factor, trip) {
                        (Some(0), _) => Some(0),
                        (Some(acc), Some(0)) => Some(acc.saturating_mul(0)),
                        (Some(acc), Some(n)) => {
                            let step = if has_return { 1 } else { n };
                            Some(acc.saturating_mul(step))
                        }
                        _ => None,
                    };
                }
                match factor {
                    Some(f) => {
                        max_fanout = max_fanout.map(|cur| cur.max(f));
                        predicted_max_calls = predicted_max_calls.map(|cur| cur.saturating_add(f));
                        if let Some(mf) = min_factor {
                            predicted_min_calls = predicted_min_calls.saturating_add(mf);
                        }
                    }
                    None => {
                        unbounded_calls = true;
                        predicted_max_calls = None;
                        max_fanout = None;
                    }
                }
            }
            Op::Return => {
                let _ = stack.pop();
                let in_zero_trip_loop = active_loops.iter().any(|&(_, trip, _)| trip == Some(0));
                if !in_zero_trip_loop {
                    may_have_returned = true;
                }
                if active_branches.is_empty() && active_loops.is_empty() {
                    returned_at_top_level = true;
                }
            }
        }
    }

    let exceeds_call_ceiling = predicted_max_calls.is_some_and(|n| n > limits.max_calls)
        || (unbounded_calls && max_call_loop_depth >= 2);

    let block_reason = if max_call_loop_depth >= 2 && unbounded_calls {
        Some(format!(
            "Blocked before execution: nested loop (depth {max_call_loop_depth}) invokes tools over dynamic/unbounded collections; bound the inner loop or split the query."
        ))
    } else if has_writes_in_loop && max_call_loop_depth >= 2 {
        Some(format!(
            "Blocked before execution: nested loop (depth {max_call_loop_depth}) invokes mutating write tool(s) ({}); writes inside nested loops are not permitted.",
            write_ordered.join(", ")
        ))
    } else if let Some(max_calls) = predicted_max_calls {
        if max_calls > limits.hard_static_fanout_limit {
            Some(format!(
                "Blocked before execution: predicted call fan-out ({max_calls}) exceeds hard static limit ({}); reduce loop iterations before running.",
                limits.hard_static_fanout_limit
            ))
        } else if strict_bounds && max_calls > limits.max_calls {
            Some(format!(
                "Blocked before execution: predicted call bound ({max_calls}) exceeds execution ceiling ({}).",
                limits.max_calls
            ))
        } else {
            None
        }
    } else if strict_bounds && unbounded_calls {
        Some("Blocked before execution: strict_bounds rejects dynamic/unbounded tool loops.".into())
    } else {
        None
    };

    WorkPrediction {
        invoked_tools: invoked_ordered,
        write_tools: write_ordered,
        static_call_sites,
        max_loop_depth,
        max_call_loop_depth,
        predicted_min_calls,
        predicted_max_calls,
        unbounded_calls,
        max_fanout,
        has_writes_in_loop,
        exceeds_call_ceiling,
        blocked_before_execution: block_reason.is_some(),
        block_reason,
        limits,
    }
}

/// Public static analyzer for tests, previews, and control-plane callers.
pub fn analyze_code(
    code: &str,
    limits: ExecutionLimits,
    strict_bounds: bool,
) -> Result<WorkPrediction, String> {
    let ops = parser::parse(code)?;
    Ok(analyze_ops(&ops, limits, strict_bounds))
}

// Count nodes too: an array of nulls costs much more in memory than on the wire.
fn charge(v: &Value, depth: usize, left: &mut usize) -> Result<(), Value> {
    if depth > 48 {
        return Err(error("JSON nesting limit exceeded"));
    }
    let mut cost = 64;
    match v {
        Value::Array(a) => {
            for x in a {
                charge(x, depth + 1, left)?;
            }
        }
        Value::Object(o) => {
            for (k, x) in o {
                cost += k.len() + 64;
                charge(x, depth + 1, left)?;
            }
        }
        Value::String(s) => cost += s.len(),
        _ => {}
    }
    *left = left
        .checked_sub(cost)
        .ok_or_else(|| error("Program memory budget exceeded"))?;
    Ok(())
}

fn parse_exec_args(args: &Value) -> Result<(&str, bool, bool, ExecutionLimits), Value> {
    let obj = args
        .as_object()
        .ok_or_else(|| error("Expected an argument object containing code"))?;
    for key in obj.keys() {
        if !matches!(
            key.as_str(),
            "code" | "preview" | "strict_bounds" | "max_calls" | "max_bytes" | "timeout_ms"
        ) {
            return Err(error(&format!("Unexpected argument '{key}'")));
        }
    }
    let code = obj
        .get("code")
        .and_then(Value::as_str)
        .ok_or_else(|| error("Expected a code string"))?;
    let preview = match obj.get("preview") {
        None => false,
        Some(v) => v
            .as_bool()
            .ok_or_else(|| error("Expected preview to be a boolean"))?,
    };
    let strict_bounds = match obj.get("strict_bounds") {
        None => false,
        Some(v) => v
            .as_bool()
            .ok_or_else(|| error("Expected strict_bounds to be a boolean"))?,
    };
    let mut limits = ExecutionLimits::default();
    if let Some(v) = obj.get("max_calls") {
        let n = v
            .as_u64()
            .filter(|&n| n >= 1 && n as usize <= DEFAULT_MAX_CALLS)
            .ok_or_else(|| {
                error(&format!(
                    "max_calls must be an integer between 1 and {DEFAULT_MAX_CALLS}"
                ))
            })?;
        limits.max_calls = n as usize;
    }
    if let Some(v) = obj.get("max_bytes") {
        let n = v
            .as_u64()
            .filter(|&n| n >= 256 && n as usize <= DEFAULT_MAX_IO_BYTES)
            .ok_or_else(|| {
                error(&format!(
                    "max_bytes must be an integer between 256 and {DEFAULT_MAX_IO_BYTES}"
                ))
            })?;
        limits.max_io_bytes = n as usize;
    }
    if let Some(v) = obj.get("timeout_ms") {
        let max_ms = super::TIMEOUT.as_millis() as u64;
        let n = v
            .as_u64()
            .filter(|&n| n >= 50 && n <= max_ms)
            .ok_or_else(|| {
                error(&format!(
                    "timeout_ms must be an integer between 50 and {max_ms}"
                ))
            })?;
        limits.max_wall_ms = n;
    }
    Ok((code, preview, strict_bounds, limits))
}

/// Structured provenance tree for Code Mode VM values (OT-24.10) so arrays,
/// objects, and `push()`-mutated arrays retain the exact tool-call origin of
/// every individual element and field rather than collapsing to the first.
#[derive(Debug, Clone, Default)]
enum OriginTree {
    #[default]
    None,
    Leaf(usize),
    Array {
        self_origin: Option<usize>,
        elements: Vec<OriginTree>,
    },
    Object {
        self_origin: Option<usize>,
        fields: BTreeMap<String, OriginTree>,
    },
}

impl OriginTree {
    fn primary(&self) -> Option<usize> {
        match self {
            OriginTree::None => None,
            OriginTree::Leaf(i) => Some(*i),
            OriginTree::Array {
                self_origin,
                elements,
            } => (*self_origin).or_else(|| elements.iter().find_map(OriginTree::primary)),
            OriginTree::Object {
                self_origin,
                fields,
            } => (*self_origin).or_else(|| fields.values().find_map(OriginTree::primary)),
        }
    }

    fn index_array(&self, idx: usize) -> OriginTree {
        match self {
            OriginTree::Array {
                self_origin,
                elements,
            } => elements
                .get(idx)
                .cloned()
                .unwrap_or_else(|| self_origin.map(OriginTree::Leaf).unwrap_or_default()),
            OriginTree::Leaf(i) => OriginTree::Leaf(*i),
            _ => OriginTree::None,
        }
    }

    fn index_object(&self, key: &str) -> OriginTree {
        match self {
            OriginTree::Object {
                self_origin,
                fields,
            } => fields
                .get(key)
                .cloned()
                .unwrap_or_else(|| self_origin.map(OriginTree::Leaf).unwrap_or_default()),
            OriginTree::Leaf(i) => OriginTree::Leaf(*i),
            _ => OriginTree::None,
        }
    }

    fn push_element(&mut self, existing_len: usize, elem: OriginTree) {
        match self {
            OriginTree::Array { elements, .. } => {
                while elements.len() < existing_len {
                    elements.push(OriginTree::None);
                }
                elements.push(elem);
            }
            OriginTree::Leaf(i) => {
                let prev = *i;
                let mut elements = vec![OriginTree::Leaf(prev); existing_len];
                elements.push(elem);
                *self = OriginTree::Array {
                    self_origin: Some(prev),
                    elements,
                };
            }
            _ => {
                let mut elements = vec![OriginTree::None; existing_len];
                elements.push(elem);
                *self = OriginTree::Array {
                    self_origin: None,
                    elements,
                };
            }
        }
    }
}

/// Dispatch one VM call against the program's remaining budget. Record an
/// executed result even if receiving it took us over the cumulative byte limit.
async fn invoke_step(
    host: &impl Host,
    name: &str,
    args: Value,
    limits: ExecutionLimits,
    run_started: Instant,
    completed: &mut Vec<String>,
    meta: &mut RunOutcomeMeta,
) -> Result<(Value, OriginTree), Value> {
    let deadline = run_started + Duration::from_millis(limits.max_wall_ms);
    if !args.is_object() || json_exceeds_bytes(&args, DEFAULT_MAX_ARG_BYTES) {
        return Err(error("Expected an argument object up to 64 KiB"));
    }
    let arg_bytes = json_byte_len(&args, DEFAULT_MAX_ARG_BYTES + 1);
    if meta.accounting.total_io_bytes.saturating_add(arg_bytes) > limits.max_io_bytes {
        meta.accounting.ceiling_hit = true;
        meta.accounting.elapsed_ms = run_started.elapsed().as_millis() as u64;
        let msg = format!(
            "Program cumulative I/O byte ceiling ({} bytes) exceeded before calling '{name}'",
            limits.max_io_bytes
        );
        meta.accounting.stop_reason = Some(msg.clone());
        return Err(error(&msg));
    }
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        meta.accounting.ceiling_hit = true;
        meta.accounting.elapsed_ms = run_started.elapsed().as_millis() as u64;
        let msg = format!(
            "Program wall-clock ceiling ({}ms) exceeded before calling '{name}'",
            limits.max_wall_ms
        );
        meta.accounting.stop_reason = Some(msg.clone());
        return Err(error(&msg));
    }
    let call_started = Instant::now();
    let data = match tokio::time::timeout(remaining, host.invoke(name, args)).await {
        Ok(Ok(data)) => data,
        Ok(Err(stop)) => {
            meta.accounting.elapsed_ms = run_started.elapsed().as_millis() as u64;
            meta.accounting.stop_reason = Some(format!("stopped at call '{name}'"));
            let (scrubbed, redactions, truncated, byte_size) = scrub_intermediate(&stop);
            let stop_decision = stop
                .get("decision")
                .and_then(Value::as_str)
                .unwrap_or("error")
                .to_string();
            let stop_executed = stop["executed"] == true;
            if meta.accounting.intermediates.len() < MAX_INTERMEDIATE_TRACES {
                meta.accounting.intermediates.push(IntermediateValueTrace {
                    step_index: meta.accounting.intermediates.len(),
                    call_index: None,
                    tool: name.to_owned(),
                    decision: stop_decision.clone(),
                    executed: stop_executed,
                    scrubbed_value: scrubbed.clone(),
                    redaction_count: redactions,
                    truncated,
                    byte_size,
                });
            }
            let stop_msg = stop
                .get("reason")
                .or_else(|| stop.get("error"))
                .and_then(Value::as_str)
                .unwrap_or("Tool call refused or failed")
                .to_string();
            meta.accounting.failure_link = Some(ExpressionFailureLink {
                expression: format!("call(\"{name}\", ...)"),
                error_message: stop_msg,
                origin_call_index: None,
                origin_tool: name.to_owned(),
                origin_decision: stop_decision,
                origin_executed: stop_executed,
                origin_result_scrubbed: scrubbed,
            });
            return Err(stop);
        }
        Err(_) => {
            meta.accounting.ceiling_hit = true;
            meta.accounting.elapsed_ms = run_started.elapsed().as_millis() as u64;
            let msg = format!(
                "Program wall-clock ceiling ({}ms) exceeded during call '{name}'; check audit log before retrying",
                limits.max_wall_ms
            );
            meta.accounting.stop_reason = Some(msg.clone());
            return Err(error(&msg));
        }
    };
    let call_elapsed_ms = call_started.elapsed().as_millis() as u64;
    let result_bytes = json_byte_len(&data, limits.max_io_bytes.saturating_add(1));
    let write = is_write_tool(name);
    let idx = completed.len();
    completed.push(name.to_owned());
    meta.accounting.completed_calls = completed.len();
    if write {
        meta.accounting.completed_writes.push(name.to_owned());
    }
    meta.accounting.total_io_bytes = meta
        .accounting
        .total_io_bytes
        .saturating_add(arg_bytes)
        .saturating_add(result_bytes);
    meta.accounting.partial_results.push(CallRecord {
        index: idx,
        tool: name.to_owned(),
        is_write: write,
        arg_bytes,
        result_bytes,
        elapsed_ms: call_elapsed_ms,
    });
    if meta.accounting.intermediates.len() < MAX_INTERMEDIATE_TRACES {
        let (scrubbed, redactions, truncated, byte_size) = scrub_intermediate(&data);
        meta.accounting.intermediates.push(IntermediateValueTrace {
            step_index: meta.accounting.intermediates.len(),
            call_index: Some(idx),
            tool: name.to_owned(),
            decision: "allowed".into(),
            executed: true,
            scrubbed_value: scrubbed,
            redaction_count: redactions,
            truncated,
            byte_size,
        });
    }
    if meta.accounting.total_io_bytes > limits.max_io_bytes {
        meta.accounting.ceiling_hit = true;
        meta.accounting.elapsed_ms = run_started.elapsed().as_millis() as u64;
        let msg = format!(
            "Program cumulative I/O byte ceiling ({} bytes) exceeded after call '{name}'",
            limits.max_io_bytes
        );
        meta.accounting.stop_reason = Some(msg.clone());
        return Err(error(&msg));
    }
    Ok((data, OriginTree::Leaf(idx)))
}

pub(super) async fn run(
    host: &impl Host,
    args: &Value,
    completed: &mut Vec<String>,
    meta: &mut RunOutcomeMeta,
) -> Result<Value, Value> {
    let run_started = Instant::now();
    let (code, preview, strict_bounds, limits) = parse_exec_args(args)?;
    let ops = parser::parse(code).map_err(|s| error(&s))?;

    // Static pre-execution work analysis: predict tool calls, write operations,
    // loop depth, and fan-out BEFORE executing a single call.
    let prediction = analyze_ops(&ops, limits, strict_bounds);
    meta.prediction = Some(prediction.clone());

    // Validate every literal first. A mistake in a later tool name must not
    // commit an earlier write. Each dispatch still checks current permissions.
    let names: HashSet<String> = host.tool_names().await.map_err(|s| error(&s))?;
    for op in &ops {
        if let Op::Call(name) = op {
            if !names.contains(name) || matches!(name.as_str(), super::EXECUTE | super::SEARCH) {
                return Err(error(&format!(
                    "Unavailable tool {name}. Check otto_search and permissions."
                )));
            }
        }
    }

    if preview {
        meta.preview_only = true;
        return Ok(serde_json::to_value(&prediction).unwrap_or_else(|_| json!({})));
    }

    if let Some(reason) = &prediction.block_reason {
        meta.accounting.ceiling_hit = true;
        meta.accounting.stop_reason = Some(reason.clone());
        return Err(json!({
            "error": reason,
            "prediction": prediction,
        }));
    }

    let deadline = run_started + Duration::from_millis(limits.max_wall_ms);
    let mut stack: Vec<Value> = vec![];
    // Parallel origin tracking (OT-24.10): per-element/per-field tool call origin.
    let mut stack_origins: Vec<OriginTree> = vec![];
    let mut vars: Vec<Value> = vec![];
    let mut var_origins: Vec<OriginTree> = vec![];
    let mut loops: Vec<(std::vec::IntoIter<Value>, OriginTree, usize)> = vec![];
    let mut pc = 0;
    let mut left = limits.max_memory_bytes;
    // Only compiler-produced instructions run here. Each expression pushes
    // exactly one value, each statement consumes its operands.
    let pop = |stack: &mut Vec<Value>,
               origins: &mut Vec<OriginTree>|
     -> Result<(Value, OriginTree), Value> {
        let orig = origins.pop().unwrap_or_default();
        let val = stack
            .pop()
            .ok_or_else(|| error("Internal stack underflow"))?;
        Ok((val, orig))
    };
    let link_failure =
        |meta: &mut RunOutcomeMeta, expression: &str, err_msg: &str, origin: &OriginTree| {
            if let Some(idx) = origin.primary() {
                if let Some(trace) = meta
                    .accounting
                    .intermediates
                    .iter()
                    .find(|t| t.call_index == Some(idx))
                {
                    meta.accounting.failure_link = Some(ExpressionFailureLink {
                        expression: expression.to_string(),
                        error_message: err_msg.to_string(),
                        origin_call_index: Some(idx),
                        origin_tool: trace.tool.clone(),
                        origin_decision: trace.decision.clone(),
                        origin_executed: trace.executed,
                        origin_result_scrubbed: trace.scrubbed_value.clone(),
                    });
                }
            }
        };
    for _ in 0..limits.max_instructions {
        if Instant::now() >= deadline {
            meta.accounting.ceiling_hit = true;
            meta.accounting.elapsed_ms = run_started.elapsed().as_millis() as u64;
            meta.accounting.stop_reason = Some(format!(
                "Program wall-clock ceiling ({}ms) exceeded after {} completed call(s)",
                limits.max_wall_ms,
                completed.len()
            ));
            return Err(error(
                meta.accounting.stop_reason.as_deref().unwrap_or("Timeout"),
            ));
        }
        let Some(op) = ops.get(pc) else {
            return Err(error("Internal program counter out of bounds"));
        };
        pc += 1;
        let (value, value_origin) = match op {
            Op::Const(v) => (v.clone(), OriginTree::None),
            Op::Load(i) => (
                vars.get(*i)
                    .cloned()
                    .ok_or_else(|| error("Internal variable out of bounds"))?,
                var_origins.get(*i).cloned().unwrap_or_default(),
            ),
            Op::Store(i) => {
                vars.truncate(*i);
                var_origins.truncate(*i);
                let (v, orig) = pop(&mut stack, &mut stack_origins)?;
                vars.push(v);
                var_origins.push(orig);
                continue;
            }
            Op::Push(i) => {
                let (v, v_orig) = pop(&mut stack, &mut stack_origins)?;
                charge(&v, 1, &mut left)?;
                let target_origin = var_origins.get(*i).cloned().unwrap_or_default();
                let Some(arr) = vars.get_mut(*i).and_then(Value::as_array_mut) else {
                    link_failure(
                        meta,
                        "push(target, value)",
                        "push needs an array",
                        &target_origin,
                    );
                    return Err(error("push needs an array"));
                };
                let existing_len = arr.len();
                arr.push(v);
                if let Some(slot_orig) = var_origins.get_mut(*i) {
                    slot_orig.push_element(existing_len, v_orig);
                }
                continue;
            }
            Op::Array(n) => {
                let start = stack
                    .len()
                    .checked_sub(*n)
                    .ok_or_else(|| error("Internal stack underflow"))?;
                let orig_start = stack_origins.len().saturating_sub(*n);
                let elements = stack_origins.split_off(orig_start);
                (
                    Value::Array(stack.split_off(start)),
                    OriginTree::Array {
                        self_origin: None,
                        elements,
                    },
                )
            }
            Op::Object(keys) => {
                let start = stack
                    .len()
                    .checked_sub(keys.len())
                    .ok_or_else(|| error("Internal stack underflow"))?;
                let orig_start = stack_origins.len().saturating_sub(keys.len());
                let origs = stack_origins.split_off(orig_start);
                let fields: BTreeMap<String, OriginTree> =
                    keys.iter().cloned().zip(origs).collect();
                (
                    Value::Object(keys.iter().cloned().zip(stack.split_off(start)).collect()),
                    OriginTree::Object {
                        self_origin: None,
                        fields,
                    },
                )
            }
            Op::Index => {
                let (key, _) = pop(&mut stack, &mut stack_origins)?;
                let (mut obj, obj_orig) = pop(&mut stack, &mut stack_origins)?;
                match key {
                    Value::String(k) if obj.is_object() => {
                        let field_orig = obj_orig.index_object(&k);
                        (
                            obj.get_mut(&k).map(Value::take).unwrap_or_default(),
                            field_orig,
                        )
                    }
                    Value::Number(n) if obj.is_array() => match n.as_u64().and_then(|idx| {
                        let i = idx as usize;
                        obj.get_mut(i).map(Value::take).map(|item| (i, item))
                    }) {
                        Some((i, item)) => (item, obj_orig.index_array(i)),
                        None => {
                            let expr = format!("value[{n}]");
                            link_failure(meta, &expr, "Index out of bounds", &obj_orig);
                            return Err(error("Index out of bounds"));
                        }
                    },
                    other => {
                        let expr = match other {
                            Value::String(k) => format!("value.{k}"),
                            _ => format!("value[{other}]"),
                        };
                        link_failure(
                            meta,
                            &expr,
                            "Expected object.field or array[index]",
                            &obj_orig,
                        );
                        return Err(error("Expected object.field or array[index]"));
                    }
                }
            }
            Op::Len => {
                let (target, orig) = pop(&mut stack, &mut stack_origins)?;
                let len = match target {
                    Value::Array(a) => a.len(),
                    Value::Object(o) => o.len(),
                    Value::String(s) => s.chars().count(),
                    _ => {
                        link_failure(
                            meta,
                            "len(value)",
                            "len needs an array, object or string",
                            &orig,
                        );
                        return Err(error("len needs an array, object or string"));
                    }
                };
                (json!(len), orig)
            }
            Op::Equal(eq) => {
                let _ = stack_origins.pop();
                let _ = stack_origins.pop();
                (
                    Value::Bool((stack.pop() == stack.pop()) == *eq),
                    OriginTree::None,
                )
            }
            Op::Branch(to) => {
                let (cond, orig) = pop(&mut stack, &mut stack_origins)?;
                let Some(b) = cond.as_bool() else {
                    link_failure(meta, "if condition", "if needs a boolean", &orig);
                    return Err(error("if needs a boolean"));
                };
                if !b {
                    pc = *to
                }
                continue;
            }
            Op::Jump(to) => {
                pc = *to;
                continue;
            }
            Op::Iter => {
                let (iterable, orig) = pop(&mut stack, &mut stack_origins)?;
                let Value::Array(items) = iterable else {
                    link_failure(meta, "for item in value", "for needs an array", &orig);
                    return Err(error("for needs an array"));
                };
                loops.push((items.into_iter(), orig, 0));
                continue;
            }
            Op::Next(i, to) => {
                vars.truncate(*i);
                var_origins.truncate(*i);
                let Some((iter, orig, idx)) = loops.last_mut() else {
                    return Err(error("Internal loop stack underflow"));
                };
                match iter.next() {
                    Some(item) => {
                        let elem_orig = orig.index_array(*idx);
                        *idx += 1;
                        vars.push(item);
                        var_origins.push(elem_orig);
                    }
                    None => {
                        loops.pop();
                        pc = *to;
                    }
                }
                continue;
            }
            Op::Call(name) => {
                if completed.len() >= limits.max_calls {
                    meta.accounting.ceiling_hit = true;
                    meta.accounting.elapsed_ms = run_started.elapsed().as_millis() as u64;
                    let msg = format!(
                        "Maximum {} calls per execution (ceiling reached; {} partial result(s) recorded)",
                        limits.max_calls,
                        completed.len()
                    );
                    meta.accounting.stop_reason = Some(msg.clone());
                    return Err(error(&msg));
                }
                let (args, _) = pop(&mut stack, &mut stack_origins)?;
                invoke_step(host, name, args, limits, run_started, completed, meta).await?
            }
            Op::Return => {
                let (v, _) = pop(&mut stack, &mut stack_origins)?;
                if json_exceeds_bytes(&v, DEFAULT_MAX_RETURN_BYTES) {
                    return Err(error("Return value exceeds 64 KiB. Select fewer fields."));
                }
                meta.accounting.elapsed_ms = run_started.elapsed().as_millis() as u64;
                return Ok(v);
            }
        };
        charge(&value, 0, &mut left)?;
        stack.push(value);
        stack_origins.push(value_origin);
    }
    meta.accounting.ceiling_hit = true;
    meta.accounting.elapsed_ms = run_started.elapsed().as_millis() as u64;
    meta.accounting.stop_reason = Some("Instruction budget exceeded".into());
    Err(error("Instruction budget exceeded"))
}

fn json_byte_len(v: &Value, cap: usize) -> usize {
    struct CountingWriter {
        written: usize,
        cap: usize,
    }
    impl std::io::Write for CountingWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.written = self.written.saturating_add(buf.len());
            if self.written > self.cap {
                return Err(std::io::Error::other("cap"));
            }
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut w = CountingWriter { written: 0, cap };
    let _ = serde_json::to_writer(&mut w, v);
    w.written
}

/// Returns `true` if compact JSON serialization of `v` would exceed `max_bytes`,
/// aborting immediately at `max_bytes + 1` without allocating a full `String`.
fn json_exceeds_bytes(v: &Value, max_bytes: usize) -> bool {
    json_byte_len(v, max_bytes) > max_bytes
}
