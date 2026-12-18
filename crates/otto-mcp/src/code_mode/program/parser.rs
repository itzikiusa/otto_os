//! Compile the entire program before the first call. No dynamic tool names,
//! eval, arbitrary functions, recursion or unbounded loops.
use super::{Op, Value};

pub(super) fn parse(code: &str) -> Result<Vec<Op>, String> {
    if code.len() > 16384 {
        return Err("Maximum program size is 16384 bytes".into());
    }
    let mut p = Parser {
        rest: code,
        ops: vec![],
        vars: vec![],
    };
    p.block(0)?;
    if !p.rest.is_empty() || p.ops.is_empty() {
        return Err("Expected a program ending in return <value>;".into());
    }
    Ok(p.ops)
}

struct Parser<'a> {
    rest: &'a str,
    ops: Vec<Op>,
    vars: Vec<&'a str>,
}

impl<'a> Parser<'a> {
    fn take(&mut self, token: &str) -> bool {
        self.rest = self.rest.trim_start();
        if let Some(tail) = self.rest.strip_prefix(token) {
            self.rest = tail;
            true
        } else {
            false
        }
    }
    fn expect(&mut self, token: &str) -> Result<(), String> {
        if self.take(token) {
            Ok(())
        } else {
            Err(format!(
                "Expected {token} with {} bytes remaining",
                self.rest.len()
            ))
        }
    }
    fn ident(&mut self) -> Result<&'a str, String> {
        self.rest = self.rest.trim_start();
        let n = self
            .rest
            .bytes()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == b'_')
            .count();
        if n == 0 || self.rest.as_bytes()[0].is_ascii_digit() {
            return Err("Expected identifier".into());
        }
        let (word, rest) = self.rest.split_at(n);
        self.rest = rest;
        Ok(word)
    }
    fn string(&mut self) -> Result<String, String> {
        self.rest = self.rest.trim_start();
        let mut stream = serde_json::Deserializer::from_str(self.rest).into_iter::<String>();
        let s = stream
            .next()
            .ok_or("Expected string")?
            .map_err(|_| "Expected JSON string")?;
        self.rest = &self.rest[stream.byte_offset()..];
        Ok(s)
    }
    fn var(&self, name: &str) -> Result<usize, String> {
        self.vars
            .iter()
            .rposition(|v| *v == name)
            .ok_or_else(|| format!("Undefined variable {name}"))
    }
    fn block(&mut self, depth: usize) -> Result<(), String> {
        if depth > 24 {
            return Err("Nesting limit exceeded".into());
        }
        let start = self.vars.len();
        let mut returned = false;
        loop {
            self.rest = self.rest.trim_start();
            if depth == 0 && self.rest.is_empty() {
                break;
            }
            if depth > 0 && self.take("}") {
                break;
            }
            match self.ident()? {
                "let" => {
                    let var = self.ident()?;
                    self.expect("=")?;
                    self.expr(depth + 1)?;
                    self.ops.push(Op::Store(self.vars.len()));
                    self.vars.push(var);
                }
                "push" => {
                    self.expect("(")?;
                    let var = self.ident()?;
                    let slot = self.var(var)?;
                    self.expect(",")?;
                    self.expr(depth + 1)?;
                    self.expect(")")?;
                    self.ops.push(Op::Push(slot));
                }
                "if" => {
                    self.expr(depth + 1)?;
                    self.expect("{")?;
                    let cond = self.ops.len();
                    self.ops.push(Op::Branch(0));
                    self.block(depth + 1)?;
                    let jump = self.ops.len();
                    self.ops.push(Op::Jump(0));
                    self.ops[cond] = Op::Branch(self.ops.len());
                    if self.take("else") {
                        self.expect("{")?;
                        self.block(depth + 1)?;
                    }
                    self.ops[jump] = Op::Jump(self.ops.len());
                    continue;
                }
                "for" => {
                    let var = self.ident()?;
                    if self.ident()? != "in" {
                        return Err("Expected in".into());
                    }
                    self.expr(depth + 1)?;
                    self.expect("{")?;
                    self.ops.push(Op::Iter);
                    let head = self.ops.len();
                    self.ops.push(Op::Next(0, 0));
                    let slot = self.vars.len();
                    self.vars.push(var);
                    self.block(depth + 1)?;
                    self.vars.pop();
                    self.ops.push(Op::Jump(head));
                    self.ops[head] = Op::Next(slot, self.ops.len());
                    continue;
                }
                "return" => {
                    self.expr(depth + 1)?;
                    self.ops.push(Op::Return);
                    returned = true;
                    self.take(";");
                    if depth == 0 && !self.rest.trim().is_empty() {
                        return Err("Unexpected code after return".into());
                    }
                    continue;
                }
                _ => return Err("Expected let, if, for, push or return".into()),
            }
            self.expect(";")?;
        }
        self.vars.truncate(start);
        if depth == 0 && !returned {
            return Err("End with return <value>;".into());
        }
        Ok(())
    }

    fn expr(&mut self, depth: usize) -> Result<(), String> {
        if depth > 24 {
            return Err("Nesting limit exceeded".into());
        }
        self.rest = self.rest.trim_start();
        if self.take("{") {
            let mut keys = Vec::new();
            if !self.take("}") {
                loop {
                    let key = if self.rest.trim_start().starts_with('"') {
                        self.string()?
                    } else {
                        self.ident()?.to_string()
                    };
                    if keys.contains(&key) {
                        return Err("Duplicate object key".into());
                    }
                    keys.push(key);
                    self.expect(":")?;
                    self.expr(depth + 1)?;
                    if self.take("}") {
                        break;
                    }
                    self.expect(",")?;
                }
            }
            self.ops.push(Op::Object(keys));
        } else if self.take("[") {
            let mut n = 0;
            if !self.take("]") {
                loop {
                    self.expr(depth + 1)?;
                    n += 1;
                    if self.take("]") {
                        break;
                    }
                    self.expect(",")?;
                }
            }
            self.ops.push(Op::Array(n));
        } else if self.rest.starts_with('"') {
            let s = self.string()?;
            self.ops.push(Op::Const(Value::String(s)));
        } else if self
            .rest
            .starts_with(|c: char| c == '-' || c.is_ascii_digit())
        {
            let n = self
                .rest
                .bytes()
                .take_while(|b| b.is_ascii_digit() || b"-.+eE".contains(b))
                .count();
            let v = serde_json::from_str(&self.rest[..n]).map_err(|_| "Invalid number")?;
            self.rest = &self.rest[n..];
            self.ops.push(Op::Const(v));
        } else {
            let id = self.ident()?;
            match id {
                "true" => self.ops.push(Op::Const(Value::Bool(true))),
                "false" => self.ops.push(Op::Const(Value::Bool(false))),
                "null" => self.ops.push(Op::Const(Value::Null)),
                "call" => {
                    self.expect("(")?;
                    let name = self.string()?;
                    self.expect(",")?;
                    self.expr(depth + 1)?;
                    self.expect(")")?;
                    self.ops.push(Op::Call(name));
                }
                "len" => {
                    self.expect("(")?;
                    self.expr(depth + 1)?;
                    self.expect(")")?;
                    self.ops.push(Op::Len);
                }
                _ => self.ops.push(Op::Load(self.var(id)?)),
            }
        }
        loop {
            if self.take(".") {
                let key = self.ident()?;
                self.ops.push(Op::Const(Value::String(key.to_string())));
                self.ops.push(Op::Index);
            } else if self.take("[") {
                self.expr(depth + 1)?;
                self.expect("]")?;
                self.ops.push(Op::Index);
            } else {
                break;
            }
        }
        if self.take("==") {
            self.expr(depth + 1)?;
            self.ops.push(Op::Equal(true));
        } else if self.take("!=") {
            self.expr(depth + 1)?;
            self.ops.push(Op::Equal(false));
        }
        Ok(())
    }
}
