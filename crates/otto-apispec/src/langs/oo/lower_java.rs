//! Java syntax to the shared program model.

use std::rc::Rc;

use super::ir::*;
use super::room::{cut, Level, MAX_WRAPS};
use super::text::unescape;
use crate::ast::{self, Lang, Nd};

const MODS: &[&str] = &[
    "public",
    "private",
    "protected",
    "static",
    "final",
    "abstract",
    "default",
    "sealed",
];

struct Low {
    file: Rc<str>,
    pkg: String,
    classes: Vec<Rc<Class>>,
}

pub(crate) fn lower(src: String, rel: &str) -> Option<Unit> {
    let file = ast::parse(Lang::Java, src, rel, "", false)?;
    let root = ast::root(&file);
    let mut low = Low {
        file: Rc::from(rel),
        pkg: String::new(),
        classes: Vec::new(),
    };
    let mut imports = Vec::new();
    let mut funcs = Vec::new();
    for kid in parts(&root) {
        match kid.kind() {
            // A file whose class is left out.
            "method_declaration" => funcs.push(Rc::new(Func {
                owner: None,
                ..low.method(&kid, "")
            })),
            "package_declaration" => {
                if let Some(name) = kid
                    .kids()
                    .into_iter()
                    .find(|k| k.is("scoped_identifier") || k.is("identifier"))
                {
                    low.pkg = squeeze(name.text());
                }
            }
            "import_declaration" => {
                if let Some(name) = kid
                    .kids()
                    .into_iter()
                    .find(|k| k.is("scoped_identifier") || k.is("identifier"))
                {
                    imports.push(Import {
                        path: squeeze(name.text()),
                        alias: None,
                        all: kid.kid("asterisk").is_some(),
                    });
                }
            }
            _ => low.class(&kid, None),
        }
    }
    Some(Unit {
        file: Rc::clone(&low.file),
        tongue: Tongue::Java,
        pkg: low.pkg.clone(),
        imports,
        classes: low.classes,
        funcs,
        fields: Vec::new(),
        stmts: Vec::new(),
    })
}

/// The declarations or statements in a node. Those between `#if` and `#endif`
/// count, and so do the ones the grammar found in text it could not place.
pub(super) fn parts(node: &Nd) -> Vec<Nd> {
    let Some(_level) = Level::enter(node.line()) else {
        return Vec::new();
    };
    let test = node
        .field("condition")
        .filter(|_| node.kind().starts_with("preproc_"));
    let mut out = Vec::new();
    for kid in node.kids() {
        match kid.kind() {
            _ if test.as_ref() == Some(&kid) => {}
            "ERROR" | "preproc_if" | "preproc_elif" | "preproc_else" => out.extend(parts(&kid)),
            _ => out.push(kid),
        }
    }
    out
}

fn squeeze(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

/// Members gathered from a class body.
#[derive(Default)]
struct Body {
    fields: Vec<Field>,
    methods: Vec<Rc<Func>>,
    ctors: Vec<Rc<Func>>,
    inits: Vec<Stmt>,
    items: Vec<EnumItem>,
    super_args: Vec<Arg>,
}

impl Low {
    fn class(&mut self, node: &Nd, outer: Option<&str>) {
        let kind = match node.kind() {
            "class_declaration" => Kind::Class,
            "interface_declaration" => Kind::Interface,
            "enum_declaration" => Kind::Enum,
            "record_declaration" => Kind::Record,
            "annotation_type_declaration" => Kind::Annotation,
            _ => return,
        };
        let Some(_level) = Level::enter(node.line()) else {
            return;
        };
        let name = node.field_text("name");
        let fq = match outer {
            Some(outer) => format!("{outer}.{name}"),
            None if self.pkg.is_empty() => name.clone(),
            None => format!("{}.{name}", self.pkg),
        };
        let (annos, mods) = self.modifiers(node);
        let mut parents = Vec::new();
        if let Some(sup) = node.field("superclass") {
            parents.extend(sup.kids().iter().map(ty));
        }
        for list in node
            .kids()
            .into_iter()
            .filter(|k| k.is("super_interfaces") || k.is("extends_interfaces"))
        {
            for types in list.kids() {
                parents.extend(types.kids().iter().map(ty));
            }
        }
        let mut body = Body::default();
        if kind == Kind::Record {
            if let Some(params) = node.field("parameters") {
                for p in self.params(&params) {
                    body.fields.push(Field {
                        name: p.name,
                        ty: p.ty,
                        init: None,
                        annos: p.annos,
                        mods: vec!["public".to_owned()],
                        line: node.line(),
                        doc: None,
                        param: true,
                        optional: false,
                    });
                }
            }
        }
        if let Some(members) = node.field("body") {
            self.members(&members, &fq, kind, &mut body);
        }
        self.classes.push(Rc::new(Class {
            name,
            fq,
            pkg: self.pkg.clone(),
            outer: outer.map(str::to_owned),
            kind,
            tongue: Tongue::Java,
            generics: generics(node),
            parents,
            super_args: body.super_args,
            annos,
            mods,
            fields: body.fields,
            methods: body.methods,
            ctors: body.ctors,
            inits: body.inits,
            items: body.items,
            file: Rc::clone(&self.file),
            line: node.line(),
            doc: node.doc(),
        }));
    }

    fn members(&mut self, node: &Nd, fq: &str, kind: Kind, out: &mut Body) {
        let Some(_level) = Level::enter(node.line()) else {
            return;
        };
        for member in parts(node) {
            match member.kind() {
                "field_declaration" | "constant_declaration" => {
                    let (annos, mut mods) = self.modifiers(&member);
                    if kind == Kind::Interface {
                        mods.push("static".to_owned());
                        mods.push("final".to_owned());
                    }
                    let base = member.field("type").map(|t| ty(&t));
                    for decl in member.fields("declarator") {
                        out.fields.push(Field {
                            name: decl.field_text("name"),
                            ty: base.clone().map(|t| dims(&decl, t)),
                            init: decl.field("value").map(|v| self.expr(&v)),
                            annos: annos.clone(),
                            mods: mods.clone(),
                            line: decl.line(),
                            doc: member.doc(),
                            param: false,
                            optional: decl.field("value").is_some(),
                        });
                    }
                }
                "method_declaration" | "annotation_type_element_declaration" => {
                    out.methods.push(Rc::new(self.method(&member, fq)));
                }
                "constructor_declaration" | "compact_constructor_declaration" => {
                    let mut func = self.method(&member, fq);
                    if let Some(block) = member.field("body") {
                        for call in block
                            .kids()
                            .into_iter()
                            .filter(|k| k.is("explicit_constructor_invocation"))
                        {
                            let Some(args) = call.field("arguments") else {
                                continue;
                            };
                            let args = self.args(&args);
                            let up = call.field("constructor");
                            if up.is_some_and(|c| c.text() == "super") {
                                out.super_args.clone_from(&args);
                                func.chain = Some(Chain::Parent(args));
                            } else {
                                func.chain = Some(Chain::Own(args));
                            }
                        }
                    }
                    out.ctors.push(Rc::new(func));
                }
                "static_initializer" => {
                    for block in member.kids() {
                        out.inits.extend(self.block(&block));
                    }
                }
                "block" => out.inits.extend(self.block(&member)),
                "enum_constant" => {
                    let (annos, _) = self.modifiers(&member);
                    out.items.push(EnumItem {
                        name: member.field_text("name"),
                        args: member
                            .field("arguments")
                            .map(|a| self.args(&a))
                            .unwrap_or_default(),
                        annos,
                    });
                }
                "enum_body_declarations" => self.members(&member, fq, kind, out),
                _ => self.class(&member, Some(fq)),
            }
        }
    }

    fn method(&mut self, node: &Nd, fq: &str) -> Func {
        let (annos, mods) = self.modifiers(node);
        Func {
            name: node.field_text("name"),
            params: node
                .field("parameters")
                .map(|p| self.params(&p))
                .unwrap_or_default(),
            ret: node.field("type").map(|t| dims(node, ty(&t))),
            receiver: None,
            generics: generics(node),
            // An annotation's `String group() default "";` answers with its default.
            body: match node.field("value") {
                Some(v) if node.is("annotation_type_element_declaration") => {
                    let value = Some(self.expr(&v));
                    Some(vec![Stmt::Expr(Expr::new(node.line(), Ex::Ret(value)))])
                }
                _ => node.field("body").map(|b| self.block(&b)),
            },
            annos,
            mods,
            line: node.line(),
            doc: node.doc(),
            owner: Some(fq.to_owned()),
            file: Rc::clone(&self.file),
            chain: None,
        }
    }

    fn params(&mut self, node: &Nd) -> Vec<Param> {
        let mut out = Vec::new();
        for p in node.kids() {
            let (annos, _) = self.modifiers(&p);
            match p.kind() {
                "formal_parameter" => out.push(Param {
                    name: p.field_text("name"),
                    ty: p.field("type").map(|t| dims(&p, ty(&t))),
                    annos,
                    ..Param::default()
                }),
                "spread_parameter" => {
                    let kids = p.kids();
                    let item = kids.iter().find(|k| is_type(k.kind())).map(ty);
                    let name = kids
                        .iter()
                        .find(|k| k.is("variable_declarator"))
                        .map(|k| k.field_text("name"))
                        .unwrap_or_default();
                    out.push(Param {
                        name,
                        ty: item.map(Type::array),
                        annos,
                        mods: vec!["vararg".to_owned()],
                        ..Param::default()
                    });
                }
                _ => {}
            }
        }
        out
    }

    fn modifiers(&mut self, node: &Nd) -> (Vec<Anno>, Vec<String>) {
        let mut annos = Vec::new();
        let mut mods = Vec::new();
        for kid in node.kids() {
            if kid.is("modifiers") {
                for a in kid.kids() {
                    annos.extend(self.anno(&a));
                }
                for m in MODS {
                    if kid.has_token(m) {
                        mods.push((*m).to_owned());
                    }
                }
            } else {
                annos.extend(self.anno(&kid));
            }
        }
        (annos, mods)
    }

    fn anno(&mut self, node: &Nd) -> Option<Anno> {
        if !matches!(node.kind(), "annotation" | "marker_annotation") {
            return None;
        }
        let name = squeeze(&node.field_text("name"));
        let mut args = Vec::new();
        if let Some(list) = node.field("arguments") {
            for a in list.kids() {
                if a.is("element_value_pair") {
                    if let Some(value) = a.field("value") {
                        args.push(Arg {
                            name: Some(a.field_text("key")),
                            value: self.expr(&value),
                        });
                    }
                } else {
                    args.push(Arg {
                        name: None,
                        value: self.expr(&a),
                    });
                }
            }
        }
        Some(Anno {
            name: last_part(&name).to_owned(),
            types: Vec::new(),
            args,
            line: node.line(),
        })
    }

    fn args(&mut self, node: &Nd) -> Vec<Arg> {
        node.kids()
            .iter()
            .map(|a| Arg {
                name: None,
                value: self.expr(a),
            })
            .collect()
    }

    fn block(&mut self, node: &Nd) -> Vec<Stmt> {
        let mut out = Vec::new();
        for kid in parts(node) {
            self.stmt(&kid, &mut out);
        }
        out
    }

    /// A statement that may or may not be a block.
    fn branch(&mut self, node: &Nd) -> Vec<Stmt> {
        if node.is("block") || node.is("constructor_body") {
            return self.block(node);
        }
        let mut out = Vec::new();
        self.stmt(node, &mut out);
        out
    }

    fn stmt(&mut self, node: &Nd, out: &mut Vec<Stmt>) {
        let Some(_level) = Level::enter(node.line()) else {
            return;
        };
        match node.kind() {
            "local_variable_declaration" => {
                let base = node
                    .field("type")
                    .filter(|t| t.text() != "var")
                    .map(|t| ty(&t));
                for decl in node.fields("declarator") {
                    out.push(Stmt::Let {
                        name: decl.field_text("name"),
                        ty: base.clone().map(|t| dims(&decl, t)),
                        value: decl.field("value").map(|v| self.expr(&v)),
                    });
                }
            }
            "expression_statement" | "yield_statement" => {
                for kid in node.kids() {
                    let e = self.expr(&kid);
                    out.push(Stmt::Expr(e));
                }
            }
            "if_statement" => {
                let test = node.field("condition").map(|c| self.expr(&c));
                let then = node
                    .field("consequence")
                    .map(|c| self.branch(&c))
                    .unwrap_or_default();
                let other = node
                    .field("alternative")
                    .map(|c| self.branch(&c))
                    .unwrap_or_default();
                let test = test.unwrap_or_else(|| Expr::new(node.line(), Ex::Null));
                out.push(Stmt::Expr(Expr::new(
                    node.line(),
                    Ex::If(test, then, other),
                )));
            }
            "enhanced_for_statement" => {
                let over = node.field("value").map(|v| self.expr(&v));
                let body = node
                    .field("body")
                    .map(|b| self.branch(&b))
                    .unwrap_or_default();
                if let Some(over) = over {
                    let item = node
                        .field("type")
                        .filter(|t| t.text() != "var")
                        .map(|t| ty(&t));
                    out.push(Stmt::For(node.field_text("name"), item, over, body));
                }
            }
            "for_statement" | "while_statement" | "do_statement" => {
                let mut body = Vec::new();
                for init in node.fields("init") {
                    self.stmt(&init, &mut body);
                }
                if let Some(test) = node.field("condition") {
                    let test = self.expr(&test);
                    body.push(Stmt::Expr(test));
                }
                if let Some(b) = node.field("body") {
                    body.extend(self.branch(&b));
                }
                out.push(Stmt::Loop(body));
            }
            "return_statement" => {
                let value = node.kids().first().map(|v| self.expr(v));
                out.push(Stmt::Expr(Expr::new(node.line(), Ex::Ret(value))));
            }
            "throw_statement" => {
                if let Some(value) = node.kids().first() {
                    let value = self.expr(value);
                    out.push(Stmt::Expr(Expr::new(node.line(), Ex::Throw(value))));
                }
            }
            "try_statement" | "try_with_resources_statement" => {
                let mut body = Vec::new();
                if let Some(list) = node.field("resources") {
                    for r in list.kids() {
                        if let Some(value) = r.field("value") {
                            let value = self.expr(&value);
                            body.push(Stmt::Let {
                                name: r.field_text("name"),
                                ty: r
                                    .field("type")
                                    .filter(|t| t.text() != "var")
                                    .map(|t| ty(&t)),
                                value: Some(value),
                            });
                        }
                    }
                }
                if let Some(b) = node.field("body") {
                    body.extend(self.block(&b));
                }
                let mut catches = Vec::new();
                let mut last = Vec::new();
                for kid in node.kids() {
                    if kid.is("catch_clause") {
                        if let Some(b) = kid.field("body") {
                            catches.push(self.block(&b));
                        }
                    } else if kid.is("finally_clause") {
                        for b in kid.kids() {
                            last.extend(self.block(&b));
                        }
                    }
                }
                out.push(Stmt::Expr(Expr::new(node.line(), Ex::Try(body, catches))));
                out.extend(last);
            }
            "block" => {
                let inner = self.block(node);
                out.push(Stmt::Expr(Expr::new(node.line(), Ex::Do(inner))));
            }
            "synchronized_statement" => {
                if let Some(b) = node.field("body") {
                    out.extend(self.block(&b));
                }
            }
            "labeled_statement" => {
                if let Some(inner) = node.kids().last() {
                    self.stmt(inner, out);
                }
            }
            "explicit_constructor_invocation"
            | "break_statement"
            | "continue_statement"
            | "assert_statement" => {}
            "class_declaration"
            | "record_declaration"
            | "enum_declaration"
            | "interface_declaration" => self.class(node, None),
            _ => {
                let e = self.expr(node);
                out.push(Stmt::Expr(e));
            }
        }
    }

    fn lambda_params(&mut self, node: &Nd) -> Vec<Param> {
        match node.kind() {
            "formal_parameters" => self.params(node),
            "inferred_parameters" => node
                .kids()
                .iter()
                .map(|p| Param {
                    name: p.text().to_owned(),
                    ..Param::default()
                })
                .collect(),
            _ => vec![Param {
                name: node.text().to_owned(),
                ..Param::default()
            }],
        }
    }

    fn expr(&mut self, node: &Nd) -> Expr {
        let mut line = node.line();
        let Some(_level) = Level::enter(line) else {
            return Expr::unknown(line);
        };
        let ex = match node.kind() {
            "string_literal" => Ex::Str(vec![Piece::Text(string(node))]),
            "character_literal" => {
                Ex::Str(vec![Piece::Text(unescape(node.text().trim_matches('\'')))])
            }
            "decimal_integer_literal" => int(node.text()),
            "hex_integer_literal" | "octal_integer_literal" | "binary_integer_literal" => {
                Ex::Int(0)
            }
            "decimal_floating_point_literal" | "hex_floating_point_literal" => Ex::Float,
            "true" => Ex::Bool(true),
            "false" => Ex::Bool(false),
            "null_literal" => Ex::Null,
            "identifier" | "type_identifier" => Ex::Name(node.text().to_owned()),
            "this" | "super" => Ex::This,
            "scoped_identifier" | "scoped_type_identifier" => return dotted(line, node.text()),
            "field_access" => {
                let name = node.field_text("field");
                match node.field("object") {
                    Some(target) => Ex::Member(self.expr(&target), name),
                    None => Ex::Name(name),
                }
            }
            "method_invocation" => {
                // In a chain over several lines the call stands where its name does.
                line = node.field("name").map_or(line, |n| n.line());
                let types = node
                    .field("type_arguments")
                    .map(|t| t.kids().iter().map(ty).collect())
                    .unwrap_or_default();
                Ex::Call(Call {
                    recv: node.field("object").map(|o| self.expr(&o)),
                    name: node.field_text("name"),
                    types,
                    args: node
                        .field("arguments")
                        .map(|a| self.args(&a))
                        .unwrap_or_default(),
                })
            }
            "object_creation_expression" => {
                let made = node.field("type").map(|t| ty(&t)).unwrap_or_default();
                let body = node.kid("class_body").map(|b| {
                    let mut members = Body::default();
                    let fq = format!("{}#{}:{line}", self.pkg, self.file);
                    self.members(&b, &fq, Kind::Class, &mut members);
                    let class = Rc::new(Class {
                        name: made.simple().to_owned(),
                        fq,
                        pkg: self.pkg.clone(),
                        outer: None,
                        kind: Kind::Class,
                        tongue: Tongue::Java,
                        generics: Vec::new(),
                        parents: vec![made.clone()],
                        super_args: Vec::new(),
                        annos: Vec::new(),
                        mods: Vec::new(),
                        fields: members.fields,
                        methods: members.methods,
                        ctors: Vec::new(),
                        inits: members.inits,
                        items: Vec::new(),
                        file: Rc::clone(&self.file),
                        line,
                        doc: None,
                    });
                    self.classes.push(Rc::clone(&class));
                    class
                });
                Ex::New(New {
                    ty: made,
                    args: node
                        .field("arguments")
                        .map(|a| self.args(&a))
                        .unwrap_or_default(),
                    init: Vec::new(),
                    items: Vec::new(),
                    body,
                })
            }
            "lambda_expression" => {
                let params = node
                    .field("parameters")
                    .map(|p| self.lambda_params(&p))
                    .unwrap_or_default();
                let body = match node.field("body") {
                    Some(b) if b.is("block") => self.block(&b),
                    Some(b) => {
                        let value = self.expr(&b);
                        vec![Stmt::Expr(Expr::new(b.line(), Ex::Ret(Some(value))))]
                    }
                    None => Vec::new(),
                };
                Ex::Lambda(Rc::new(Lambda {
                    params,
                    body,
                    line,
                    annos: Vec::new(),
                }))
            }
            "method_reference" => {
                let name = node
                    .text()
                    .rsplit("::")
                    .next()
                    .unwrap_or("")
                    .trim()
                    .to_owned();
                Ex::Ref(node.kids().first().map(|t| self.expr(t)), name)
            }
            "class_literal" => Ex::TypeOf(node.kids().first().map(ty).unwrap_or_default()),
            "binary_expression" => {
                let op = operator(node);
                match (node.field("left"), node.field("right")) {
                    (Some(l), Some(r)) => {
                        let l = self.expr(&l);
                        Ex::Infix(l, op, self.expr(&r))
                    }
                    _ => Ex::Null,
                }
            }
            "ternary_expression" => {
                let test = node.field("condition").map(|c| self.expr(&c));
                let mut side = |name: &str| {
                    node.field(name)
                        .map(|c| vec![Stmt::Expr(self.expr(&c))])
                        .unwrap_or_default()
                };
                let then = side("consequence");
                let other = side("alternative");
                Ex::If(
                    test.unwrap_or_else(|| Expr::new(line, Ex::Null)),
                    then,
                    other,
                )
            }
            "switch_expression" => {
                let subject = node.field("condition").map(|c| self.expr(&c));
                let mut branches = Vec::new();
                for part in node.field("body").map(|b| b.kids()).unwrap_or_default() {
                    let mut branch = Vec::new();
                    // Only after an arrow does a branch end where the next one starts.
                    let mut labels = part.is("switch_rule").then(Vec::new);
                    for kid in part.kids() {
                        if !kid.is("switch_label") {
                            self.stmt(&kid, &mut branch);
                            continue;
                        }
                        for label in kid.kids() {
                            if label.is("guard") || label.is("pattern") {
                                labels = None;
                            } else if let Some(labels) = &mut labels {
                                labels.push(self.expr(&label));
                            }
                        }
                    }
                    if !branch.is_empty() {
                        branches.push(Branch {
                            labels,
                            body: branch,
                        });
                    }
                }
                Ex::Pick(subject, branches)
            }
            "array_initializer" | "element_value_array_initializer" => {
                Ex::List(node.kids().iter().map(|k| self.expr(k)).collect())
            }
            "array_creation_expression" => match node.field("value") {
                Some(value) => return self.expr(&value),
                None => Ex::Other(Vec::new()),
            },
            "annotation" | "marker_annotation" => match self.anno(node) {
                Some(a) => Ex::New(New {
                    ty: Type::plain(&a.name),
                    args: a.args,
                    init: Vec::new(),
                    items: Vec::new(),
                    body: None,
                }),
                None => Ex::Null,
            },
            "cast_expression" => {
                let to = node.field("type").map(|t| ty(&t)).unwrap_or_default();
                match node.field("value") {
                    Some(value) => Ex::Cast(self.expr(&value), to),
                    None => Ex::Null,
                }
            }
            "parenthesized_expression" => match node.kids().first() {
                Some(inner) => return self.expr(inner),
                None => Ex::Null,
            },
            "assignment_expression" => match (node.field("left"), node.field("right")) {
                (Some(l), Some(r)) => {
                    let op = operator(node);
                    let l = self.expr(&l);
                    Ex::Assign(l, op, self.expr(&r))
                }
                _ => Ex::Null,
            },
            "array_access" => match (node.field("array"), node.field("index")) {
                (Some(a), Some(i)) => {
                    let a = self.expr(&a);
                    Ex::Index(a, vec![self.expr(&i)])
                }
                _ => Ex::Null,
            },
            "unary_expression" => {
                let inner = node.field("operand").map(|o| self.expr(&o));
                match inner {
                    Some(e) => match &*e.ex {
                        Ex::Int(n) if node.has_token("-") => Ex::Int(-n),
                        _ => Ex::Other(vec![e]),
                    },
                    None => Ex::Null,
                }
            }
            "generic_type" => Ex::Name(ty(node).name),
            _ => Ex::Other(node.kids().iter().map(|k| self.expr(k)).collect()),
        };
        Expr::new(line, ex)
    }
}

fn int(text: &str) -> Ex {
    let digits: String = text.chars().filter(char::is_ascii_digit).collect();
    digits.parse().map_or(Ex::Float, Ex::Int)
}

/// `a.b.c` as nested members.
pub(crate) fn dotted(line: u32, text: &str) -> Expr {
    let mut parts = text.split('.').map(str::trim);
    let mut out = Expr::new(line, Ex::Name(parts.next().unwrap_or("").to_owned()));
    for part in parts {
        out = Expr::new(line, Ex::Member(out, part.to_owned()));
    }
    out
}

/// The operator between two operands, which the grammar keeps as a token.
fn operator(node: &Nd) -> String {
    node.field("operator")
        .map(|o| o.text().to_owned())
        .unwrap_or_default()
}

fn string(node: &Nd) -> String {
    let text = node.text();
    if let Some(inner) = text
        .strip_prefix("\"\"\"")
        .and_then(|t| t.strip_suffix("\"\"\""))
    {
        return super::text::dedent(inner);
    }
    let inner = text
        .strip_prefix('"')
        .and_then(|t| t.strip_suffix('"'))
        .unwrap_or(text);
    unescape(inner)
}

fn is_type(kind: &str) -> bool {
    matches!(
        kind,
        "type_identifier"
            | "scoped_type_identifier"
            | "generic_type"
            | "array_type"
            | "annotated_type"
            | "integral_type"
            | "floating_point_type"
            | "boolean_type"
            | "void_type"
    )
}

fn ty(node: &Nd) -> Type {
    let Some(_level) = Level::enter(node.line()) else {
        return Type::default();
    };
    match node.kind() {
        "generic_type" => {
            let mut out = Type::default();
            for kid in node.kids() {
                if kid.is("type_arguments") {
                    out.args = kid.kids().iter().map(ty).collect();
                } else {
                    out.name = ty(&kid).name;
                }
            }
            out
        }
        "array_type" => {
            let item = node.field("element").map(|e| ty(&e)).unwrap_or_default();
            dims(node, item)
        }
        "annotated_type" => node
            .kids()
            .iter()
            .rev()
            .find(|k| is_type(k.kind()))
            .map(ty)
            .unwrap_or_default(),
        "wildcard" => node
            .kids()
            .iter()
            .find(|k| is_type(k.kind()))
            .map(ty)
            .unwrap_or_else(|| Type::plain("*")),
        "scoped_type_identifier" => {
            let parts: Vec<String> = node
                .kids()
                .iter()
                .filter(|k| is_type(k.kind()))
                .map(|k| ty(k).name)
                .collect();
            Type::plain(&parts.join("."))
        }
        _ => Type::plain(&squeeze(node.text())),
    }
}

/// Array brackets written after the type or the name.
fn dims(node: &Nd, mut of: Type) -> Type {
    if let Some(d) = node.field("dimensions") {
        let count = d.text().matches('[').count();
        if count > MAX_WRAPS {
            cut(node.line());
            return Type::default();
        }
        for _ in 0..count {
            of = Type::array(of);
        }
    }
    of
}

fn generics(node: &Nd) -> Vec<String> {
    node.field("type_parameters")
        .map(|list| {
            list.kids()
                .iter()
                .filter_map(|p| p.kid("type_identifier"))
                .map(|n| n.text().to_owned())
                .collect()
        })
        .unwrap_or_default()
}
