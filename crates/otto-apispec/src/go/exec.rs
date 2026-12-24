//! Runs Go statements on the values the evaluator knows. A condition it cannot
//! decide is followed both ways, and what each way leaves behind is joined.

use std::rc::Rc;

use super::eval::{component, Env, Interp, Shared, State, MAX_ITEMS, MAX_NESTED};
use super::stdlib;
use super::types::Ty;
use super::value::{FnVal, Val, K};
use super::{value_specs, GoRepo};
use crate::ast::Nd;

/// Most turns of a loop that counts, and of any loop in a handler.
const MAX_LOOP: usize = 600;
/// Deepest chain of calls that is followed.
const MAX_DEPTH: usize = 40;

/// How a statement ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Flow {
    Next,
    Break,
    Continue,
    Return,
}

pub(super) fn holds_router(val: &Val) -> bool {
    fn inside(val: &Val, depth: u8) -> bool {
        match &val.k {
            K::Router(_) => true,
            K::Struct { fields, .. } if depth < 3 => {
                fields.iter().any(|(_, v)| inside(v, depth + 1))
            }
            K::Shared(cell) if depth < 3 => inside(&cell.borrow(), depth),
            _ => false,
        }
    }
    inside(val, 0) || stdlib::router_type(&val.ty).is_some()
}

impl Interp<'_> {
    /// Run a block in its own scope.
    pub fn block(&mut self, env: &mut Env, n: &Nd) -> Flow {
        let mark = env.vars.len();
        let flow = self.statements(env, n);
        env.vars.truncate(mark);
        flow
    }

    fn statements(&mut self, env: &mut Env, n: &Nd) -> Flow {
        for kid in n.kids() {
            let flow = if kid.is("statement_list") {
                self.statements(env, &kid)
            } else {
                self.stmt(env, &kid)
            };
            if flow != Flow::Next {
                return flow;
            }
        }
        Flow::Next
    }

    pub fn stmt(&mut self, env: &mut Env, n: &Nd) -> Flow {
        if self.nested >= MAX_NESTED {
            self.reached("depth of nested statements", Some(n));
            return Flow::Return;
        }
        if !self.spend() {
            return Flow::Return;
        }
        self.nested += 1;
        let flow = self.one_statement(env, n);
        self.nested -= 1;
        flow
    }

    fn one_statement(&mut self, env: &mut Env, n: &Nd) -> Flow {
        match n.kind() {
            "block" => return self.block(env, n),
            "statement_list" => return self.statements(env, n),
            "expression_statement" => {
                if let Some(expr) = n.kids().first() {
                    self.eval(env, expr);
                    if expr.is("call_expression") {
                        let name = expr.field_text("function");
                        if matches!(
                            name.as_str(),
                            "panic" | "os.Exit" | "log.Fatal" | "log.Fatalf"
                        ) {
                            return Flow::Return;
                        }
                    }
                }
            }
            "return_statement" => {
                self.return_values(env, n);
                return Flow::Return;
            }
            "if_statement" => return self.if_stmt(env, n),
            "for_statement" => return self.for_stmt(env, n),
            "expression_switch_statement" => return self.switch(env, n),
            "type_switch_statement" => return self.type_switch(env, n),
            "select_statement" => return self.select(env, n),
            "short_var_declaration" => self.assignment(env, n, true),
            "assignment_statement" => self.assignment(env, n, false),
            "inc_statement" | "dec_statement" => {
                if let Some(target) = n.kids().first() {
                    let val = self.eval(env, target);
                    let step = if n.is("inc_statement") { 1 } else { -1 };
                    let next = match val.as_int() {
                        Some(i) => Val::int(i.wrapping_add(step)).typed(val.ty),
                        None => Val::of(val.ty),
                    };
                    self.store(env, target, next);
                }
            }
            "var_declaration" => {
                for spec in n.kids() {
                    if spec.is("var_spec_list") {
                        for inner in spec.kids() {
                            self.local_values(env, &inner, 0, None);
                        }
                    } else {
                        self.local_values(env, &spec, 0, None);
                    }
                }
            }
            "const_declaration" => {
                let mut above: Option<Nd> = None;
                for (iota, spec) in n.kids().into_iter().enumerate() {
                    let repeat = if spec.field("value").is_none() {
                        above.clone()
                    } else {
                        None
                    };
                    self.local_values(env, &spec, iota as i64, repeat.as_ref());
                    if repeat.is_none() {
                        above = Some(spec);
                    }
                }
            }
            "type_declaration" => {
                for spec in n.kids() {
                    if let Some(body) = spec.field("type") {
                        let ty = self.repo.ty(&body, &env.binds);
                        let mut binds = env.binds.as_ref().clone();
                        binds.push((spec.field_text("name"), ty));
                        env.binds = Rc::new(binds);
                    }
                }
            }
            "go_statement" => {
                if let Some(call) = n.kids().first() {
                    self.eval(env, call);
                }
            }
            "defer_statement" => {
                // Deferred clean-up may answer after a panic, which is not one
                // of the replies the handler chooses.
                if let Some(call) = n.kids().first() {
                    let rec = self.rec.take();
                    self.eval(env, call);
                    self.rec = rec;
                }
            }
            "send_statement" => {
                if let (Some(chan), Some(value)) = (n.field("channel"), n.field("value")) {
                    let chan = self.eval(env, &chan);
                    let value = self.eval(env, &value);
                    if let K::Chan(id) = chan.k {
                        if let Some(sent) = self.chans.get_mut(id) {
                            sent.push(value);
                        }
                    }
                }
            }
            "labeled_statement" => {
                if let Some(inner) = n.kids().last() {
                    if !inner.is("label_name") {
                        return self.stmt(env, inner);
                    }
                }
            }
            "break_statement" => return Flow::Break,
            "continue_statement" => return Flow::Continue,
            _ => {}
        }
        Flow::Next
    }

    fn return_values(&mut self, env: &mut Env, n: &Nd) {
        let exprs = n
            .kids()
            .first()
            .map(|list| {
                if list.is("expression_list") {
                    list.kids()
                } else {
                    vec![list.clone()]
                }
            })
            .unwrap_or_default();
        let val = match exprs.len() {
            0 => {
                // Named results.
                let named: Vec<Val> = env
                    .vars
                    .iter()
                    .filter(|(n, _)| n.starts_with("return "))
                    .filter_map(|(n, _)| env.get(n.trim_start_matches("return ")).cloned())
                    .collect();
                match named.len() {
                    0 => return,
                    1 => named.into_iter().next().unwrap_or_else(Val::unknown),
                    _ => Val::with(Ty::Unknown, K::Tuple(Rc::new(named))),
                }
            }
            1 => self.eval(env, &exprs[0]),
            _ => {
                let vals = exprs.iter().map(|e| self.eval(env, e)).collect();
                Val::with(Ty::Unknown, K::Tuple(Rc::new(vals)))
            }
        };
        if let Some(returns) = self.returns.last_mut() {
            if returns.len() < 200 {
                returns.push(val);
            }
        }
    }

    /// Run alternatives from the same state and join the ones that go on.
    /// `skip` adds the case where none of them runs.
    fn alternatives(
        &mut self,
        env: &mut Env,
        skip: Option<Env>,
        paths: Vec<Env>,
        mut run: impl FnMut(&mut Self, &mut Env, usize) -> Flow,
    ) -> Flow {
        let before = self.st.clone();
        let may_skip = skip.is_some();
        let mut joined: Option<(Env, State)> = skip.map(|e| (e, before.clone()));
        let mut ends: Vec<Flow> = Vec::new();
        let mut left: Vec<Vec<(Shared, Val)>> = Vec::new();
        for (i, mut path) in paths.into_iter().enumerate() {
            self.st = before.clone();
            self.forks.push(self.changes.len());
            let flow = run(self, &mut path, i);
            left.push(self.take_back());
            ends.push(flow);
            // A loop left on only one of the paths may still go on.
            if flow != Flow::Return {
                joined = Some(match joined {
                    None => (path, self.st.clone()),
                    Some((e, s)) => (Env::merge(e, path), State::merge(s, self.st.clone())),
                });
            }
        }
        // Paths that end here count only when no other goes on.
        let goes_on = joined.is_some();
        let mut kept = ends.iter().map(|end| !goes_on || *end != Flow::Return);
        left.retain(|_| kept.next().unwrap_or(true));
        if may_skip {
            left.push(Vec::new());
        }
        self.join_changes(&left);
        match joined {
            None => {
                self.st = before;
                Flow::Return
            }
            Some((out, st)) => {
                let mark = env.vars.len();
                *env = out;
                env.vars.truncate(mark);
                self.st = st;
                let same = ends.first().copied().unwrap_or(Flow::Next);
                if !may_skip && same != Flow::Return && ends.iter().all(|e| *e == same) {
                    same
                } else {
                    Flow::Next
                }
            }
        }
    }

    /// Undo what the path that ends now did to shared structs, and say how it
    /// left them.
    fn take_back(&mut self) -> Vec<(Shared, Val)> {
        let mark = self.forks.pop().unwrap_or(0).min(self.changes.len());
        let changed = self.changes.split_off(mark);
        let undo = |(cell, old): (Shared, Val)| {
            let new = cell.replace(old);
            (cell, new)
        };
        changed.into_iter().map(undo).collect()
    }

    /// Leave shared structs as any of the paths left them.
    fn join_changes(&mut self, paths: &[Vec<(Shared, Val)>]) {
        let mut done: Vec<Shared> = Vec::new();
        for (cell, _) in paths.iter().flatten() {
            if done.iter().any(|c| Rc::ptr_eq(c, cell)) {
                continue;
            }
            done.push(Rc::clone(cell));
            let old = cell.borrow().clone();
            let mut all: Option<Val> = None;
            for path in paths {
                let now = path.iter().find(|(c, _)| Rc::ptr_eq(c, cell));
                let now = now.map_or(&old, |(_, val)| val);
                all = Some(all.map_or_else(|| now.clone(), |a| a.joined(now)));
            }
            if let Some(all) = all {
                self.write(cell, all);
            }
        }
    }

    fn if_stmt(&mut self, env: &mut Env, n: &Nd) -> Flow {
        let mark = env.vars.len();
        if let Some(init) = n.field("initializer") {
            self.stmt(env, &init);
        }
        let (Some(condition), Some(then)) = (n.field("condition"), n.field("consequence")) else {
            return Flow::Next;
        };
        let otherwise = n.field("alternative");
        let known = self.eval(env, &condition).as_bool();
        let flow = match known {
            Some(true) => self.block(env, &then),
            Some(false) => match &otherwise {
                Some(alternative) => self.stmt(env, alternative),
                None => Flow::Next,
            },
            None => {
                let mut yes = env.clone();
                let mut no = env.clone();
                self.narrow(&mut yes, &condition, true);
                self.narrow(&mut no, &condition, false);
                match otherwise {
                    Some(alternative) => {
                        let branches = [then, alternative];
                        self.alternatives(env, None, vec![yes, no], |me, path, i| {
                            me.stmt(path, &branches[i])
                        })
                    }
                    None => self.alternatives(env, Some(no), vec![yes], |me, path, _| {
                        me.block(path, &then)
                    }),
                }
            }
        };
        env.vars.truncate(mark);
        flow
    }

    /// What a decided condition says about the variables it tests.
    fn narrow(&mut self, env: &mut Env, condition: &Nd, holds: bool) {
        match condition.kind() {
            "parenthesized_expression" => {
                let inner = condition.kids().into_iter().next();
                if let Some(inner) = inner.filter(|_| self.nested < MAX_NESTED) {
                    self.nested += 1;
                    self.narrow(env, &inner, holds);
                    self.nested -= 1;
                }
            }
            "unary_expression" if condition.field_text("operator") == "!" => {
                let inner = condition.field("operand");
                if let Some(inner) = inner.filter(|_| self.nested < MAX_NESTED) {
                    self.nested += 1;
                    self.narrow(env, &inner, !holds);
                    self.nested -= 1;
                }
            }
            "binary_expression" => {
                let (Some(left), Some(right)) = (condition.field("left"), condition.field("right"))
                else {
                    return;
                };
                let equal = match condition.field_text("operator").as_str() {
                    "&&" | "||" if self.nested >= MAX_NESTED => return,
                    "&&" if holds => {
                        self.nested += 1;
                        self.narrow(env, &left, true);
                        self.narrow(env, &right, true);
                        self.nested -= 1;
                        return;
                    }
                    "||" if !holds => {
                        self.nested += 1;
                        self.narrow(env, &left, false);
                        self.narrow(env, &right, false);
                        self.nested -= 1;
                        return;
                    }
                    "==" => holds,
                    "!=" => !holds,
                    _ => return,
                };
                if left.is("identifier") {
                    let other = self.eval(env, &right);
                    narrow_variable(env, left.text(), &other, equal);
                }
            }
            "identifier" => {
                narrow_variable(env, condition.text(), &Val::bool(true), holds);
            }
            _ => {}
        }
    }

    fn for_stmt(&mut self, env: &mut Env, n: &Nd) -> Flow {
        let Some(body) = n.field("body") else {
            return Flow::Next;
        };
        let mark = env.vars.len();
        let head = n.kids().into_iter().find(|k| !k.is("block"));
        let flow = match head {
            Some(range) if range.is("range_clause") => self.range(env, &range, &body),
            Some(clause) if clause.is("for_clause") => self.counted(env, &clause, &body),
            Some(condition) => {
                if self.eval(env, &condition).as_bool() == Some(false) {
                    Flow::Next
                } else {
                    self.maybe_once(env, &body)
                }
            }
            // `for {` is left by a break or a return inside it.
            None => {
                let flow = self.block(env, &body);
                if flow == Flow::Return {
                    Flow::Return
                } else {
                    Flow::Next
                }
            }
        };
        env.vars.truncate(mark);
        flow
    }

    /// A body that runs any number of times, read once.
    fn maybe_once(&mut self, env: &mut Env, body: &Nd) -> Flow {
        let skip = env.clone();
        let path = env.clone();
        self.alternatives(env, Some(skip), vec![path], |me, path, _| {
            me.block(path, body)
        });
        Flow::Next
    }

    fn counted(&mut self, env: &mut Env, clause: &Nd, body: &Nd) -> Flow {
        if let Some(init) = clause.field("initializer") {
            self.stmt(env, &init);
        }
        let start = env.clone();
        let found = self.log.regs.len() + self.log.needs.len();
        for _ in 0..MAX_LOOP {
            let go_on = match clause.field("condition") {
                Some(condition) => self.eval(env, &condition).as_bool(),
                None => None,
            };
            match go_on {
                Some(false) => return Flow::Next,
                None => return self.maybe_once(env, body),
                Some(true) => {}
            }
            match self.block(env, body) {
                Flow::Return => return Flow::Return,
                Flow::Break => return Flow::Next,
                _ => {}
            }
            if let Some(update) = clause.field("update") {
                self.stmt(env, &update);
            }
            if self.steps == 0 {
                return Flow::Return;
            }
        }
        if self.log.regs.len() + self.log.needs.len() != found {
            self.reached("number of turns of a loop", Some(clause));
            return Flow::Next;
        }
        // Nothing is lost when the body is read once for any turn: what the
        // loop changes is then not known.
        let mut any = start;
        for (slot, (_, now)) in any.vars.iter_mut().zip(&env.vars) {
            if !slot.1.same(now) {
                slot.1 = Val::of(now.ty.clone());
            }
        }
        *env = any;
        self.maybe_once(env, body)
    }

    fn range(&mut self, env: &mut Env, clause: &Nd, body: &Nd) -> Flow {
        let Some(right) = clause.field("right") else {
            return Flow::Next;
        };
        let over = self.eval(env, &right);
        let names: Vec<Nd> = clause
            .field("left")
            .map(|l| {
                if l.is("expression_list") {
                    l.kids()
                } else {
                    vec![l]
                }
            })
            .unwrap_or_default();
        let declares = clause.has_token(":=");
        let versions = over.options();
        // `for i := range rows` looks the item up by its place, which is only
        // the same item within one version.
        let by_place = declares && names.len() == 1 && right.is("identifier");
        if by_place && versions.len() > 1 && versions.iter().all(|v| matches!(v.k, K::List(_))) {
            return self.range_versions(env, &right, &over, &names, body);
        }
        // A list that differs by path: every item of every version may appear.
        let mut items: Option<Vec<(Val, Val)>> = None;
        let mut complete = versions.len() == 1;
        for version in &versions {
            let found: Vec<(Val, Val)> = match &version.k {
                // A sequence gives its items alone.
                K::List(list) if is_sequence(&version.ty) => {
                    list.iter().map(|v| (v.clone(), Val::unknown())).collect()
                }
                K::List(list) => list
                    .iter()
                    .enumerate()
                    .map(|(i, v)| (Val::int(i as i64), v.clone()))
                    .collect(),
                K::Map(entries) => entries.as_ref().clone(),
                K::Int(count) if (0..=MAX_LOOP as i64).contains(count) => {
                    (0..*count).map(|i| (Val::int(i), Val::unknown())).collect()
                }
                K::Nil => Vec::new(),
                _ => {
                    complete = false;
                    continue;
                }
            };
            let all = items.get_or_insert_with(Vec::new);
            for item in found {
                if versions.len() == 1 || !all.iter().any(|(_, v)| v.same(&item.1)) {
                    all.push(item);
                }
            }
        }
        // A handler does not answer differently after so many turns; a table of
        // routes counts to the last row.
        let most = if self.rec.is_some() {
            MAX_LOOP
        } else {
            MAX_ITEMS
        };
        let long = items.as_ref().is_some_and(|i| i.len() > most);
        if long && self.rec.is_none() {
            self.reached("number of turns of a loop", Some(clause));
        }
        let walked = items.filter(|i| (!i.is_empty() || complete) && !(long && self.rec.is_some()));
        if let Some(items) = walked {
            for (key, value) in items.into_iter().take(most) {
                let mark = env.vars.len();
                self.loop_vars(env, &names, declares, key, value);
                let flow = self.block(env, body);
                env.vars.truncate(mark);
                match flow {
                    Flow::Return => return Flow::Return,
                    Flow::Break => break,
                    _ => {}
                }
            }
            return Flow::Next;
        }
        let shape = self.repo.underlying(over.ty.base());
        let (key, value) = match &shape {
            Ty::Slice(elem) => (Val::of(Ty::Basic("int")), Val::of((**elem).clone())),
            Ty::Map(k, v) => (Val::of((**k).clone()), Val::of((**v).clone())),
            Ty::Basic("string") => (Val::of(Ty::Basic("int")), Val::of(Ty::Basic("rune"))),
            _ => match over.k {
                K::Chan(id) => {
                    let sent = self.chans.get(id).cloned().unwrap_or_default();
                    (Val::one_of(sent), Val::unknown())
                }
                _ => (Val::unknown(), Val::unknown()),
            },
        };
        let mark = env.vars.len();
        self.loop_vars(env, &names, declares, key, value);
        self.maybe_once(env, body);
        env.vars.truncate(mark);
        Flow::Next
    }

    /// Walk each version of a list that differs by path, with the variable
    /// holding only that version; an item they share is walked once.
    fn range_versions(
        &mut self,
        env: &mut Env,
        list: &Nd,
        over: &Val,
        names: &[Nd],
        body: &Nd,
    ) -> Flow {
        let mut walked: Vec<Val> = Vec::new();
        for version in over.options() {
            let K::List(items) = &version.k else {
                continue;
            };
            self.store(env, list, version.clone());
            for (i, item) in items.iter().enumerate() {
                if walked.iter().any(|w| w.same(item)) {
                    continue;
                }
                if walked.len() >= MAX_LOOP {
                    if self.rec.is_none() {
                        self.reached("number of turns of a loop", Some(list));
                    }
                    break;
                }
                walked.push(item.clone());
                let mark = env.vars.len();
                self.loop_vars(env, names, true, Val::int(i as i64), Val::unknown());
                let flow = self.block(env, body);
                env.vars.truncate(mark);
                match flow {
                    Flow::Return => {
                        self.store(env, list, over.clone());
                        return Flow::Return;
                    }
                    Flow::Break => break,
                    _ => {}
                }
            }
        }
        self.store(env, list, over.clone());
        Flow::Next
    }

    fn loop_vars(&mut self, env: &mut Env, names: &[Nd], declares: bool, key: Val, value: Val) {
        for (name, val) in names.iter().zip([key, value]) {
            if declares {
                env.declare(name.text(), val);
            } else {
                self.store(env, name, val);
            }
        }
    }

    fn switch(&mut self, env: &mut Env, n: &Nd) -> Flow {
        let mark = env.vars.len();
        if let Some(init) = n.field("initializer") {
            self.stmt(env, &init);
        }
        let subject = n.field("value").map(|v| (v.clone(), self.eval(env, &v)));
        let cases: Vec<Nd> = n
            .kids()
            .into_iter()
            .filter(|k| k.is("expression_case") || k.is("default_case"))
            .collect();
        let mut open: Vec<Nd> = Vec::new();
        let mut decided = false;
        for case in cases.iter().filter(|c| c.is("expression_case")) {
            let tests = case.field("value").map(|v| v.kids()).unwrap_or_default();
            let mut verdict = Some(false);
            for test in &tests {
                let val = self.eval(env, test);
                let holds = match &subject {
                    Some((_, on)) => decide_equal(on, &val),
                    None => val.as_bool(),
                };
                match holds {
                    Some(true) => {
                        verdict = Some(true);
                        break;
                    }
                    None => verdict = None,
                    Some(false) => {}
                }
            }
            match verdict {
                Some(true) => {
                    open.push(case.clone());
                    decided = true;
                    break;
                }
                None => open.push(case.clone()),
                Some(false) => {}
            }
        }
        let mut skip = None;
        if !decided {
            match cases.iter().find(|c| c.is("default_case")) {
                Some(default) => open.push(default.clone()),
                None => skip = Some(env.clone()),
            }
        }
        let flow = match (open.len(), &skip) {
            (0, _) => Flow::Next,
            (1, None) => self.case_body(env, &open[0]),
            _ => {
                let mut paths = Vec::new();
                for case in &open {
                    let mut path = env.clone();
                    let tests = case.field("value").map(|v| v.kids()).unwrap_or_default();
                    match (&subject, tests.as_slice()) {
                        (Some((on, _)), [only]) if on.is("identifier") => {
                            let val = self.eval(&mut path, only);
                            narrow_variable(&mut path, on.text(), &val, true);
                        }
                        (None, [only]) => self.narrow(&mut path, only, true),
                        _ => {}
                    }
                    paths.push(path);
                }
                self.alternatives(env, skip, paths, |me, path, i| me.case_body(path, &open[i]))
            }
        };
        env.vars.truncate(mark);
        after_switch(flow)
    }

    /// Statements of a `case`, without its tests.
    fn case_body(&mut self, env: &mut Env, case: &Nd) -> Flow {
        let mark = env.vars.len();
        let mut flow = Flow::Next;
        for kid in case.kids() {
            if kid.is("statement_list") {
                flow = self.statements(env, &kid);
            }
        }
        env.vars.truncate(mark);
        // `break` only leaves the switch.
        if flow == Flow::Break {
            Flow::Next
        } else {
            flow
        }
    }

    fn type_switch(&mut self, env: &mut Env, n: &Nd) -> Flow {
        let mark = env.vars.len();
        if let Some(init) = n.field("initializer") {
            self.stmt(env, &init);
        }
        let subject = n
            .field("value")
            .map_or_else(Val::unknown, |v| self.eval(env, &v));
        let alias = n
            .field("alias")
            .and_then(|a| {
                if a.is("expression_list") {
                    a.kids().into_iter().next()
                } else {
                    Some(a)
                }
            })
            .map(|a| a.text().to_owned());
        let cases: Vec<Nd> = n
            .kids()
            .into_iter()
            .filter(|k| k.is("type_case") || k.is("default_case"))
            .collect();
        let mut paths = Vec::new();
        for case in &cases {
            let mut path = env.clone();
            if let Some(alias) = &alias {
                let types = case.fields("type");
                let val = if let [only] = types.as_slice() {
                    let ty = self.repo.ty(only, &path.binds);
                    subject.clone().typed(ty)
                } else {
                    subject.clone()
                };
                path.declare(alias, val);
            }
            paths.push(path);
        }
        let skip = cases
            .iter()
            .all(|c| !c.is("default_case"))
            .then(|| env.clone());
        let flow = self.alternatives(env, skip, paths, |me, path, i| {
            me.case_body(path, &cases[i])
        });
        env.vars.truncate(mark);
        after_switch(flow)
    }

    fn select(&mut self, env: &mut Env, n: &Nd) -> Flow {
        let cases: Vec<Nd> = n
            .kids()
            .into_iter()
            .filter(|k| k.is("communication_case") || k.is("default_case"))
            .collect();
        let paths = vec![env.clone(); cases.len()];
        let flow = self.alternatives(env, None, paths, |me, path, i| {
            if let Some(comm) = cases[i].field("communication") {
                if comm.is("receive_statement") {
                    me.assignment(path, &comm, true);
                } else {
                    me.stmt(path, &comm);
                }
            }
            me.case_body(path, &cases[i])
        });
        after_switch(flow)
    }

    fn assignment(&mut self, env: &mut Env, n: &Nd, declares: bool) {
        let Some(right) = n.field("right") else {
            return;
        };
        let targets = n
            .field("left")
            .map(|l| {
                if l.is("expression_list") {
                    l.kids()
                } else {
                    vec![l]
                }
            })
            .unwrap_or_default();
        let exprs = if right.is("expression_list") {
            right.kids()
        } else {
            vec![right]
        };
        let vals = if exprs.len() == targets.len() {
            exprs.iter().map(|e| self.eval(env, e)).collect()
        } else {
            self.unpack(env, &exprs, targets.len())
        };
        let op = n.field_text("operator");
        for (target, val) in targets.iter().zip(vals) {
            let val = copied(val);
            if declares {
                // `:=` reuses a variable only when it is in this same scope;
                // shadowing instead is the same for what follows here.
                if target.is("identifier") {
                    env.declare(target.text(), val);
                }
                continue;
            }
            if op == "+=" {
                let old = self.eval(env, target);
                let next = match (&old.k, &val.k) {
                    (K::Str(a), K::Str(b)) => Val::str(format!("{a}{b}")).typed(old.ty.clone()),
                    (K::Int(a), K::Int(b)) => Val::int(a.wrapping_add(*b)).typed(old.ty.clone()),
                    _ => Val::of(old.ty.clone()),
                };
                self.store(env, target, next);
            } else if op.len() > 1 {
                let old = self.eval(env, target);
                self.store(env, target, Val::of(old.ty));
            } else {
                self.store(env, target, val);
            }
        }
    }

    /// Several values from one expression.
    fn unpack(&mut self, env: &mut Env, exprs: &[Nd], count: usize) -> Vec<Val> {
        let Some(expr) = exprs.first() else {
            return Vec::new();
        };
        if expr.is("index_expression") && count == 2 {
            if let (Some(base), Some(key)) = (expr.field("operand"), expr.field("index")) {
                let base = self.eval(env, &base);
                let key = self.eval(env, &key);
                let (val, present) = self.item(&base, &key);
                let ok = present.map_or_else(|| Val::of(Ty::Basic("bool")), Val::bool);
                return vec![val, ok];
            }
        }
        let val = self.eval(env, expr);
        if count == 2 && (expr.is("type_assertion_expression") || expr.is("unary_expression")) {
            return vec![val, Val::of(Ty::Basic("bool"))];
        }
        (0..count).map(|i| component(&val, i)).collect()
    }

    /// Write a value to a variable, field, element or pointer.
    pub fn store(&mut self, env: &mut Env, target: &Nd, val: Val) {
        match target.kind() {
            "identifier" => {
                let name = target.text();
                if name == "_" {
                    return;
                }
                if let Some(old) = env.get(name) {
                    let val = self.as_type(val, &old.ty.clone());
                    env.assign(name, val);
                } else {
                    let pkg = env.file.pkg.clone();
                    let old = self.member(&pkg, name, target);
                    let val = match old {
                        Some(old) => self.as_type(val, &old.ty),
                        None => val,
                    };
                    self.writes += 1;
                    self.globals.insert((pkg, name.to_owned()), val);
                }
            }
            "selector_expression" => {
                let (Some(owner), Some(field)) = (target.field("operand"), target.field("field"))
                else {
                    return;
                };
                if let Some(pkg) = self.package_name(env, &owner) {
                    if self.rec.is_none() && self.repo.is_own(&pkg) {
                        let name = field.text().to_owned();
                        let val = match self.member(&pkg, &name, target) {
                            Some(old) => self.as_type(val, &old.ty),
                            None => val,
                        };
                        self.writes += 1;
                        self.globals.insert((pkg, name), val);
                    }
                    return;
                }
                let mut base = self.eval(env, &owner);
                if let K::Shared(cell) = &base.k {
                    if self.rec.is_none() {
                        let declared = self.repo.field_type(&base.ty, field.text());
                        let val = match declared {
                            Some(ty) => self.as_type(val, &ty),
                            None => val,
                        };
                        let next = cell.borrow().set_field(field.text(), val);
                        self.write(cell, next);
                        return;
                    }
                    // A request does not change what the next one finds.
                    base = base.real();
                }
                if let K::Router(router) = &base.k {
                    // `e.HTTPErrorHandler = ...`
                    if field.text() == "HTTPErrorHandler" {
                        if let Some(app) = self.log.apps.get_mut(router.app as usize) {
                            app.error_handler = Some(val);
                        }
                    }
                    return;
                }
                if matches!(base.k, K::Struct { .. } | K::None) && !base.is_blank() {
                    let declared = self.repo.field_type(&base.ty, field.text());
                    let val = match declared {
                        Some(ty) => self.as_type(val, &ty),
                        None => val,
                    };
                    let next = base.set_field(field.text(), val);
                    self.store(env, &owner, next);
                }
            }
            "index_expression" => {
                let (Some(owner), Some(index)) = (target.field("operand"), target.field("index"))
                else {
                    return;
                };
                if owner.is("selector_expression") && owner.field_text("field") == "Data" {
                    let holder = owner.field("operand").map(|o| self.eval(env, &o));
                    if holder.is_some_and(|h| matches!(h.k, K::Ctx(super::value::Fw::Controller))) {
                        let key = self.eval(env, &index);
                        if let Some(key) = key.as_str().map(str::to_owned) {
                            self.st.data.retain(|(k, _)| *k != key);
                            self.st.data.push((key, val));
                        }
                        return;
                    }
                }
                let base = self.eval(env, &owner);
                let key = self.eval(env, &index);
                let next = match (&base.k, &key.k) {
                    (K::List(items), K::Int(i)) => {
                        let mut items = items.as_ref().clone();
                        if let Some(slot) = usize::try_from(*i).ok().and_then(|i| items.get_mut(i))
                        {
                            *slot = val;
                        }
                        Val {
                            k: K::List(Rc::new(items)),
                            ..base.clone()
                        }
                    }
                    (K::Map(entries), _) if entries.len() >= MAX_ITEMS => {
                        self.reached("size of a map", Some(target));
                        Val::of(base.ty.clone())
                    }
                    (K::Map(_), _) => base.set_key(key, val),
                    _ => return,
                };
                self.store(env, &owner, next);
            }
            "unary_expression" | "parenthesized_expression" => {
                let inner = target
                    .field("operand")
                    .or_else(|| target.kids().into_iter().next());
                if let Some(inner) = inner {
                    if target.is("unary_expression") && self.rec.is_none() {
                        if let K::Shared(cell) = self.eval(env, &inner).k {
                            self.write(&cell, val.real());
                            return;
                        }
                    }
                    self.store(env, &inner, val);
                }
            }
            _ => {}
        }
    }

    fn local_values(&mut self, env: &mut Env, spec: &Nd, iota: i64, repeat: Option<&Nd>) {
        let decls = value_specs(spec, iota, spec.is("const_spec"), repeat);
        let mark = env.vars.len();
        env.declare("iota", Val::int(iota));
        let mut out = Vec::new();
        for decl in &decls {
            let ty = decl.ty.as_ref().map(|t| self.repo.ty(t, &env.binds));
            let val = match &decl.value {
                Some(value) => {
                    let all = self.eval(env, value);
                    let val = if decl.names > 1 {
                        component(&all, decl.index)
                    } else {
                        all
                    };
                    match &ty {
                        Some(ty) => self.as_type(val, ty),
                        None => val,
                    }
                }
                None => match &ty {
                    Some(ty) => self.made_router(ty).unwrap_or_else(|| self.zero(ty)),
                    None => Val::unknown(),
                },
            };
            out.push((decl.name.clone(), val));
        }
        env.vars.truncate(mark);
        for (name, val) in out {
            env.declare(&name, val);
        }
    }

    /// Whether a call is still within the limits. `again` is how often the
    /// function is being evaluated already.
    fn may_enter(&mut self, f: &Rc<FnVal>, again: usize, site: Option<&Nd>, args: &[Val]) -> bool {
        let at = site.unwrap_or(&f.node);
        // `group("/seeds", func() { … })` inside another group is no recursion.
        let fresh = |v: &Val| {
            let inner = v.func().map(|f| f.node.id());
            inner.is_some_and(|id| !self.active.contains(&id))
        };
        let nested = self.rec.is_none() && args.iter().any(fresh);
        if again >= 2 && !nested {
            // Two turns show what a handler takes and answers. Routes are
            // another matter: every turn may add its own, if it did so before or
            // has a router to add it to.
            let id = f.node.id();
            let began = self.active.iter().position(|a| *a == id);
            let began = began.and_then(|i| self.began.get(i));
            let adds = began.is_some_and(|b| self.log.regs.len() > *b)
                || args.iter().chain(f.recv.as_ref()).any(holds_router);
            if self.rec.is_none() && adds && self.log.leads.contains(&f.node.id()) {
                self.reached("turns of a function that calls itself", Some(at));
            }
            return false;
        }
        if self.active.len() >= MAX_DEPTH {
            self.reached("depth of calls", Some(at));
            return false;
        }
        self.spend()
    }

    /// Follow a call into the function's body.
    pub fn call_fn(&mut self, f: &Rc<FnVal>, args: Vec<Val>, site: Option<&Nd>) -> Val {
        let arg_types: Vec<Ty> = args.iter().map(|a| a.ty.clone()).collect();
        let mut binds = f.binds.as_ref().clone();
        binds.extend(
            self.repo
                .infer(&f.node, &arg_types, &f.targs)
                .iter()
                .cloned(),
        );
        let binds = Rc::new(binds);
        let result = self.repo.result_type(&f.node, &binds);
        let id = f.node.id();
        let again = self.active.iter().filter(|a| **a == id).count();
        let body = f.node.field("body");
        let follow = body.is_some() && self.may_enter(f, again, site, &args);
        let (Some(body), true) = (body, follow) else {
            self.last_recv = None;
            self.last_param = None;
            return Val::of(result);
        };
        let mut env = Env::new(&f.node.f, Rc::clone(&binds));
        // The marks of an enclosing function's named results stay behind.
        env.vars.extend(
            f.captured
                .iter()
                .filter(|(n, _)| !n.starts_with("return "))
                .map(|(n, v)| (n.clone(), v.clone())),
        );
        let recv_name = f
            .node
            .field("receiver")
            .and_then(|r| r.kids().into_iter().next())
            .map(|p| p.field_text("name"))
            .unwrap_or_default();
        if let Some(recv) = &f.recv {
            // A method on the value itself works on a copy.
            let pointer = f.node.field("receiver").is_some_and(|r| {
                let param = r.kids().into_iter().next();
                param.is_some_and(|p| p.field("type").is_some_and(|t| t.is("pointer_type")))
            });
            let recv = if pointer { recv.clone() } else { recv.real() };
            env.declare(&recv_name, recv);
        }
        let params = GoRepo::params(&f.node);
        let mut args = args.into_iter();
        for (name, ty, variadic) in &params {
            let ty = ty.as_ref().map_or(Ty::Unknown, |t| self.repo.ty(t, &binds));
            let val = if *variadic {
                let rest: Vec<Val> = args.by_ref().collect();
                let list = Ty::Slice(Rc::new(ty));
                match rest.as_slice() {
                    // `f(xs...)` passes the list itself.
                    [only] if matches!(only.ty, Ty::Tuple(_)) => Val::of(list),
                    [Val {
                        k: K::Tuple(items), ..
                    }] => Val::with(list, K::List(Rc::clone(items))),
                    _ => Val::with(list, K::List(Rc::new(rest))),
                }
            } else {
                match args.next() {
                    Some(arg) => copied(self.as_type(arg, &ty)),
                    None => Val::of(ty),
                }
            };
            env.declare(name, val);
        }
        if let Some(results) = f.node.field("result") {
            if results.is("parameter_list") {
                for param in results.kids() {
                    let ty = param
                        .field("type")
                        .map_or(Ty::Unknown, |t| self.repo.ty(&t, &binds));
                    for name in param.fields("name") {
                        let zero = self.zero(&ty);
                        env.declare(name.text(), zero);
                        // Marks the name for a bare return.
                        env.declare(&format!("return {}", name.text()), Val::unknown());
                    }
                }
            }
        }
        self.active.push(id);
        self.began.push(self.log.regs.len());
        if self.rec.is_none() && self.log.visited.insert(id) {
            self.entered.push(id);
        }
        if let Some(site) = site {
            self.sites.push(site.clone());
        }
        self.returns.push(Vec::new());
        self.statements(&mut env, &body);
        let returned = self.returns.pop().unwrap_or_default();
        if site.is_some() {
            self.sites.pop();
        }
        self.active.pop();
        self.began.pop();
        self.followed = true;
        self.last_param = params.first().and_then(|(name, ..)| env.get(name).cloned());
        self.last_recv = f.recv.as_ref().and_then(|_| {
            (!recv_name.is_empty())
                .then(|| env.get(&recv_name).cloned())
                .flatten()
        });
        if returned.is_empty() {
            return Val::of(result);
        }
        let mut out: Vec<Val> = Vec::new();
        for val in returned {
            let val = self.with_result(val, &result);
            if !out.iter().any(|v| v.same(&val)) {
                out.push(val);
            }
        }
        Val::one_of(out)
    }

    /// Fill in what the declared result type says about a returned value.
    fn with_result(&self, val: Val, declared: &Ty) -> Val {
        match (declared, &val.k) {
            (Ty::Tuple(types), K::Tuple(parts)) => {
                let parts = parts
                    .iter()
                    .zip(types.iter())
                    .map(|(p, t)| self.as_type(p.clone(), t))
                    .collect();
                Val {
                    ty: declared.clone(),
                    k: K::Tuple(Rc::new(parts)),
                    at: None,
                    src: None,
                }
            }
            (Ty::Tuple(_), _) => Val {
                ty: if val.ty.is_unknown() {
                    declared.clone()
                } else {
                    val.ty.clone()
                },
                ..val
            },
            _ => self.as_type(val, declared),
        }
    }
}

/// `iter.Seq`, which `strings.SplitSeq` and the like return.
fn is_sequence(ty: &Ty) -> bool {
    ty.named()
        .is_some_and(|t| t.pkg == "iter" && t.name == "Seq")
}

/// What assigning a value gives: a struct is copied, a pointer is not.
fn copied(val: Val) -> Val {
    if matches!(
        (&val.k, &val.ty),
        (K::Shared(_), Ty::Named(_) | Ty::Struct(..))
    ) {
        return val.real();
    }
    val
}

/// After a switch a `continue` still applies to the loop around it.
fn after_switch(flow: Flow) -> Flow {
    if flow == Flow::Break {
        Flow::Next
    } else {
        flow
    }
}

/// Whether two values are equal, when that can be told.
fn decide_equal(a: &Val, b: &Val) -> Option<bool> {
    let mut verdicts = a.options().into_iter().map(|a| match (&a.k, &b.k) {
        (K::Str(x), K::Str(y)) => Some(x == y),
        (K::Int(x), K::Int(y)) => Some(x == y),
        (K::Bool(x), K::Bool(y)) => Some(x == y),
        (K::Nil, K::Nil) => Some(true),
        (K::Nil, K::Struct { .. }) | (K::Struct { .. }, K::Nil) => Some(false),
        _ => None,
    });
    let first = verdicts.next()??;
    verdicts.all(|v| v == Some(first)).then_some(first)
}

/// Keep only the alternatives of a variable that agree with a test.
fn narrow_variable(env: &mut Env, name: &str, other: &Val, equal: bool) {
    let Some(val) = env.get(name).cloned() else {
        return;
    };
    let options = val.options();
    if options.len() == 1 {
        // An unknown value equal to a known one is that value.
        let simple = matches!(other.k, K::Str(_) | K::Int(_) | K::Bool(_) | K::Nil);
        if equal && simple && matches!(val.k, K::None) {
            let next = Val {
                k: other.k.clone(),
                ..val
            };
            env.assign(name, next);
        }
        return;
    }
    let kept: Vec<Val> = options
        .into_iter()
        .filter(|v| {
            let same = match (&v.k, &other.k) {
                // Sending a reply gives an error only when it fails.
                (K::Sent, K::Nil) => Some(false),
                _ => decide_equal(v, other),
            };
            same.is_none_or(|s| s == equal)
        })
        .collect();
    if !kept.is_empty() {
        env.assign(name, Val::one_of(kept));
    }
}
