//! Small programs whose routes come from an OpenAPI document or a folder.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use serde_json::json;

use super::read_sources;
use crate::langs::script::Sources;
use crate::langs::Found;
use crate::model::{Auth, Op, Place, Request};

fn read(files: &[(&str, &str)]) -> Found {
    let mut texts: BTreeMap<String, String> = files
        .iter()
        .map(|(rel, text)| ((*rel).to_owned(), (*text).to_owned()))
        .collect();
    let package = json!({"name": "museum", "dependencies": {
        "express": "^4.18.0", "express-openapi": "^12.0.0"
    }});
    texts
        .entry("package.json".to_owned())
        .or_insert_with(|| package.to_string());
    let paths: BTreeSet<String> = texts.keys().cloned().collect();
    read_sources(Sources { texts, paths }, Arc::new(AtomicBool::new(false)))
}

fn routes(found: &Found) -> Vec<String> {
    let mut out: Vec<String> = found
        .ops
        .iter()
        .map(|o| format!("{} {}", o.method, o.path))
        .collect();
    out.sort();
    out
}

fn op<'a>(found: &'a Found, method: &str, path: &str) -> &'a Op {
    found
        .ops
        .iter()
        .find(|o| o.method == method && o.path == path)
        .unwrap_or_else(|| panic!("{method} {path} is not in {:?}", routes(found)))
}

fn reasons(found: &Found) -> Vec<String> {
    found
        .needs_look
        .iter()
        .map(|n| format!("{}:{} {}", n.file, n.line, n.reason))
        .collect()
}

const DOC: &str = r#"
module.exports = {
  swagger: '2.0',
  basePath: '/museum/',
  info: { title: 'Museum', version: '1' },
  definitions: { Vase: { type: 'object', required: ['age'], properties: { age: { type: 'integer' } } } },
  parameters: { Page: { in: 'query', name: 'page', type: 'integer' } },
  securityDefinitions: { badge: { type: 'apiKey', in: 'header', name: 'X-Badge' } },
  paths: {},
};
"#;

#[test]
fn a_folder_of_paths() {
    let found = read(&[
        (
            "src/app.js",
            r#"
const express = require('express');
const { initialize } = require('express-openapi');
const store = require('./store');
const app = express();
const inner = express.Router();
initialize({
  app: inner,
  apiDoc: require('./doc'),
  dependencies: { store },
  paths: './src/paths',
  docsPath: '/spec',
});
app.use('/v2', inner);
app.listen(3000);
"#,
        ),
        ("src/doc.js", DOC),
        ("src/store.js", "module.exports = { all: () => [] };\n"),
        (
            "src/paths/vases/index.js",
            r#"
module.exports = function (store) {
  const operations = { GET, POST: [check, add] };
  function GET(req, res) { res.json(store.all()); }
  GET.apiDoc = {
    summary: 'All vases',
    operationId: 'listVases',
    parameters: [{ $ref: '#/parameters/Page' }],
    responses: { 200: { description: 'ok', schema: { type: 'array', items: { $ref: '#/definitions/Vase' } } } },
  };
  function check(req, res, next) { next(); }
  function add(req, res) { res.status(201).json({ done: true }); }
  add.apiDoc = {
    parameters: [{ in: 'body', name: 'vase', required: true, schema: { $ref: '#/definitions/Vase' } }],
    security: [{ badge: [] }],
    responses: { 201: { description: 'made' } },
  };
  return operations;
};
"#,
        ),
        (
            "src/paths/vases/{vaseId}.js",
            r#"
module.exports = {
  parameters: [{ in: 'path', name: 'vaseId', type: 'integer', required: true }],
  get: (req, res) => res.json({ id: 1 }),
  del: function (req, res) { res.sendStatus(204); },
};
"#,
        ),
    ]);
    assert_eq!(
        routes(&found),
        [
            "DELETE /v2/museum/vases/{vaseId}",
            "GET /v2/museum/spec",
            "GET /v2/museum/vases",
            "GET /v2/museum/vases/{vaseId}",
            "POST /v2/museum/vases",
        ],
        "{:?}",
        reasons(&found)
    );
    assert!(found.needs_look.is_empty(), "{:?}", reasons(&found));
    let list = op(&found, "GET", "/v2/museum/vases");
    assert_eq!(list.file, "src/paths/vases/index.js");
    assert_eq!(list.summary.as_deref(), Some("All vases"));
    let page = list.params.iter().find(|p| p.name == "page").unwrap();
    assert_eq!(
        (page.place, &page.schema["type"]),
        (Place::Query, &json!("integer"))
    );
    let vase = list.replies[0].schema.clone().unwrap();
    assert_eq!(vase["type"], "array", "{vase}");
    assert!(vase["items"].get("$ref").is_some(), "{vase}");
    let add = op(&found, "POST", "/v2/museum/vases");
    assert!(matches!(add.auth, Auth::Schemes { .. }), "{:?}", add.auth);
    match &add.request {
        Request::Bodies { bodies, required } => {
            assert_eq!(bodies[0].mime, "application/json");
            assert!(
                *required && bodies[0].schema.get("$ref").is_some(),
                "{bodies:?}"
            );
        }
        other => panic!("{other:?}"),
    }
    let one = op(&found, "GET", "/v2/museum/vases/{vaseId}");
    assert_eq!(one.params[0].schema["type"], "integer");
}

#[test]
fn a_list_of_paths_from_names() {
    let found = read(&[
        (
            "server.js",
            r#"
const express = require('express');
const openapi = require('express-openapi');
const app = express();
const names = ['halls', 'halls/{hallId}', 'guides'];
const both = (item) => [item, { path: item.path + '/history', module: require('./history') }];
openapi.initialize({
  app,
  apiDoc: { openapi: '3.0.0', servers: [{ url: 'https://museum.test/api/v1' }], info: {}, paths: {} },
  paths: names.map((n) => ({ path: '/' + n, module: require('./routers/' + n) })).flatMap(both),
  exposeApiDocs: false,
});
app.listen(3000);
"#,
        ),
        (
            "history.js",
            "module.exports = { GET: (req, res) => res.json([]) };\n",
        ),
        (
            "routers/halls.js",
            r#"
const list = (req, res) => res.json([]);
const POST = [(req, res, next) => next(), (req, res) => res.status(201).end()];
POST.apiDoc = { summary: 'New hall', requestBody: { content: { 'application/json': { schema: { type: 'object', properties: { floor: { type: 'integer' } } } } } }, responses: {} };
module.exports = { GET: list, POST };
"#,
        ),
        (
            "routers/halls/{hallId}.js",
            "exports.PUT = (req, res) => res.json({ floor: req.body.floor });\n",
        ),
        (
            "routers/guides.js",
            "module.exports = () => ({ PATCH: (req, res) => res.sendStatus(204) });\n",
        ),
    ]);
    assert_eq!(
        routes(&found),
        [
            "GET /api/v1/guides/history",
            "GET /api/v1/halls",
            "GET /api/v1/halls/history",
            "GET /api/v1/halls/{hallId}/history",
            "PATCH /api/v1/guides",
            "POST /api/v1/halls",
            "PUT /api/v1/halls/{hallId}",
        ],
        "{:?}",
        reasons(&found)
    );
    assert!(found.needs_look.is_empty(), "{:?}", reasons(&found));
    let new = op(&found, "POST", "/api/v1/halls");
    assert_eq!(new.summary.as_deref(), Some("New hall"));
}

#[test]
fn operations_by_name_and_a_document_in_yaml() {
    let found = read(&[
        (
            "app.ts",
            r#"
import express from 'express';
import { initialize } from 'express-openapi';
import { listCoins, addCoin } from './coins';
const app = express();
initialize({
  app,
  apiDoc: './museum.yml',
  operations: { listCoins, addCoin },
  paths: 'dist/paths',
  routesGlob: '**/*.{ts,js}',
  routesIndexFileRegExp: /(?:index)?\.[tj]s$/,
  pathsIgnore: /private$/,
  exposeApiDocs: false,
});
app.listen(3000);
"#,
        ),
        (
            "museum.yml",
            r#"
openapi: 3.0.0
info: { title: Museum, version: '1' }
servers:
  - url: /open
paths:
  /coins:
    get:
      operationId: listCoins
      parameters:
        - { in: query, name: metal, schema: { type: string } }
      responses: { '200': { description: ok } }
    post:
      operationId: addCoin
      responses: { '201': { description: made } }
"#,
        ),
        (
            "coins.ts",
            "export const listCoins = (req, res) => res.json([]);\nexport const addCoin = (req, res) => res.status(201).end();\n",
        ),
        (
            "src/paths/tours/index.ts",
            r#"
export default function () {
  async function GET(req, res) { res.json({ next: 'noon' }); }
  GET.apiDoc = `
    summary: Next tour
    parameters:
      - { in: query, name: day, schema: { type: string, format: date } }
    responses:
      200:
        description: ok
  `;
  return { GET };
}
"#,
        ),
        ("src/paths/private.ts", "export const GET = (req, res) => res.end();\n"),
    ]);
    assert_eq!(
        routes(&found),
        ["GET /open/coins", "GET /open/tours", "POST /open/coins"],
        "{:?}",
        reasons(&found)
    );
    let coins = op(&found, "GET", "/open/coins");
    assert_eq!((coins.file.as_str(), coins.line), ("coins.ts", 1));
    assert_eq!(coins.params[0].name, "metal");
    let tours = op(&found, "GET", "/open/tours");
    assert_eq!(tours.summary.as_deref(), Some("Next tour"));
    assert_eq!(tours.params[0].schema["format"], "date");
}

#[test]
fn what_stays_unknown_is_told() {
    let found = read(&[(
        "app.js",
        r#"
const app = require('express')();
const { initialize } = require('express-openapi');
initialize({
  app,
  apiDoc: loadFromSomewhere(),
  paths: [...process.env.PATHS.split(','), 'not/there'],
});
app.listen(3000);
"#,
    )]);
    let told = reasons(&found).join("\n");
    assert!(told.contains("base path"), "{told}");
    assert!(
        told.contains("folder with the paths was not found"),
        "{told}"
    );
    assert!(told.contains("Part of the list of paths"), "{told}");

    let found = read(&[(
        "app.js",
        r#"
const { initialize } = require('express-openapi');
module.exports = (server) => initialize({ app: server, apiDoc: {}, paths: './paths' });
"#,
    )]);
    assert!(!found.needs_look.is_empty());
}

#[test]
fn libraries_that_are_not_followed_are_told() {
    let found = read(&[
        (
            "app.js",
            r#"
const app = require('express')();
const OpenAPIBackend = require('openapi-backend').default;
const validator = require('express-openapi-validator');
const api = new OpenAPIBackend({ definition: './museum.yml', handlers: {} });
app.get('/health', (req, res) => res.json({ ok: true }));
app.use((req, res) => api.handleRequest(req, req, res));
"#,
        ),
        (
            "second.js",
            r#"
const app = require('express')();
const validator = require('express-openapi-validator');
app.use(validator.middleware({ apiSpec: './museum.yml', operationHandlers: __dirname }));
"#,
        ),
    ]);
    let told: Vec<String> = reasons(&found)
        .into_iter()
        .filter(|r| r.contains("from a document or a folder"))
        .collect();
    assert_eq!(told.len(), 2, "{told:?}");
    assert!(
        told[0].starts_with("app.js:3 ") && told[0].contains("openapi-backend"),
        "{told:?}"
    );
    assert!(told[1].starts_with("second.js:3 "), "{told:?}");
}

#[test]
fn two_documents_with_the_same_names() {
    let paths = |field: &str| {
        format!(
            "module.exports = {{ GET }};\nfunction GET(req, res) {{ res.end(); }}\nGET.apiDoc = {{ responses: {{ 200: {{ description: 'ok', content: {{ 'application/json': {{ schema: {{ $ref: '#/components/schemas/Coin' }} }} }} }} }} }}; // {field}\n"
        )
    };
    let (one, two) = (paths("one"), paths("two"));
    let found = read(&[
        (
            "app.js",
            r#"
const app = require('express')();
const { initialize } = require('express-openapi');
const doc = (url, field) => ({
  openapi: '3.0.0',
  servers: [{ url }],
  components: { schemas: { Coin: { type: 'object', properties: { [field]: { type: 'string' } } } } },
  paths: {},
});
initialize({ app, apiDoc: doc('/v1', 'metal'), paths: './one', exposeApiDocs: false });
initialize({ app, apiDoc: doc('/v2', 'mint'), paths: './two', exposeApiDocs: false });
app.listen(3000);
"#,
        ),
        ("one/coins.js", &one),
        ("two/coins.js", &two),
    ]);
    let target = |path: &str| {
        let schema = op(&found, "GET", path).replies[0].schema.clone().unwrap();
        schema["$ref"].as_str().unwrap_or_default().to_owned()
    };
    assert_ne!(target("/v1/coins"), target("/v2/coins"));
}
