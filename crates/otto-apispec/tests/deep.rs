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

const PLAIN: &str = r#"package main

import "github.com/gin-gonic/gin"

func main() {
	r := gin.New()
	r.GET("/books", books)
	deep(r)
}

func books(c *gin.Context) { c.String(200, "ok") }
"#;

/// The text stands in a handler, in the function that adds the routes, or in
/// a type that is an answer.
const IN_HANDLER: &str = r#"package main

import "github.com/gin-gonic/gin"

func deep(r *gin.Engine) {
	r.GET("/deep", func(c *gin.Context) {
		x := DEEP
		c.JSON(200, x)
	})
}
"#;
const IN_ROUTES: &str = r#"package main

import "github.com/gin-gonic/gin"

func deep(r *gin.Engine) {
	var a any
	DEEP
	r.GET("/deep", books)
}
"#;
const IN_TYPE: &str = r#"package main

import "github.com/gin-gonic/gin"

type Deep struct { X DEEP }

func deep(r *gin.Engine) {
	r.GET("/deep", func(c *gin.Context) { c.JSON(200, Deep{}) })
}
"#;

/// Read one repository for each way to nest. The ordinary route has to be found
/// all the same.
#[test]
fn go() {
    let kinds = [
        ("parentheses", IN_HANDLER, around("(", "1", ")")),
        ("lists", IN_HANDLER, around("[]any{", "1", "}")),
        ("calls", IN_HANDLER, around("f(", "1", ")")),
        ("members", IN_HANDLER, format!("a{}", ".a()".repeat(DEEP))),
        ("sums", IN_HANDLER, format!("1{}", " + 1".repeat(DEEP))),
        ("not", IN_HANDLER, format!("{}a", "!".repeat(DEEP))),
        (
            "path",
            IN_ROUTES,
            format!("r.GET({}, books)", around("(", "a", ")")),
        ),
        ("blocks", IN_ROUTES, around("{", "", "}")),
        (
            "and",
            IN_ROUTES,
            format!("if a != nil{} {{ }}", " && a != nil".repeat(DEEP)),
        ),
        ("conditions", IN_ROUTES, around("if a {", "", "}")),
        (
            "else",
            IN_ROUTES,
            format!("if a {{ }}{}", " else if a { }".repeat(DEEP)),
        ),
        ("types", IN_TYPE, around("[]", "string", "")),
        ("pointers", IN_TYPE, around("*", "string", "")),
        // The parser takes long to find a way through broken code.
        ("unclosed", IN_HANDLER, "({[".repeat(DEEP / 100)),
    ];
    for (kind, place, text) in kinds {
        // Seen only when the program ends here.
        eprintln!("{kind}");
        let dir = tempfile::tempdir().expect("temp folder");
        write(
            dir.path(),
            "go.mod",
            "module example.test/shelf\n\ngo 1.22\n",
        );
        write(dir.path(), "main.go", PLAIN);
        write(dir.path(), "deep.go", &place.replace("DEEP", &text));
        let api = read_repo(dir.path(), &ReadOptions::default()).expect("a readable folder");
        let found: Vec<&str> = api.operations.iter().map(|o| o.path.as_str()).collect();
        assert!(found.contains(&"/books"), "{kind}: {found:?}");
        assert_eq!(validate(&api.spec), Vec::<String>::new(), "{kind}");
    }
}

/// The files beside the code that also say something about routes.
#[test]
fn comments_api_and_proto_files() {
    let main = |comment: &str| {
        format!("package main\n\nimport \"github.com/gin-gonic/gin\"\n\nfunc main() {{\n\tr := gin.New()\n\tr.GET(\"/books\", books)\n}}\n\n// books lists them\n// @Success 200 {{object}} {comment}\n// @Router /books [get]\nfunc books(c *gin.Context) {{ c.String(200, \"ok\") }}\n")
    };
    let api = |types: &str| {
        format!(
            "{types}\nservice shelf {{\n  @handler books\n  get /pages (Page) returns (Page)\n}}\n"
        )
    };
    let proto = |inside: &str| {
        format!("syntax = \"proto3\";\npackage shelf;\nimport \"google/api/annotations.proto\";\nservice Shelf {{ rpc Get(Page) returns (Page) {{ option (google.api.http) = {{ get: \"/pages\" }}; }} }}\nmessage Page {{ {inside} }}\n")
    };
    let cases = [
        (
            "comment lists",
            "x.txt",
            String::new(),
            main(&format!("{}Book", "[]".repeat(DEEP))),
        ),
        (
            "comment maps",
            "x.txt",
            String::new(),
            main(&format!("{}Book", "map[string]".repeat(DEEP))),
        ),
        (
            "comment fields",
            "x.txt",
            String::new(),
            main(&around("Page{data=", "Book", "}")),
        ),
        (
            "comment types",
            "x.txt",
            String::new(),
            main(&around("Page[", "Book", "]")),
        ),
        (
            "api lists",
            "shelf.api",
            api(&format!(
                "type Page {{\n  Rows {}string\n}}",
                "[]".repeat(DEEP)
            )),
            main("Page"),
        ),
        (
            "api structs",
            "shelf.api",
            api(&format!(
                "type Page {{\n  {}\n}}",
                around("Rows struct {\n", "A string", "}\n")
            )),
            main("Page"),
        ),
        (
            "api itself",
            "shelf.api",
            api("type Page []Page"),
            main("Page"),
        ),
        (
            "api a circle",
            "shelf.api",
            api("type Page Leaf\ntype Leaf Page\ntype Both {\n  Both\n  A map[string]Page\n}"),
            main("Page"),
        ),
        (
            "proto messages",
            "shelf.proto",
            proto(&around("message A { ", "", "}")),
            main("Page"),
        ),
        (
            "proto oneof",
            "shelf.proto",
            proto(&around("oneof a { ", "string b = 1;", "}")),
            main("Page"),
        ),
        (
            "proto itself",
            "shelf.proto",
            proto("Page up = 1; repeated Page below = 2; map<string, Page> all = 3;"),
            main("Page"),
        ),
    ];
    for (kind, name, text, code) in cases {
        eprintln!("{kind}");
        let dir = tempfile::tempdir().expect("temp folder");
        write(
            dir.path(),
            "go.mod",
            "module example.test/shelf\n\ngo 1.22\n",
        );
        write(dir.path(), "main.go", &code);
        write(dir.path(), name, &text);
        let api = read_repo(dir.path(), &ReadOptions::default()).expect("a readable folder");
        let found: Vec<&str> = api.operations.iter().map(|o| o.path.as_str()).collect();
        assert!(found.contains(&"/books"), "{kind}: {found:?}");
        assert_eq!(validate(&api.spec), Vec::<String>::new(), "{kind}");
    }
}

/// A value that is put into itself again and again while the program runs.
#[test]
fn go_values_without_an_end() {
    let grow = |turns: usize| {
        format!("for i := 0; i < {turns}; i++ {{\n\t\tfor j := 0; j < {turns}; j++ {{\n\t\t\tx = []any{{x}}\n\t\t\ty = map[string]any{{\"y\": y, \"x\": x}}\n\t\t}}\n\t}}")
    };
    for turns in [40, 500] {
        for (before, inside) in [(grow(turns), String::new()), (String::new(), grow(turns))] {
            let dir = tempfile::tempdir().expect("temp folder");
            write(
                dir.path(),
                "go.mod",
                "module example.test/shelf\n\ngo 1.22\n",
            );
            let code = format!("package main\n\nimport \"github.com/gin-gonic/gin\"\n\nfunc main() {{\n\tr := gin.New()\n\tvar x, y any\n\t{before}\n\tr.GET(\"/books\", func(c *gin.Context) {{\n\t{inside}\n\tc.JSON(200, y)\n\t}})\n}}\n");
            write(dir.path(), "main.go", &code);
            let api = read_repo(dir.path(), &ReadOptions::default()).expect("a readable folder");
            // A program that runs for too long says where reading stopped.
            let told = api.truncated && !api.needs_look.is_empty();
            assert!(
                api.operations.len() == 1 || told,
                "{turns}: {:?}",
                api.needs_look
            );
            assert_eq!(validate(&api.spec), Vec::<String>::new());
        }
    }
}

/// Types and values of Go that contain themselves.
#[test]
fn go_types_without_an_end() {
    let dir = tempfile::tempdir().expect("temp folder");
    write(
        dir.path(),
        "go.mod",
        "module example.test/shelf\n\ngo 1.22\n",
    );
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
        write(
            dir.path(),
            "go.mod",
            "module example.test/shelf\n\ngo 1.22\n",
        );
        write(dir.path(), "main.go", "package main\n\nimport \"net/http\"\n\nfunc main() {\n\thttp.HandleFunc(\"GET /books\", func(w http.ResponseWriter, r *http.Request) {})\n}\n");
        let api = read_repo(dir.path(), &docs).expect("a readable folder");
        assert!(api.operations.iter().any(|o| o.path == "/books"));
        validate(&api.spec);
    });
}

#[test]
fn json_that_nests_without_end() {
    on_a_small_stack(|| {
        let head = r#"{"openapi": "3.0.3", "info": {"title": "a", "version": "1"}, "paths": {}, "components": {"schemas": {"A": "#;
        let deep = format!(
            "{head}{}{{}}{}}}}}}}",
            "{\"items\": ".repeat(DEEP),
            "}".repeat(DEEP)
        );
        // Refused or cut off, both are fine.
        let _ = parse_spec(&deep).map(|spec| validate(&spec));
    });
}

#[test]
fn yaml_that_nests_without_end() {
    on_a_small_stack(|| {
        let lists = format!(
            "openapi: 3.0.3\npaths: {}{}",
            "[".repeat(DEEP),
            "]".repeat(DEEP)
        );
        let _ = parse_spec(&lists).map(|spec| validate(&spec));
        let mut block = String::from("openapi: 3.0.3\npaths: {}\nx-deep:\n");
        for depth in 1..2_000 {
            block.push_str(&format!("{}a:\n", " ".repeat(depth)));
        }
        let _ = parse_spec(&block).map(|spec| validate(&spec));
    });
}

#[test]
fn a_long_row_of_references() {
    on_a_small_stack(|| {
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
