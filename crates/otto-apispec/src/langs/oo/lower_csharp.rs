//! C# syntax to the shared program model.

use std::rc::Rc;

use super::ir::*;
use super::lower_java::{dotted, parts};
use super::room::Level;
use super::text::{dedent, unescape};
use crate::ast::{self, Lang, Nd};
use crate::text::split_top_level;

struct Low {
    file: Rc<str>,
    pkg: String,
    /// The first namespace of the file, for lookups from its statements.
    main: String,
    imports: Vec<Import>,
    classes: Vec<Rc<Class>>,
    stmts: Vec<Stmt>,
    /// Values on the left of `?.` whose member is being read.
    bound: Vec<Expr>,
}

pub(crate) fn lower(src: String, rel: &str) -> Option<Unit> {
    let file = ast::parse(Lang::CSharp, src, rel, "", false)?;
    let mut low = Low {
        file: Rc::from(rel),
        pkg: String::new(),
        main: String::new(),
        imports: Vec::new(),
        classes: Vec::new(),
        stmts: Vec::new(),
        bound: Vec::new(),
    };
    low.items(&ast::root(&file));
    Some(Unit {
        file: low.file,
        tongue: Tongue::CSharp,
        pkg: low.main,
        imports: low.imports,
        classes: low.classes,
        funcs: Vec::new(),
        fields: Vec::new(),
        stmts: low.stmts,
    })
}

#[derive(Default)]
struct Body {
    fields: Vec<Field>,
    methods: Vec<Rc<Func>>,
    ctors: Vec<Rc<Func>>,
    items: Vec<EnumItem>,
    super_args: Vec<Arg>,
}

impl Low {
    fn items(&mut self, node: &Nd) {
        let Some(_level) = Level::enter(node.line()) else {
            return;
        };
        for kid in parts(node) {
            match kid.kind() {
                "using_directive" => {
                    let alias = kid.field("name").map(|n| n.text().to_owned());
                    let path = kid
                        .kids()
                        .into_iter()
                        .rev()
                        .find(|k| Some(k.text()) != alias.as_deref())
                        .map(|k| k.text().to_owned())
                        .unwrap_or_default();
                    self.imports.push(Import {
                        path,
                        all: alias.is_none(),
                        alias,
                    });
                }
                "namespace_declaration" => {
                    let before = self.pkg.clone();
                    let name = kid.field_text("name");
                    self.pkg = if before.is_empty() {
                        name
                    } else {
                        format!("{before}.{name}")
                    };
                    if self.main.is_empty() {
                        self.main.clone_from(&self.pkg);
                    }
                    if let Some(body) = kid.field("body") {
                        self.items(&body);
                    }
                    self.pkg = before;
                }
                "file_scoped_namespace_declaration" => {
                    self.pkg = kid.field_text("name");
                    self.main.clone_from(&self.pkg);
                    self.items(&kid);
                }
                "global_statement" => {
                    for s in kid.kids() {
                        let mut out = Vec::new();
                        self.stmt(&s, &mut out);
                        self.stmts.extend(out);
                    }
                }
                // Between `#if` and `#endif` they have no node of their own.
                k if k.ends_with("_statement") => {
                    let mut out = Vec::new();
                    self.stmt(&kid, &mut out);
                    self.stmts.extend(out);
                }
                _ => self.class(&kid, None),
            }
        }
    }

    fn class(&mut self, node: &Nd, outer: Option<&str>) {
        let kind = match node.kind() {
            "class_declaration" | "struct_declaration" => Kind::Class,
            "record_declaration" => Kind::Record,
            "interface_declaration" => Kind::Interface,
            "enum_declaration" => Kind::Enum,
            _ => return,
        };
        let Some(_level) = Level::enter(node.line()) else {
            return;
        };
        let (annos, mods) = self.modifiers(node);
        let name = node.field_text("name");
        let fq = match outer {
            Some(outer) => format!("{outer}.{name}"),
            None if self.pkg.is_empty() => name.clone(),
            None => format!("{}.{name}", self.pkg),
        };
        let generics = generics(node);
        let fq = identity(fq, generics.len());
        let mut body = Body::default();
        let mut parents = Vec::new();
        if let Some(list) = node.kid("base_list") {
            for kid in list.kids() {
                if kid.is("argument_list") {
                    body.super_args = self.args(&kid);
                } else if kid.is("primary_constructor_base_type") {
                    parents.extend(kid.field("type").map(|t| ty(&t)));
                    if let Some(args) = kid.kid("argument_list") {
                        body.super_args = self.args(&args);
                    }
                } else {
                    parents.push(ty(&kid));
                }
            }
        }
        if let Some(list) = node.kid("parameter_list") {
            let params = self.params(&list);
            if kind == Kind::Record {
                for p in &params {
                    body.fields.push(Field {
                        name: p.name.clone(),
                        ty: p.ty.clone(),
                        init: p.default.clone(),
                        annos: p.annos.clone(),
                        mods: vec!["public".to_owned()],
                        line: node.line(),
                        doc: None,
                        param: true,
                        optional: p.default.is_some(),
                    });
                }
            }
            body.ctors.push(Rc::new(Func {
                name: name.clone(),
                params,
                ret: None,
                receiver: None,
                generics: Vec::new(),
                body: Some(Vec::new()),
                annos: Vec::new(),
                mods: vec!["primary".to_owned()],
                line: node.line(),
                doc: None,
                owner: Some(fq.clone()),
                file: Rc::clone(&self.file),
                chain: None,
            }));
        }
        if let Some(members) = node.field("body").or_else(|| node.kid("declaration_list")) {
            self.members(&members, &fq, kind, &mut body);
        }
        self.classes.push(Rc::new(Class {
            name,
            fq,
            pkg: self.pkg.clone(),
            outer: outer.map(str::to_owned),
            kind,
            tongue: Tongue::CSharp,
            generics,
            parents,
            super_args: body.super_args,
            annos,
            mods,
            fields: body.fields,
            methods: body.methods,
            ctors: body.ctors,
            inits: Vec::new(),
            items: body.items,
            file: Rc::clone(&self.file),
            line: node.line(),
            doc: summary(node),
        }));
    }

    fn members(&mut self, node: &Nd, fq: &str, kind: Kind, out: &mut Body) {
        let Some(_level) = Level::enter(node.line()) else {
            return;
        };
        for member in parts(node) {
            match member.kind() {
                "field_declaration" => {
                    let (annos, mods) = self.modifiers(&member);
                    let Some(decl) = member.kid("variable_declaration") else {
                        continue;
                    };
                    let of = decl.field("type").map(|t| ty(&t));
                    for v in decl
                        .kids()
                        .into_iter()
                        .filter(|k| k.is("variable_declarator"))
                    {
                        let init = declared_value(&v).map(|e| self.expr(&e));
                        out.fields.push(Field {
                            name: v.field_text("name"),
                            ty: of.clone(),
                            optional: init.is_some(),
                            init,
                            annos: annos.clone(),
                            mods: with(&mods, "field"),
                            line: v.line(),
                            doc: summary(&member),
                            param: false,
                        });
                    }
                }
                "property_declaration" => {
                    let (annos, mut mods) = self.modifiers(&member);
                    if kind == Kind::Interface {
                        mods.push("public".to_owned());
                    }
                    let mut init = member.field("value").inspect(|v| {
                        if v.is("arrow_expression_clause") {
                            mods.push("getter".to_owned());
                        }
                    });
                    if let Some(list) = member.field("accessors") {
                        for a in list.kids() {
                            if a.field_text("name") == "get" {
                                if let Some(b) = a.field("body") {
                                    mods.push("getter".to_owned());
                                    init = Some(b);
                                }
                            }
                        }
                    }
                    let init = init.map(|v| self.body_value(&v));
                    out.fields.push(Field {
                        name: member.field_text("name"),
                        ty: member.field("type").map(|t| ty(&t)),
                        optional: init.is_some(),
                        init,
                        annos,
                        mods,
                        line: member.line(),
                        doc: summary(&member),
                        param: false,
                    });
                }
                "method_declaration" => {
                    let func = self.func(&member, Some(fq));
                    out.methods.push(Rc::new(func));
                }
                "constructor_declaration" => {
                    let mut func = self.func(&member, Some(fq));
                    if let Some(init) = member.kid("constructor_initializer") {
                        if let Some(args) = init.kid("argument_list") {
                            let args = self.args(&args);
                            if init.has_token("base") {
                                out.super_args.clone_from(&args);
                                func.chain = Some(Chain::Parent(args));
                            } else {
                                func.chain = Some(Chain::Own(args));
                            }
                        }
                    }
                    out.ctors.push(Rc::new(func));
                }
                "enum_member_declaration" => {
                    let (annos, _) = self.modifiers(&member);
                    let value = member.field("value").map(|v| Arg {
                        name: None,
                        value: self.expr(&v),
                    });
                    out.items.push(EnumItem {
                        name: member.field_text("name"),
                        args: value.into_iter().collect(),
                        annos,
                    });
                }
                "extension_declaration" => {
                    // `extension(Router app) { void MapIt() }` is `MapIt(this Router app)`.
                    let on = member.kid("receiver_parameter").map(|p| Param {
                        name: p.field_text("name"),
                        ty: p.field("type").map(|t| ty(&t)),
                        mods: vec!["this".to_owned()],
                        ..Param::default()
                    });
                    if let Some(body) = member.kid("extension_body") {
                        let from = out.methods.len();
                        self.members(&body, fq, kind, out);
                        for method in &mut out.methods[from..] {
                            if let (Some(on), Some(func)) = (&on, Rc::get_mut(method)) {
                                if !func.is("static") {
                                    func.params.insert(0, on.clone());
                                    func.mods.push("static".to_owned());
                                }
                            }
                        }
                    }
                }
                _ => self.class(&member, Some(fq)),
            }
        }
    }

    /// A block or `=> value` read as one expression.
    fn body_value(&mut self, node: &Nd) -> Expr {
        if node.is("arrow_expression_clause") {
            if let Some(inner) = node.kids().first() {
                return self.expr(inner);
            }
        }
        if node.is("block") {
            let stmts = self.block(node);
            return Expr::new(node.line(), Ex::Do(stmts));
        }
        self.expr(node)
    }

    fn func(&mut self, node: &Nd, owner: Option<&str>) -> Func {
        let (annos, mods) = self.modifiers(node);
        let body = node.field("body").map(|b| {
            if b.is("block") {
                self.block(&b)
            } else {
                let value = self.body_value(&b);
                vec![Stmt::Expr(Expr::new(b.line(), Ex::Ret(Some(value))))]
            }
        });
        Func {
            name: node.field_text("name"),
            params: node
                .field("parameters")
                .map(|p| self.params(&p))
                .unwrap_or_default(),
            ret: node
                .field("returns")
                .or_else(|| node.field("type"))
                .map(|t| ty(&t)),
            receiver: None,
            generics: generics(node),
            body,
            annos,
            mods,
            line: node.line(),
            doc: summary(node),
            owner: owner.map(str::to_owned),
            file: Rc::clone(&self.file),
            chain: None,
        }
    }

    fn params(&mut self, node: &Nd) -> Vec<Param> {
        let mut out = Vec::new();
        for p in node.kids() {
            if !p.is("parameter") {
                continue;
            }
            let (annos, mods) = self.modifiers(&p);
            let name = p.field("name");
            let of = p.field("type");
            let default = p
                .kids()
                .into_iter()
                .find(|k| {
                    !matches!(k.kind(), "attribute_list" | "modifier")
                        && Some(k) != name.as_ref()
                        && Some(k) != of.as_ref()
                })
                .map(|v| self.expr(&v));
            out.push(Param {
                name: name
                    .map(|n| n.text().trim_start_matches('@').to_owned())
                    .unwrap_or_default(),
                ty: of.map(|t| ty(&t)),
                annos,
                default,
                mods,
            });
        }
        out
    }

    fn modifiers(&mut self, node: &Nd) -> (Vec<Anno>, Vec<String>) {
        let mut annos = Vec::new();
        let mut mods = Vec::new();
        for kid in node.kids() {
            if kid.is("modifier") {
                mods.push(kid.text().to_owned());
            } else if kid.is("attribute_list") {
                for a in kid.kids().into_iter().filter(|a| a.is("attribute")) {
                    annos.push(self.attribute(&a));
                }
            }
        }
        (annos, mods)
    }

    fn attribute(&mut self, node: &Nd) -> Anno {
        let name = node.field("name").map(|n| ty(&n)).unwrap_or_default();
        let mut args = Vec::new();
        if let Some(list) = node.kid("attribute_argument_list") {
            for a in list.kids() {
                let label = a.field("name").map(|n| n.text().to_owned());
                if let Some(value) = a.kids().last() {
                    args.push(Arg {
                        name: label,
                        value: self.expr(value),
                    });
                }
            }
        }
        let simple = name.simple();
        Anno {
            name: simple
                .strip_suffix("Attribute")
                .filter(|s| !s.is_empty())
                .unwrap_or(simple)
                .to_owned(),
            types: name.args.clone(),
            args,
            line: node.line(),
        }
    }

    fn args(&mut self, node: &Nd) -> Vec<Arg> {
        let mut out = Vec::new();
        for a in node.kids() {
            if !a.is("argument") {
                continue;
            }
            let label = a.field("name").map(|n| n.text().to_owned());
            if let Some(value) = a.kids().last() {
                out.push(Arg {
                    name: label,
                    value: self.expr(value),
                });
            }
        }
        out
    }

    fn block(&mut self, node: &Nd) -> Vec<Stmt> {
        let mut out = Vec::new();
        for kid in parts(node) {
            self.stmt(&kid, &mut out);
        }
        out
    }

    fn branch(&mut self, node: &Nd) -> Vec<Stmt> {
        if node.is("block") {
            return self.block(node);
        }
        let mut out = Vec::new();
        self.stmt(node, &mut out);
        out
    }

    fn lets(&mut self, node: &Nd, out: &mut Vec<Stmt>) {
        let of = node
            .field("type")
            .filter(|t| !t.is("implicit_type"))
            .map(|t| ty(&t));
        for v in node
            .kids()
            .into_iter()
            .filter(|k| k.is("variable_declarator"))
        {
            let value = declared_value(&v).map(|e| self.expr(&e));
            // `var (path, handler) = Route();`
            if let (Some(parts), Some(value)) = (v.kid("tuple_pattern"), &value) {
                out.push(Stmt::Unpack(names_in(&parts), value.clone()));
                continue;
            }
            out.push(Stmt::Let {
                name: v.field_text("name"),
                ty: of.clone(),
                value,
            });
        }
    }

    /// Add what a `case` compares with, when it is a plain value.
    fn label(&mut self, node: &Nd, labels: &mut Option<Vec<Expr>>) {
        let plain = match node.is("constant_pattern") {
            true => node.kids().first().map(|k| self.expr(k)),
            false => node.kind().ends_with("_literal").then(|| self.expr(node)),
        };
        match (labels.as_mut(), plain) {
            (Some(list), Some(plain)) => list.push(plain),
            _ => *labels = None,
        }
    }

    fn stmt(&mut self, node: &Nd, out: &mut Vec<Stmt>) {
        let line = node.line();
        let Some(_level) = Level::enter(line) else {
            return;
        };
        match node.kind() {
            "local_declaration_statement" => {
                if let Some(decl) = node.kid("variable_declaration") {
                    self.lets(&decl, out);
                }
            }
            "variable_declaration" => self.lets(node, out),
            "expression_statement" => {
                for kid in node.kids() {
                    let e = self.expr(&kid);
                    out.push(Stmt::Expr(e));
                }
            }
            "if_statement" => {
                let test = match node.field("condition") {
                    Some(c) => self.expr(&c),
                    None => Expr::new(line, Ex::Null),
                };
                let then = node
                    .field("consequence")
                    .map(|c| self.branch(&c))
                    .unwrap_or_default();
                let other = node
                    .field("alternative")
                    .map(|c| self.branch(&c))
                    .unwrap_or_default();
                out.push(Stmt::Expr(Expr::new(line, Ex::If(test, then, other))));
            }
            "foreach_statement" => {
                let body = node
                    .field("body")
                    .map(|b| self.branch(&b))
                    .unwrap_or_default();
                if let Some(over) = node.field("right") {
                    let over = self.expr(&over);
                    let item = node
                        .field("type")
                        .filter(|t| !t.is("implicit_type"))
                        .map(|t| ty(&t));
                    let left = node.field("left");
                    let parts = left.as_ref().map(names_in).unwrap_or_default();
                    if parts.len() > 1 {
                        // `foreach (var (path, handler) in routes)`
                        let whole = "$part".to_owned();
                        let value = Expr::new(line, Ex::Name(whole.clone()));
                        let mut inner = vec![Stmt::Unpack(parts, value)];
                        inner.extend(body);
                        out.push(Stmt::For(whole, None, over, inner));
                        return;
                    }
                    out.push(Stmt::For(node.field_text("left"), item, over, body));
                }
            }
            "for_statement" | "while_statement" | "do_statement" => {
                let mut body = Vec::new();
                for init in node.fields("initializer") {
                    self.stmt(&init, &mut body);
                }
                if let Some(b) = node.field("body") {
                    body.extend(self.branch(&b));
                }
                out.push(Stmt::Loop(body));
            }
            "return_statement" | "yield_statement" => {
                let value = node.kids().first().map(|v| self.expr(v));
                if node.is("yield_statement") && value.is_none() {
                    return;
                }
                out.push(Stmt::Expr(Expr::new(line, Ex::Ret(value))));
            }
            "throw_statement" => {
                if let Some(value) = node.kids().first() {
                    let value = self.expr(value);
                    out.push(Stmt::Expr(Expr::new(line, Ex::Throw(value))));
                }
            }
            "try_statement" => {
                let mut body = node
                    .field("body")
                    .map(|b| self.block(&b))
                    .unwrap_or_default();
                let mut catches = Vec::new();
                for kid in node.kids() {
                    if kid.is("catch_clause") {
                        if let Some(b) = kid.field("body") {
                            catches.push(self.block(&b));
                        }
                    } else if kid.is("finally_clause") {
                        for b in kid.kids() {
                            let last = self.block(&b);
                            body.extend(last);
                        }
                    }
                }
                out.push(Stmt::Expr(Expr::new(line, Ex::Try(body, catches))));
            }
            "using_statement" => {
                for kid in node.kids() {
                    if Some(&kid) != node.field("body").as_ref() {
                        self.stmt(&kid, out);
                    }
                }
                if let Some(b) = node.field("body") {
                    let inner = self.branch(&b);
                    out.push(Stmt::Expr(Expr::new(line, Ex::Do(inner))));
                }
            }
            "block" => {
                let inner = self.block(node);
                out.push(Stmt::Expr(Expr::new(line, Ex::Do(inner))));
            }
            "checked_statement" | "unsafe_statement" | "lock_statement" | "fixed_statement"
            | "labeled_statement" => {
                for kid in node.kids() {
                    self.stmt(&kid, out);
                }
            }
            "local_function_statement" => {
                let func = self.func(node, None);
                out.push(Stmt::Func(Rc::new(func)));
            }
            "switch_statement" => {
                let subject = node.field("value").map(|v| self.expr(&v));
                let mut branches = Vec::new();
                for section in node.field("body").map(|b| b.kids()).unwrap_or_default() {
                    let mut branch = Vec::new();
                    let mut labels = Some(Vec::new());
                    for kid in section.kids() {
                        if kid.kind().ends_with("_statement") || kid.is("block") {
                            self.stmt(&kid, &mut branch);
                        } else {
                            self.label(&kid, &mut labels);
                        }
                    }
                    if !branch.is_empty() {
                        branches.push(Branch {
                            labels,
                            body: branch,
                        });
                    }
                }
                out.push(Stmt::Expr(Expr::new(line, Ex::Pick(subject, branches))));
            }
            "break_statement" | "continue_statement" | "empty_statement" | "goto_statement" => {}
            _ => {
                let e = self.expr(node);
                out.push(Stmt::Expr(e));
            }
        }
    }

    /// The name of a member or a function, with its type arguments.
    fn callee(&mut self, node: &Nd) -> (Option<Expr>, String, Vec<Type>) {
        match node.kind() {
            "generic_name" => {
                let t = ty(node);
                (None, t.name, t.args)
            }
            "member_access_expression" => {
                let target = node.field("expression").map(|e| self.expr(&e));
                let name = node.field("name").map(|n| ty(&n)).unwrap_or_default();
                (target, name.name, name.args)
            }
            "member_binding_expression" => {
                let name = node.field("name").map(|n| ty(&n)).unwrap_or_default();
                (self.bound.last().cloned(), name.name, name.args)
            }
            _ => (None, node.text().to_owned(), Vec::new()),
        }
    }

    fn expr(&mut self, node: &Nd) -> Expr {
        let line = node.line();
        let Some(_level) = Level::enter(line) else {
            return Expr::unknown(line);
        };
        let ex = match node.kind() {
            "string_literal" => {
                let text = node.text().trim_end_matches("u8");
                let inner = text
                    .strip_prefix('"')
                    .and_then(|t| t.strip_suffix('"'))
                    .unwrap_or(text);
                Ex::Str(vec![Piece::Text(unescape(inner))])
            }
            "verbatim_string_literal" => {
                let text = node.text().trim_end_matches("u8");
                let inner = text
                    .strip_prefix("@\"")
                    .and_then(|t| t.strip_suffix('"'))
                    .unwrap_or(text);
                Ex::Str(vec![Piece::Text(inner.replace("\"\"", "\""))])
            }
            "raw_string_literal" => Ex::Str(vec![Piece::Text(
                node.kid("raw_string_content")
                    .map(|c| dedent(c.text()))
                    .unwrap_or_default(),
            )]),
            "character_literal" => {
                Ex::Str(vec![Piece::Text(unescape(node.text().trim_matches('\'')))])
            }
            "interpolated_string_expression" => {
                let verbatim = node.text().starts_with("$@") || node.text().starts_with("@$");
                let mut pieces = Vec::new();
                for kid in node.kids() {
                    match kid.kind() {
                        "interpolation" => {
                            let hole = kid
                                .kids()
                                .into_iter()
                                .find(|k| !k.kind().starts_with("interpolation_"));
                            if let Some(e) = hole {
                                pieces.push(Piece::Hole(self.expr(&e)));
                            }
                        }
                        "string_content" | "escape_sequence" => {
                            let text = kid.text().replace("{{", "{").replace("}}", "}");
                            pieces.push(Piece::Text(if verbatim { text } else { unescape(&text) }));
                        }
                        _ => {}
                    }
                }
                Ex::Str(pieces)
            }
            "integer_literal" => {
                let text = node.text();
                let digits: String = text.chars().filter(char::is_ascii_digit).collect();
                if text.starts_with("0x") || text.starts_with("0X") {
                    let hex: String = text[2..].chars().filter(char::is_ascii_hexdigit).collect();
                    i64::from_str_radix(&hex, 16).map_or(Ex::Float, Ex::Int)
                } else {
                    digits.parse().map_or(Ex::Float, Ex::Int)
                }
            }
            "real_literal" => Ex::Float,
            "boolean_literal" => Ex::Bool(node.text() == "true"),
            "null_literal" => Ex::Null,
            "identifier" => match node.text() {
                "this" | "base" => Ex::This,
                name => Ex::Name(name.trim_start_matches('@').to_owned()),
            },
            "this" | "base" => Ex::This,
            "generic_name" => Ex::Name(ty(node).name),
            "predefined_type" => Ex::Name(node.text().to_owned()),
            "qualified_name" | "alias_qualified_name" => {
                return dotted(line, &node.text().replace("::", "."))
            }
            "member_access_expression" | "member_binding_expression" => match self.callee(node) {
                (Some(target), name, _) => Ex::Member(target, name),
                (None, name, _) => Ex::Name(name),
            },
            "conditional_access_expression" => {
                let Some(target) = node.field("condition") else {
                    return Expr::new(line, Ex::Null);
                };
                let bound = self.expr(&target);
                self.bound.push(bound);
                let inner = node
                    .kids()
                    .into_iter()
                    .find(|k| *k != target)
                    .map(|k| self.expr(&k));
                self.bound.pop();
                match inner {
                    Some(e) => return e,
                    None => Ex::Null,
                }
            }
            "element_access_expression" => {
                let index: Vec<Expr> = node
                    .field("subscript")
                    .map(|s| self.args(&s).into_iter().map(|a| a.value).collect())
                    .unwrap_or_default();
                match node.field("expression") {
                    Some(target) => Ex::Index(self.expr(&target), index),
                    None => Ex::Null,
                }
            }
            "invocation_expression" => {
                let args = node
                    .field("arguments")
                    .map(|a| self.args(&a))
                    .unwrap_or_default();
                let Some(function) = node.field("function") else {
                    return Expr::new(line, Ex::Null);
                };
                if matches!(
                    function.kind(),
                    "identifier"
                        | "generic_name"
                        | "member_access_expression"
                        | "member_binding_expression"
                ) {
                    let (recv, name, types) = self.callee(&function);
                    // `nameof(Order.Id)` is the text "Id".
                    if let (None, "nameof", [only]) = (&recv, name.as_str(), args.as_slice()) {
                        if let Some(text) = only.value.tail() {
                            let text = Piece::Text(text.to_owned());
                            return Expr::new(line, Ex::Str(vec![text]));
                        }
                    }
                    // The call is where its name is, which matters in long chains.
                    let at = function
                        .field("name")
                        .map_or_else(|| function.line(), |n| n.line());
                    return Expr::new(
                        at,
                        Ex::Call(Call {
                            recv,
                            name,
                            types,
                            args,
                        }),
                    );
                }
                Ex::Invoke(self.expr(&function), args)
            }
            "object_creation_expression" | "implicit_object_creation_expression" => {
                let made = node.field("type").map(|t| ty(&t)).unwrap_or_default();
                let args = node
                    .field("arguments")
                    .or_else(|| node.kid("argument_list"))
                    .map(|a| self.args(&a))
                    .unwrap_or_default();
                let mut init = Vec::new();
                let mut items = Vec::new();
                if let Some(list) = node
                    .field("initializer")
                    .or_else(|| node.kid("initializer_expression"))
                {
                    for kid in list.kids() {
                        if kid.is("assignment_expression") {
                            let (Some(l), Some(r)) = (kid.field("left"), kid.field("right")) else {
                                continue;
                            };
                            // `["/x"] = handler` is an entry of a dictionary.
                            let key = match l.kind() {
                                "element_binding_expression"
                                | "implicit_element_access"
                                | "bracketed_argument_list" => key_in(&l),
                                _ => None,
                            };
                            match key {
                                Some(key) => {
                                    let entry = vec![self.expr(&key), self.expr(&r)];
                                    items.push(Expr::new(line, Ex::List(entry)));
                                }
                                None => init.push((l.text().to_owned(), self.expr(&r))),
                            }
                        } else {
                            items.push(self.expr(&kid));
                        }
                    }
                }
                Ex::New(New {
                    ty: made,
                    args,
                    init,
                    items,
                    body: None,
                })
            }
            "anonymous_object_creation_expression" => Ex::Object(self.anonymous(node)),
            "tuple_expression" => {
                let parts = node.kids();
                let parts = parts.iter().filter_map(|a| match a.is("argument") {
                    true => a.kids().last().cloned(),
                    false => Some(a.clone()),
                });
                let items = parts.map(|p| self.expr(&p)).collect();
                Ex::New(New {
                    ty: Type::plain("ValueTuple"),
                    args: Vec::new(),
                    init: Vec::new(),
                    items,
                    body: None,
                })
            }
            "initializer_expression" | "collection_expression" => {
                let mut out = Vec::new();
                for kid in node.kids() {
                    if kid.is("collection_element")
                        || kid.is("expression_element")
                        || kid.is("spread_element")
                    {
                        for inner in kid.kids() {
                            if inner.is("expression_element") || inner.is("spread_element") {
                                out.extend(inner.kids().iter().map(|k| self.expr(k)));
                            } else {
                                out.push(self.expr(&inner));
                            }
                        }
                    } else {
                        out.push(self.expr(&kid));
                    }
                }
                Ex::List(out)
            }
            "array_creation_expression" | "implicit_array_creation_expression" => {
                match node.kid("initializer_expression") {
                    Some(list) => return self.expr(&list),
                    None => Ex::Other(Vec::new()),
                }
            }
            "lambda_expression" | "anonymous_method_expression" => {
                let mut params = Vec::new();
                for p in node.fields("parameters") {
                    match p.kind() {
                        "parameter_list" => params.extend(self.params(&p)),
                        "implicit_parameter" => params.push(Param {
                            name: p.text().to_owned(),
                            ..Param::default()
                        }),
                        _ => {}
                    }
                }
                let body = node
                    .field("body")
                    .or_else(|| node.kid("block"))
                    .map(|b| {
                        if b.is("block") {
                            self.block(&b)
                        } else {
                            let value = self.expr(&b);
                            vec![Stmt::Expr(Expr::new(b.line(), Ex::Ret(Some(value))))]
                        }
                    })
                    .unwrap_or_default();
                let (annos, _) = self.modifiers(node);
                Ex::Lambda(Rc::new(Lambda {
                    params,
                    body,
                    line,
                    annos,
                }))
            }
            "typeof_expression" => {
                Ex::TypeOf(node.field("type").map(|t| ty(&t)).unwrap_or_default())
            }
            "cast_expression" => match (node.field("value"), node.field("type")) {
                (Some(v), Some(t)) => Ex::Cast(self.expr(&v), ty(&t)),
                _ => Ex::Null,
            },
            "as_expression" => match (node.field("left"), node.field("right")) {
                (Some(v), Some(t)) => Ex::Cast(self.expr(&v), ty(&t)),
                _ => Ex::Null,
            },
            "await_expression"
            | "parenthesized_expression"
            | "postfix_unary_expression"
            | "checked_expression"
            | "ref_expression"
            | "declaration_expression" => match node.kids().last() {
                Some(inner) => return self.expr(inner),
                None => Ex::Null,
            },
            "prefix_unary_expression" => match node.kids().last() {
                Some(inner) => {
                    let inner = self.expr(inner);
                    match &*inner.ex {
                        Ex::Int(n) if node.has_token("-") => Ex::Int(-n),
                        _ if node.has_token("!") => {
                            Ex::Infix(inner, "==".to_owned(), Expr::new(line, Ex::Bool(false)))
                        }
                        _ => Ex::Other(vec![inner.clone()]),
                    }
                }
                None => Ex::Null,
            },
            "conditional_expression" => {
                let test = match node.field("condition") {
                    Some(c) => self.expr(&c),
                    None => Expr::new(line, Ex::Null),
                };
                let then = node
                    .field("consequence")
                    .map(|c| vec![Stmt::Expr(self.expr(&c))])
                    .unwrap_or_default();
                let other = node
                    .field("alternative")
                    .map(|c| vec![Stmt::Expr(self.expr(&c))])
                    .unwrap_or_default();
                Ex::If(test, then, other)
            }
            "switch_expression" => {
                let mut subject = None;
                let mut branches = Vec::new();
                for kid in node.kids() {
                    if kid.is("switch_expression_arm") {
                        if let Some((value, tests)) = kid.kids().split_last() {
                            let mut labels = Some(Vec::new());
                            for test in tests.iter().filter(|t| !t.is("discard")) {
                                self.label(test, &mut labels);
                            }
                            branches.push(Branch {
                                labels,
                                body: vec![Stmt::Expr(self.expr(value))],
                            });
                        }
                    } else {
                        subject = Some(self.expr(&kid));
                    }
                }
                Ex::Pick(subject, branches)
            }
            "binary_expression" => match (node.field("left"), node.field("right")) {
                (Some(l), Some(r)) => {
                    let l = self.expr(&l);
                    let r = self.expr(&r);
                    let op = node.field_text("operator");
                    if op == "??" {
                        Ex::Else(l, r)
                    } else {
                        Ex::Infix(l, op, r)
                    }
                }
                _ => Ex::Null,
            },
            "is_pattern_expression" => match (node.field("expression"), node.field("pattern")) {
                (Some(value), Some(pattern)) => {
                    let value = self.expr(&value);
                    return self.matched(&value, &pattern);
                }
                _ => Ex::Null,
            },
            "assignment_expression" => match (node.field("left"), node.field("right")) {
                (Some(l), Some(r)) => {
                    let l = self.expr(&l);
                    let r = self.expr(&r);
                    Ex::Assign(l, node.field_text("operator"), r)
                }
                _ => Ex::Null,
            },
            "throw_expression" => match node.kids().first() {
                Some(e) => Ex::Throw(self.expr(e)),
                None => Ex::Null,
            },
            "with_expression" => match node.kids().first() {
                Some(e) => return self.expr(e),
                None => Ex::Null,
            },
            "expression_element" | "argument" => match node.kids().last() {
                Some(e) => return self.expr(e),
                None => Ex::Null,
            },
            _ => Ex::Other(node.kids().iter().map(|k| self.expr(k)).collect()),
        };
        Expr::new(line, ex)
    }

    /// `value is { Scheme: "x", Length: > 3 } y` as the comparisons it stands for.
    fn matched(&mut self, value: &Expr, pattern: &Nd) -> Expr {
        let line = pattern.line();
        let Some(_level) = Level::enter(line) else {
            return Expr::unknown(line);
        };
        let kids = pattern.kids();
        let mut parts = Vec::new();
        match pattern.kind() {
            "constant_pattern" => {
                if let Some(given) = kids.first() {
                    let given = self.expr(given);
                    let equal = Ex::Infix(value.clone(), "==".to_owned(), given);
                    return Expr::new(line, equal);
                }
            }
            "parenthesized_pattern" => {
                if let Some(kid) = kids.first() {
                    return self.matched(value, kid);
                }
            }
            "negated_pattern" => {
                if let Some(kid) = kids.first() {
                    let inner = self.matched(value, kid);
                    let no = Expr::new(line, Ex::Bool(false));
                    return Expr::new(line, Ex::Infix(inner, "==".to_owned(), no));
                }
            }
            "and_pattern" | "or_pattern" => {
                let op = if pattern.is("and_pattern") {
                    "&&"
                } else {
                    "||"
                };
                let all = kids.iter().map(|k| self.matched(value, k)).collect();
                if let Some(whole) = joined(all, op) {
                    return whole;
                }
            }
            "recursive_pattern" => {
                let clauses = kids.iter().filter(|k| k.is("property_pattern_clause"));
                for part in clauses.flat_map(|c| c.kids()) {
                    let inner = part.kids();
                    if let [name, .., below] = inner.as_slice() {
                        // `{ Headers.Accept: "x" }` names a property of a property.
                        let on = name.text().split('.').fold(value.clone(), |on, name| {
                            Expr::new(line, Ex::Member(on, name.trim().to_owned()))
                        });
                        parts.push(self.matched(&on, below));
                    }
                }
            }
            _ => {}
        }
        // `x is string text` gives the value a name.
        if let Some(name) = pattern.field("name") {
            let mut given = value.clone();
            if let Some(t) = pattern.field("type") {
                given = Expr::new(line, Ex::Cast(given, ty(&t)));
            }
            let name = Expr::new(line, Ex::Name(name.text().to_owned()));
            parts.push(Expr::new(line, Ex::Assign(name, "=".to_owned(), given)));
        } else if parts.is_empty() {
            parts.push(value.clone());
        } else if let Some(whole) = joined(parts.clone(), "&&") {
            return whole;
        }
        Expr::new(line, Ex::Other(parts))
    }

    /// `new { id = x, order.Total }`. The tree does not say which children are
    /// names, so the text between the commas decides.
    fn anonymous(&mut self, node: &Nd) -> Vec<(String, Expr)> {
        let text = node.text();
        let inner = text
            .split_once('{')
            .map(|(_, rest)| rest.trim_end().trim_end_matches('}'))
            .unwrap_or("");
        let mut kids = node.kids().into_iter();
        let mut out = Vec::new();
        for part in split_top_level(inner, b',') {
            if part.is_empty() {
                continue;
            }
            let named = part.split_once('=').and_then(|(name, rest)| {
                let name = name.trim().trim_start_matches('@');
                let plain = !name.is_empty()
                    && name.chars().all(|c| c.is_alphanumeric() || c == '_')
                    && !rest.starts_with(['=', '>']);
                plain.then(|| name.to_owned())
            });
            if named.is_some() {
                kids.next();
            }
            let Some(value) = kids.next() else { break };
            let value = self.expr(&value);
            let name = named.or_else(|| value.tail().map(str::to_owned));
            if let Some(name) = name {
                out.push((name, value));
            }
        }
        out
    }
}

/// Conditions that hold together or one instead of the other.
fn joined(parts: Vec<Expr>, op: &str) -> Option<Expr> {
    let both = |l: Expr, r: Expr| Expr::new(l.line, Ex::Infix(l, op.to_owned(), r));
    parts.into_iter().reduce(both)
}

fn with(mods: &[String], extra: &str) -> Vec<String> {
    let mut out = mods.to_vec();
    out.push(extra.to_owned());
    out
}

/// The value of `name = value`.
fn declared_value(node: &Nd) -> Option<Nd> {
    let name = node.field("name");
    node.kids()
        .into_iter()
        .find(|k| Some(k) != name.as_ref() && !k.is("bracketed_argument_list"))
}

/// The text of a `/// <summary>` comment.
fn summary(node: &Nd) -> Option<String> {
    let doc = node.doc()?;
    let body = match doc.split_once("<summary>") {
        Some((_, rest)) => rest.split("</summary>").next().unwrap_or(rest),
        None if doc.contains('<') => return None,
        None => &doc,
    };
    let text = body.split_whitespace().collect::<Vec<_>>().join(" ");
    (!text.is_empty()).then_some(text)
}

fn ty(node: &Nd) -> Type {
    let Some(_level) = Level::enter(node.line()) else {
        return Type::default();
    };
    match node.kind() {
        "generic_name" => {
            let mut out = Type::default();
            for kid in node.kids() {
                if kid.is("type_argument_list") {
                    out.args = kid.kids().iter().map(ty).collect();
                } else {
                    out.name = kid.text().to_owned();
                }
            }
            out
        }
        "qualified_name" | "alias_qualified_name" => {
            let name = node.field("name").map(|n| ty(&n)).unwrap_or_default();
            let left = node
                .field("qualifier")
                .or_else(|| node.field("alias"))
                .map(|q| ty(&q))
                .unwrap_or_default();
            // `Ep.Req<Order>.Res<Receipt>` has arguments in the middle.
            let left = if left.args.is_empty() {
                left.name
            } else {
                let args: Vec<&str> = left.args.iter().map(|a| a.name.as_str()).collect();
                format!("{}<{}>", left.name, args.join(","))
            };
            Type::of(&format!("{left}.{}", name.name), name.args)
        }
        "nullable_type" => {
            let mut inner = node.field("type").map(|t| ty(&t)).unwrap_or_default();
            inner.nullable = true;
            inner
        }
        "array_type" => Type::array(node.field("type").map(|t| ty(&t)).unwrap_or_default()),
        "ref_type" | "scoped_type" | "pointer_type" => {
            node.kids().last().map(ty).unwrap_or_default()
        }
        "tuple_type" => {
            let mut out = Type::plain("{}");
            for (i, e) in node.kids().iter().enumerate() {
                let name = e.field_text("name");
                out.fields.push((
                    if name.is_empty() {
                        format!("item{}", i + 1)
                    } else {
                        name
                    },
                    e.field("type").map(|t| ty(&t)).unwrap_or_default(),
                ));
            }
            out
        }
        _ => Type::plain(node.text()),
    }
}

fn generics(node: &Nd) -> Vec<String> {
    node.field("type_parameters")
        .or_else(|| node.kid("type_parameter_list"))
        .map(|list| {
            list.kids()
                .iter()
                .map(|p| p.field_text("name"))
                .filter(|n| !n.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// What stands in the brackets of `["/x"]`.
fn key_in(node: &Nd) -> Option<Nd> {
    let mut at = node.kids().first()?.clone();
    while matches!(at.kind(), "bracketed_argument_list" | "argument") {
        let inner = at.kids().first()?.clone();
        at = inner;
    }
    Some(at)
}

/// The names in `(path, handler)`, `var (path, handler)` or
/// `(string path, Delegate handler)`.
fn names_in(node: &Nd) -> Vec<String> {
    let text = node.text().trim();
    let text = text.strip_prefix("var").unwrap_or(text).trim();
    let inner = text.strip_prefix('(').and_then(|t| t.strip_suffix(')'));
    let Some(inner) = inner else {
        return Vec::new();
    };
    let name = |part: &str| part.split_whitespace().last().unwrap_or("_").to_owned();
    split_top_level(inner, b',').into_iter().map(name).collect()
}
