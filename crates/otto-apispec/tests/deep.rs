//! Source and specs that nest without end must not bring the process down. A
//! stack that overflows cannot be caught, so every case here is only right
//! when the test program is still there afterwards.

use std::path::Path;

use otto_apispec::{deref, example_for, parse_spec, read_repo, validate, ReadOptions};
use serde_json::{json, Value};

const DEEP: usize = 100_000;

fn write(root: &Path, name: &str, text: &str) {
    let path = root.join(name);
    std::fs::create_dir_all(path.parent().expect("folder")).expect("folder");
    std::fs::write(path, text).expect("file");
}

fn around(open: &str, middle: &str, close: &str) -> String {
    format!("{}{middle}{}", open.repeat(DEEP), close.repeat(DEEP))
}

/// One language: files with an ordinary route, and where an expression, a
/// statement and a type stand in a function of the same framework.
struct Case {
    plain: &'static [(&'static str, &'static str)],
    deep: &'static str,
    expression: &'static str,
    statement: &'static str,
    ty: &'static str,
}

/// Read one repository for each way to nest. The ordinary route has to be found
/// all the same.
fn survives(case: &Case) {
    let calls = around("f(", "1", ")");
    let chain = format!("a{}", ".a()".repeat(DEEP));
    let sum = format!("1{}", " + 1".repeat(DEEP));
    let otherwise = format!("if (a) {{ }}{}", " else if (a) { }".repeat(DEEP));
    let kinds = [
        ("parentheses", case.expression, around("(", "1", ")")),
        ("lists", case.expression, around("[", "1", "]")),
        ("calls", case.expression, calls),
        ("members", case.expression, chain),
        ("sums", case.expression, sum),
        ("not", case.expression, format!("{}a", "!".repeat(10 * DEEP))),
        ("minus", case.expression, format!("{}a", "- ".repeat(10 * DEEP))),
        ("unclosed", case.expression, "({[".repeat(DEEP)),
        ("closures", case.expression, around("{ a in ", "1", "}")),
        ("blocks", case.statement, around("{", "", "}")),
        ("conditions", case.statement, around("if (a) {", "", "}")),
        ("else", case.statement, otherwise),
        ("angles", case.ty, around("A<", "B", ">")),
        ("brackets", case.ty, around("A[", "B", "]")),
        ("stars", case.ty, format!("{}B", "*".repeat(10 * DEEP))),
    ];
    for (kind, place, text) in kinds {
        // Seen only when the program ends here.
        eprintln!("{} {kind}", case.deep);
        let dir = tempfile::tempdir().expect("temp folder");
        for (name, text) in case.plain {
            write(dir.path(), name, text);
        }
        write(dir.path(), case.deep, &place.replace("DEEP", &text));
        let api = read_repo(dir.path(), &ReadOptions::default()).expect("a readable folder");
        let found: Vec<&str> = api.operations.iter().map(|o| o.path.as_str()).collect();
        assert!(found.contains(&"/books"), "{kind}: {found:?}");
        assert_eq!(validate(&api.spec), Vec::<String>::new(), "{kind}");
    }
}

#[test]
fn go() {
    survives(&Case {
        plain: &[
            ("go.mod", "module example.test/shelf\n\ngo 1.22\n"),
            ("main.go", "package main\n\nimport \"github.com/gin-gonic/gin\"\n\nfunc main() {\n\tr := gin.New()\n\tr.GET(\"/books\", books)\n\tdeep(r)\n}\n\nfunc books(c *gin.Context) { c.String(200, \"ok\") }\n"),
        ],
        deep: "deep.go",
        expression: "package main\n\nimport \"github.com/gin-gonic/gin\"\n\nfunc deep(r *gin.Engine) {\n\tr.GET(\"/deep\", func(c *gin.Context) {\n\t\tx := DEEP\n\t\tc.JSON(200, x)\n\t})\n\tr.GET(DEEP, books)\n}\n",
        statement: "package main\n\nimport \"github.com/gin-gonic/gin\"\n\nfunc deep(r *gin.Engine) {\n\tDEEP\n\tr.GET(\"/deep\", func(c *gin.Context) {\n\t\tDEEP\n\t\tc.JSON(200, 1)\n\t})\n}\n",
        ty: "package main\n\nimport \"github.com/gin-gonic/gin\"\n\ntype Deep struct { X DEEP }\n\nfunc deep(r *gin.Engine) {\n\tr.GET(\"/deep\", func(c *gin.Context) { c.JSON(200, Deep{}) })\n}\n",
    });
}

/// Types and values of Go that contain themselves.
#[test]
fn go_types_without_an_end() {
    let dir = tempfile::tempdir().expect("temp folder");
    write(dir.path(), "go.mod", "module example.test/shelf\n\ngo 1.22\n");
    write(
        dir.path(),
        "main.go",
        r#"package main

import "github.com/gin-gonic/gin"

type Leaf struct {
	Leaf
	Name  string            `json:"name"`
	Up    *Leaf             `json:"up"`
	Below map[string][]Leaf `json:"below"`
	Twig  Twig[Twig[Leaf]]  `json:"twig"`
}
type Twig[T any] struct {
	Leaf T              `json:"leaf"`
	More *Twig[Twig[T]] `json:"more"`
}
type Same Same
type Left Right
type Right Left
type Many []Many
type Fn func(Fn) Fn

func main() {
	r := gin.New()
	r.GET("/books", func(c *gin.Context) {
		var in Leaf
		c.ShouldBindJSON(&in)
		all := map[string]any{"in": in}
		all["all"] = all
		c.JSON(200, all)
	})
	r.GET("/same", func(c *gin.Context) { var s Same; c.JSON(200, s) })
	r.GET("/left", func(c *gin.Context) { var s Left; c.JSON(200, s) })
	r.GET("/many", func(c *gin.Context) { var s Many; c.JSON(200, s) })
	r.GET("/fn", func(c *gin.Context) { var s Fn; c.JSON(200, s(s)) })
}
"#,
    );
    let api = read_repo(dir.path(), &ReadOptions::default()).expect("a readable folder");
    assert_eq!(api.operations.len(), 5);
    assert_eq!(validate(&api.spec), Vec::<String>::new());
    for op in &api.operations {
        let node = &api.spec["paths"][&op.path]["get"];
        let _ = (deref(&api.spec, node), example_for(&api.spec, node));
    }
}

/// Run on a thread with the stack a web server gives its workers.
fn on_a_small_stack(work: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(work)
        .expect("a thread")
        .join()
        .expect("no panic");
}

fn circular() -> Value {
    let to = |section: &str, name: &str| json!({"$ref": format!("#/components/{section}/{name}")});
    json!({
        "openapi": "3.1.0",
        "info": {"title": "Shelf", "version": "1"},
        "paths": {
            "/books": {"get": {
                "parameters": [to("parameters", "Ring"), {"$ref": "#/paths/~1books/get/parameters/1"}],
                "requestBody": to("requestBodies", "Ring"),
                "responses": {"200": to("responses", "Ring"), "201": {
                    "description": "x",
                    "content": {"application/json": {"schema": to("schemas", "Tree")}},
                }},
            }},
            "/ring": {"$ref": "#/paths/~1ring"},
        },
        "components": {
            "parameters": {"Ring": to("parameters", "Ring")},
            "requestBodies": {"Ring": to("requestBodies", "Rong"), "Rong": to("requestBodies", "Ring")},
            "responses": {"Ring": to("responses", "Ring")},
            "schemas": {
                "Self": to("schemas", "Self"),
                "Ping": to("schemas", "Pong"),
                "Pong": to("schemas", "Ping"),
                "All": {"allOf": [to("schemas", "All"), {"type": "object", "properties": {"a": to("schemas", "Any")}}]},
                "Any": {"anyOf": [to("schemas", "All"), to("schemas", "Any"), {"type": "null"}]},
                "Tree": {"type": "object", "required": ["up", "all", "ping", "self"], "properties": {
                    "up": to("schemas", "Tree"),
                    "all": to("schemas", "All"),
                    "ping": to("schemas", "Ping"),
                    "self": to("schemas", "Self"),
                    "below": {"type": "array", "items": to("schemas", "Tree")},
                    "inside": {"$ref": "#/components/schemas/Tree/properties/inside"},
                    "whole": {"$ref": "#"},
                }, "additionalProperties": to("schemas", "Tree")},
            },
        },
    })
}

#[test]
fn a_spec_whose_references_go_in_circles() {
    on_a_small_stack(|| {
        let text = circular().to_string();
        let spec = parse_spec(&text).expect("a spec");
        validate(&spec);
        for schema in ["Self", "Ping", "All", "Any", "Tree"] {
            let node = &spec["components"]["schemas"][schema];
            let whole = deref(&spec, node);
            assert!(whole.to_string().len() < 50_000_000, "{schema}");
            let _ = example_for(&spec, node);
        }
        let _ = (deref(&spec, &spec["paths"]), example_for(&spec, &spec));
        // As the repository's own spec, and as documentation beside the code.
        let dir = tempfile::tempdir().expect("temp folder");
        write(dir.path(), "openapi.json", &text);
        let docs = ReadOptions {
            docs_spec: Some(spec),
        };
        let api = read_repo(dir.path(), &docs).expect("a readable folder");
        validate(&api.spec);
        write(dir.path(), "go.mod", "module example.test/shelf\n\ngo 1.22\n");
        write(dir.path(), "main.go", "package main\n\nimport \"net/http\"\n\nfunc main() {\n\thttp.HandleFunc(\"GET /books\", func(w http.ResponseWriter, r *http.Request) {})\n}\n");
        let api = read_repo(dir.path(), &docs).expect("a readable folder");
        assert!(api.operations.iter().any(|o| o.path == "/books"));
        validate(&api.spec);
    });
}

#[test]
fn a_spec_that_nests_without_end() {
    on_a_small_stack(|| {
        let head = r#"{"openapi": "3.0.3", "info": {"title": "a", "version": "1"}, "paths": {}, "components": {"schemas": {"A": "#;
        let deep = format!(
            "{head}{}{{}}{}}}}}}}",
            "{\"items\": ".repeat(DEEP),
            "}".repeat(DEEP)
        );
        // Refused or cut off, both are fine.
        let _ = parse_spec(&deep).map(|spec| validate(&spec));
        let lists = format!("openapi: 3.0.3\npaths: {}{}", "[".repeat(DEEP), "]".repeat(DEEP));
        let _ = parse_spec(&lists).map(|spec| validate(&spec));
        let mut long = json!({"openapi": "3.0.3", "info": {"title": "a", "version": "1"}, "paths": {}, "components": {"schemas": {}}});
        for i in 0..5_000 {
            let next = json!({"allOf": [{"$ref": format!("#/components/schemas/S{}", i + 1)}]});
            long["components"]["schemas"][format!("S{i}")] = next;
        }
        long["components"]["schemas"]["S5000"] = json!({"type": "string"});
        let spec = parse_spec(&long.to_string()).expect("a spec");
        validate(&spec);
        let node = &spec["components"]["schemas"]["S0"];
        let _ = (deref(&spec, node), example_for(&spec, node));
    });
}
