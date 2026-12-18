//! Iterative VM. Charge cumulative materialization, including every variable
//! copy, so even self-appends and nested loops have a fixed upper bound.
mod parser;

use super::Host;
use serde_json::{json, Value};
use std::collections::HashSet;

enum Op {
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

fn error(why: &str) -> Value {
    json!({"error":why})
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

pub(super) async fn run(
    host: &impl Host,
    args: &Value,
    completed: &mut Vec<String>,
) -> Result<Value, Value> {
    let code = args["code"]
        .as_str()
        .filter(|_| args.as_object().is_some_and(|o| o.len() == 1))
        .ok_or_else(|| error("Expected only a code string"))?;
    let ops = parser::parse(code).map_err(|s| error(&s))?;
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
    let mut stack: Vec<Value> = vec![];
    let mut vars: Vec<Value> = vec![];
    let mut loops: Vec<std::vec::IntoIter<Value>> = vec![];
    let mut pc = 0;
    let mut left = 16 * 1024 * 1024;
    // Only compiler-produced instructions run here. Each expression pushes
    // exactly one value, each statement consumes its operands.
    let pop = |stack: &mut Vec<Value>| -> Result<Value, Value> {
        stack.pop().ok_or_else(|| error("Internal stack underflow"))
    };
    for _ in 0..50000 {
        let Some(op) = ops.get(pc) else {
            return Err(error("Internal program counter out of bounds"));
        };
        pc += 1;
        let value = match op {
            Op::Const(v) => v.clone(),
            Op::Load(i) => vars
                .get(*i)
                .cloned()
                .ok_or_else(|| error("Internal variable out of bounds"))?,
            Op::Store(i) => {
                vars.truncate(*i);
                vars.push(pop(&mut stack)?);
                continue;
            }
            Op::Push(i) => {
                let v = pop(&mut stack)?;
                charge(&v, 1, &mut left)?;
                vars.get_mut(*i)
                    .and_then(Value::as_array_mut)
                    .ok_or_else(|| error("push needs an array"))?
                    .push(v);
                continue;
            }
            Op::Array(n) => {
                let start = stack
                    .len()
                    .checked_sub(*n)
                    .ok_or_else(|| error("Internal stack underflow"))?;
                Value::Array(stack.split_off(start))
            }
            Op::Object(keys) => {
                let start = stack
                    .len()
                    .checked_sub(keys.len())
                    .ok_or_else(|| error("Internal stack underflow"))?;
                Value::Object(keys.iter().cloned().zip(stack.split_off(start)).collect())
            }
            Op::Index => {
                let key = pop(&mut stack)?;
                let mut obj = pop(&mut stack)?;
                match key {
                    Value::String(k) if obj.is_object() => {
                        obj.get_mut(k).map(Value::take).unwrap_or_default()
                    }
                    Value::Number(n) if obj.is_array() => n
                        .as_u64()
                        .and_then(|n| obj.get_mut(n as usize))
                        .map(Value::take)
                        .ok_or_else(|| error("Index out of bounds"))?,
                    _ => return Err(error("Expected object.field or array[index]")),
                }
            }
            Op::Len => json!(match pop(&mut stack)? {
                Value::Array(a) => a.len(),
                Value::Object(o) => o.len(),
                Value::String(s) => s.chars().count(),
                _ => return Err(error("len needs an array, object or string")),
            }),
            Op::Equal(eq) => Value::Bool((stack.pop() == stack.pop()) == *eq),
            Op::Branch(to) => {
                if !pop(&mut stack)?
                    .as_bool()
                    .ok_or_else(|| error("if needs a boolean"))?
                {
                    pc = *to
                }
                continue;
            }
            Op::Jump(to) => {
                pc = *to;
                continue;
            }
            Op::Iter => {
                let Value::Array(items) = pop(&mut stack)? else {
                    return Err(error("for needs an array"));
                };
                loops.push(items.into_iter());
                continue;
            }
            Op::Next(i, to) => {
                vars.truncate(*i);
                let Some(iter) = loops.last_mut() else {
                    return Err(error("Internal loop stack underflow"));
                };
                match iter.next() {
                    Some(item) => vars.push(item),
                    None => {
                        loops.pop();
                        pc = *to;
                    }
                }
                continue;
            }
            Op::Call(name) => {
                if completed.len() >= 16 {
                    return Err(error("Maximum 16 calls per execution"));
                }
                let args = pop(&mut stack)?;
                if !args.is_object() || json_exceeds_bytes(&args, 65536) {
                    return Err(error("Expected an argument object up to 64 KiB"));
                }
                let data = host.invoke(name, args).await?;
                completed.push(name.clone());
                data
            }
            Op::Return => {
                let v = pop(&mut stack)?;
                if json_exceeds_bytes(&v, 65536) {
                    return Err(error("Return value exceeds 64 KiB. Select fewer fields."));
                }
                return Ok(v);
            }
        };
        charge(&value, 0, &mut left)?;
        stack.push(value);
    }
    Err(error("Instruction budget exceeded"))
}

/// Returns `true` if compact JSON serialization of `v` would exceed `max_bytes`,
/// aborting immediately at `max_bytes + 1` without allocating a full `String`.
fn json_exceeds_bytes(v: &Value, max_bytes: usize) -> bool {
    struct LimitWriter {
        written: usize,
        limit: usize,
    }
    impl std::io::Write for LimitWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.written = self.written.saturating_add(buf.len());
            if self.written > self.limit {
                return Err(std::io::Error::other("limit"));
            }
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut w = LimitWriter {
        written: 0,
        limit: max_bytes,
    };
    serde_json::to_writer(&mut w, v).is_err()
}
