use serde_json::{json, Value};

use super::merge::{import, Names};
use super::own::find_own_specs;
use super::{deref, example_for, parse_spec, prune, tidy, validate};
use crate::langs::RepoFiles;
use crate::ReadControl;

fn minimal(paths: Value) -> Value {
    json!({
        "openapi": "3.0.3",
        "info": {"title": "Shelves", "version": "1"},
        "paths": paths,
    })
}

#[test]
fn yaml_with_number_keys_and_merges_becomes_json() {
    let spec = parse_spec(
        "openapi: 3.0.1\ninfo: {title: Shelves, version: 1.2}\nx-base: &base\n  description: fine\npaths:\n  /books:\n    get:\n      responses:\n        200:\n          <<: *base\n",
    )
    .expect("spec");
    assert_eq!(spec["openapi"], "3.0.3");
    assert_eq!(spec["info"]["version"], "1.2");
    assert_eq!(
        spec["paths"]["/books"]["get"]["responses"]["200"]["description"],
        "fine"
    );
    assert!(validate(&spec).is_empty());
}

#[test]
fn swagger_2_bodies_forms_and_bases_are_rewritten() {
    let spec = parse_spec(
        &json!({
            "swagger": "2.0",
            "info": {"title": "Shelves", "version": "1"},
            "host": "example.test",
            "basePath": "/api",
            "schemes": ["https"],
            "consumes": ["application/json"],
            "definitions": {"Book": {"type": "object", "properties": {"title": {"type": "string"}}}},
            "securityDefinitions": {"basic": {"type": "basic"}},
            "paths": {
                "/books": {"post": {
                    "parameters": [
                        {"name": "dry", "in": "query", "type": "boolean"},
                        {"name": "book", "in": "body", "required": true,
                         "schema": {"$ref": "#/definitions/Book"}},
                    ],
                    "responses": {"200": {"description": "ok", "schema": {"$ref": "#/definitions/Book"}}},
                }},
                "/covers": {"post": {
                    "parameters": [{"name": "cover", "in": "formData", "type": "file"}],
                    "responses": {"204": {"description": "ok"}},
                }},
            },
        })
        .to_string(),
    )
    .expect("spec");
    assert!(validate(&spec).is_empty(), "{:?}", validate(&spec));
    assert_eq!(spec["servers"][0]["url"], "https://example.test/api");
    let post = &spec["paths"]["/books"]["post"];
    assert_eq!(post["parameters"][0]["schema"]["type"], "boolean");
    assert_eq!(
        post["requestBody"]["content"]["application/json"]["schema"]["$ref"],
        "#/components/schemas/Book"
    );
    let cover = &spec["paths"]["/covers"]["post"]["requestBody"]["content"];
    assert_eq!(
        cover["multipart/form-data"]["schema"]["properties"]["cover"]["format"],
        "binary"
    );
    assert_eq!(
        spec["components"]["securitySchemes"]["basic"]["scheme"],
        "basic"
    );
}

#[test]
fn openapi_3_1_null_types_become_nullable() {
    let spec = parse_spec(
        &json!({
            "openapi": "3.1.0",
            "info": {"title": "t", "version": "1"},
            "components": {"schemas": {
                "A": {"type": ["string", "null"]},
                "B": {"anyOf": [{"$ref": "#/components/schemas/A"}, {"type": "null"}]},
                "C": {"type": "integer", "exclusiveMinimum": 3},
                "D": {"type": "object", "properties": {"const": {"const": "x"}}},
            }},
        })
        .to_string(),
    )
    .expect("spec");
    let schemas = &spec["components"]["schemas"];
    assert_eq!(schemas["A"], json!({"type": "string", "nullable": true}));
    assert_eq!(schemas["B"]["nullable"], true);
    assert_eq!(schemas["B"]["allOf"][0]["$ref"], "#/components/schemas/A");
    assert_eq!(schemas["C"]["minimum"], 3);
    assert_eq!(schemas["C"]["exclusiveMinimum"], true);
    assert_eq!(schemas["D"]["properties"]["const"]["enum"], json!(["x"]));
    assert!(validate(&spec).is_empty());
}

#[test]
fn fields_stay_in_their_order_when_one_is_taken_out() {
    let spec = parse_spec(
        "openapi: 3.1.0\ninfo: {title: t, version: '1'}\ncomponents:\n  schemas:\n    Book:\n      $id: book\n      type: object\n      title: Book\n      properties: {title: {type: string}, pages: {type: integer}, author: {type: string}}\n      description: A book.\n",
    )
    .expect("spec");
    let book = &spec["components"]["schemas"]["Book"];
    let keys = |v: &Value| -> Vec<String> { v.as_object().unwrap().keys().cloned().collect() };
    assert_eq!(keys(book), ["type", "title", "properties", "description"]);
    assert_eq!(keys(&book["properties"]), ["title", "pages", "author"]);
}

#[test]
fn text_that_is_no_spec_is_refused() {
    assert!(parse_spec("just: yaml").is_err());
    assert!(parse_spec("- a\n- b").is_err());
    assert!(parse_spec("{").is_err());
    assert!(parse_spec("swagger: '1.2'").is_err());
}

#[test]
fn deref_stops_at_a_type_that_holds_itself() {
    let mut spec = minimal(json!({}));
    spec["components"] = json!({"schemas": {
        "Node": {"type": "object", "properties": {
            "name": {"$ref": "#/components/schemas/Name"},
            "next": {"$ref": "#/components/schemas/Node"},
        }},
        "Name": {"type": "string"},
    }});
    let whole = deref(&spec, &json!({"$ref": "#/components/schemas/Node"}));
    assert_eq!(whole["properties"]["name"], json!({"type": "string"}));
    assert_eq!(
        whole["properties"]["next"],
        json!({"$ref": "#/components/schemas/Node"})
    );
}

#[test]
fn examples_fit_their_schema() {
    let mut spec = minimal(json!({}));
    spec["components"] = json!({"schemas": {
        "Book": {"type": "object", "required": ["title"], "properties": {
            "title": {"type": "string", "minLength": 6},
            "pages": {"type": "integer", "minimum": 10, "exclusiveMinimum": true},
            "kind": {"type": "string", "enum": ["paper", "audio"]},
            "code": {"type": "string", "pattern": "^[A-Z]{2}\\d{3}$"},
            "sequels": {"type": "array", "items": {"$ref": "#/components/schemas/Book"}},
        }},
    }});
    let sample = example_for(&spec, &json!({"$ref": "#/components/schemas/Book"}));
    assert_eq!(sample["title"].as_str().map(str::len), Some(6));
    assert_eq!(sample["pages"], 11);
    assert_eq!(sample["kind"], "paper");
    assert_eq!(sample["code"], "AA111");
    assert_eq!(sample["sequels"], json!([]));
}

#[test]
fn problems_are_found_and_repaired() {
    let mut spec = minimal(json!({
        "/books/{id}": {
            "get": {"operationId": "read", "responses": {}},
            "put": {
                "operationId": "read",
                "parameters": [{"name": "gone", "in": "path"}],
                "requestBody": {"content": {"application/json": {
                    "schema": {"$ref": "#/components/schemas/Missing"},
                }}},
                "responses": {"200": {"content": {"application/json": {
                    "schema": {"type": "array"},
                }}}},
                "security": [{"nobody": []}],
            },
        },
    }));
    assert!(validate(&spec).len() >= 7, "{:?}", validate(&spec));
    tidy(&mut spec);
    assert_eq!(validate(&spec), Vec::<String>::new());
    let put = &spec["paths"]["/books/{id}"]["put"];
    assert_eq!(put["parameters"][0]["name"], "id");
    assert_eq!(put["operationId"], "read_2");
}

#[test]
fn two_paths_that_differ_only_in_names_are_a_problem() {
    let get = json!({"get": {
        "parameters": [], "responses": {"200": {"description": "ok"}},
    }});
    let spec = minimal(json!({"/a/": get, "/a": get}));
    assert!(validate(&spec).is_empty());
    let named = |name: &str| {
        json!({"get": {
            "parameters": [{"name": name, "in": "path", "required": true, "schema": {}}],
            "responses": {"200": {"description": "ok"}},
        }})
    };
    let spec = minimal(json!({"/a/{x}": named("x"), "/a/{y}": named("y")}));
    assert_eq!(validate(&spec).len(), 1);
}

#[test]
fn imported_types_keep_their_own_meaning() {
    let from = json!({"components": {"schemas": {
        "Book": {"type": "object", "properties": {"by": {"$ref": "#/components/schemas/Person"}}},
        "Person": {"type": "string"},
    }}});
    let mut into = minimal(json!({}));
    into["components"] = json!({"schemas": {"Person": {"type": "integer"}, "Unused": {}}});
    let mut names = Names::default();
    let node = import(
        &from,
        &json!({"schema": {"$ref": "#/components/schemas/Book"}}),
        &mut into,
        &mut names,
    );
    assert_eq!(node["schema"]["$ref"], "#/components/schemas/Book");
    let schemas = &into["components"]["schemas"];
    assert_eq!(
        schemas["Book"]["properties"]["by"]["$ref"],
        "#/components/schemas/Person_2"
    );
    assert_eq!(schemas["Person"]["type"], "integer");
    into["paths"] = json!({"/x": node});
    prune(&mut into);
    assert!(into["components"]["schemas"].get("Unused").is_none());
    assert!(into["components"]["schemas"].get("Person_2").is_some());
}

#[test]
fn own_specs_are_found_with_the_files_they_refer_to() {
    let dir = tempfile::tempdir().expect("temp folder");
    let write = |name: &str, text: &str| {
        let path = dir.path().join(name);
        std::fs::create_dir_all(path.parent().expect("folder")).expect("folder");
        std::fs::write(path, text).expect("file");
    };
    write(
        "docs/openapi.yaml",
        "openapi: 3.0.0\ninfo: {title: Shelves, version: '1'}\npaths:\n  /books:\n    get:\n      responses:\n        '200':\n          description: ok\n          content:\n            application/json:\n              schema:\n                $ref: 'types/book.yaml#/Book'\n",
    );
    write(
        "docs/types/book.yaml",
        "Book:\n  type: object\n  properties:\n    next: {$ref: '#/Book'}\n",
    );
    write("package.json", "{\"name\": \"no spec\"}");
    let repo = RepoFiles::open(dir.path(), &ReadControl::default());
    let specs = find_own_specs(&repo);
    assert_eq!(specs.len(), 1);
    assert_eq!(specs[0].file, "docs/openapi.yaml");
    assert_eq!(specs[0].line_of("/books", "get"), Some(5));
    let spec = &specs[0].spec;
    assert!(validate(spec).is_empty(), "{:?}", validate(spec));
    let book = &spec["components"]["schemas"]["Book"];
    assert_eq!(
        book["properties"]["next"]["$ref"],
        "#/components/schemas/Book"
    );
}
