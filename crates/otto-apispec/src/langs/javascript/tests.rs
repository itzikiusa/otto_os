//! Small programs with invented routes, one per framework.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use serde_json::json;

use super::read_sources;
use crate::langs::script::Sources;
use crate::langs::Found;
use crate::model::{Auth, Op, Place, Request, Scheme};

fn read(files: &[(&str, &str)]) -> Found {
    let texts: BTreeMap<String, String> = files
        .iter()
        .map(|(rel, text)| ((*rel).to_owned(), (*text).to_owned()))
        .collect();
    let paths: BTreeSet<String> = texts.keys().cloned().collect();
    read_sources(Sources { texts, paths }, Arc::new(AtomicBool::new(false)))
}

fn package(library: &str, version: &str) -> String {
    json!({"name": "greenhouse", "dependencies": {library: version}}).to_string()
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

fn names(op: &Op, place: Place) -> Vec<&str> {
    op.params
        .iter()
        .filter(|p| p.place == place)
        .map(|p| p.name.as_str())
        .collect()
}

fn statuses(op: &Op) -> Vec<Option<i64>> {
    let mut out: Vec<Option<i64>> = op.replies.iter().map(|r| r.status).collect();
    out.sort();
    out
}

fn schemes(op: &Op) -> Vec<Vec<Scheme>> {
    match &op.auth {
        Auth::Schemes { any_of, .. } => any_of.clone(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_namespace_gives_its_fields_in_a_fixed_order() {
    let found = read(&[
        ("package.json", &package("express", "^4.18.0")),
        (
            "src/app.ts",
            r#"
import express from 'express';
export namespace Sizes {
  export const wide = 4;
  export const tall = 3;
  export const deep = 2;
  export const flat = 'no';
  export const bare = true;
  export const area = 12;
}
const app = express();
app.get('/sizes', (req, res) => res.json(Sizes));
"#,
        ),
    ]);
    let sizes = op(&found, "GET", "/sizes").replies[0].schema.clone();
    let sizes = sizes.expect("a schema");
    let fields = sizes["properties"]
        .as_object()
        .unwrap_or_else(|| panic!("{sizes}"));
    let fields: Vec<&str> = fields.keys().map(String::as_str).collect();
    assert_eq!(fields, ["area", "bare", "deep", "flat", "tall", "wide"]);
}

#[test]
fn express_routers_across_files() {
    let found = read(&[
        ("package.json", &package("express", "^4.18.0")),
        (
            "src/app.js",
            r#"
const express = require('express');
const beds = require('./beds');
const { needToken } = require('./guard');
const app = express();
app.use(express.json());
app.get('/health', (req, res) => res.json({ ok: true }));
app.use('/api/beds', needToken, beds);
for (const kind of ['seeds', 'tools']) {
  app.get('/stock/' + kind, (req, res) => res.send('ok'));
}
app.listen(3000);
"#,
        ),
        (
            "src/guard.js",
            r#"
exports.needToken = (req, res, next) => {
  const token = req.get('X-Garden-Key');
  if (!token) return res.status(401).json({ error: 'no key' });
  next();
};
"#,
        ),
        (
            "src/beds.js",
            r#"
const { Router } = require('express');
const router = Router();
router.get('/:bedId', (req, res) => {
  const { season } = req.query;
  res.json({ id: req.params.bedId, season });
});
router.post('/', (req, res) => {
  const { name, width } = req.body;
  res.status(201).json({ name, width });
});
module.exports = router;
"#,
        ),
    ]);
    assert_eq!(
        routes(&found),
        [
            "GET /api/beds/{bedId}",
            "GET /health",
            "GET /stock/seeds",
            "GET /stock/tools",
            "POST /api/beds",
        ]
    );
    let get = op(&found, "GET", "/api/beds/{bedId}");
    assert_eq!(names(get, Place::Path), ["bedId"]);
    assert_eq!(names(get, Place::Query), ["season"]);
    assert_eq!(schemes(get), [[Scheme::Header("X-Garden-Key".to_owned())]]);
    let post = op(&found, "POST", "/api/beds");
    assert!(statuses(post).contains(&Some(201)));
    match &post.request {
        Request::Bodies { bodies, .. } => {
            let props = &bodies[0].schema["properties"];
            assert!(props.get("name").is_some() && props.get("width").is_some());
        }
        other => panic!("{other:?}"),
    }
    assert!(matches!(op(&found, "GET", "/health").auth, Auth::None));
    assert!(found.needs_look.is_empty(), "{:?}", found.needs_look);
}

#[test]
fn what_is_not_known_is_said() {
    let found = read(&[
        ("package.json", &package("express", "^5.0.0")),
        (
            "app.js",
            r#"
import express from 'express';
const app = express();
app.get(process.env.HOOK_PATH, (req, res) => res.sendStatus(204));
app.get(process.env.PING_PATH || '/ping', (req, res) => res.sendStatus(204));
app.get(/^\/bed-(\d+)/, (req, res) => res.sendStatus(204));
const loose = express.Router();
loose.get('/lost', (req, res) => res.sendStatus(204));
"#,
        ),
    ]);
    assert_eq!(routes(&found), ["GET /ping"]);
    let lines: Vec<u32> = found.needs_look.iter().map(|n| n.line).collect();
    assert!(lines.contains(&4), "{:?}", found.needs_look);
    assert!(lines.contains(&6), "{:?}", found.needs_look);
    assert!(lines.contains(&8), "{:?}", found.needs_look);
    let notes = &op(&found, "GET", "/ping").notes;
    assert!(notes.iter().any(|n| n.contains("PING_PATH")), "{notes:?}");
}

#[test]
fn nest_controllers_with_prefix_version_and_types() {
    let found = read(&[
        ("package.json", &package("@nestjs/common", "^10.0.0")),
        (
            "src/main.ts",
            r#"
import { NestFactory } from '@nestjs/core';
import { VersioningType } from '@nestjs/common';
import { AppModule } from './app.module';
async function bootstrap() {
  const app = await NestFactory.create(AppModule);
  app.setGlobalPrefix('api', { exclude: ['ping'] });
  app.enableVersioning({ type: VersioningType.URI, defaultVersion: '1' });
  await app.listen(3000);
}
bootstrap();
"#,
        ),
        (
            "src/app.module.ts",
            r#"
import { Module } from '@nestjs/common';
import { PlantsController, PingController } from './plants.controller';
@Module({ controllers: [PlantsController, PingController] })
export class AppModule {}
"#,
        ),
        (
            "src/plants.controller.ts",
            r#"
import { Body, Controller, Delete, Get, HttpCode, Param, ParseIntPipe, Post, Query, VERSION_NEUTRAL, UseGuards } from '@nestjs/common';
import { AuthGuard } from '@nestjs/passport';
import { PassportStrategy } from '@nestjs/passport';
import { ExtractJwt, Strategy } from 'passport-jwt';

export class JwtStrategy extends PassportStrategy(Strategy) {
  constructor() {
    super({ jwtFromRequest: ExtractJwt.fromAuthHeaderAsBearerToken() });
  }
}
export class CreatePlant {
  name: string;
  height?: number;
}
export class Plant extends CreatePlant {
  id: number;
}
@Controller('plants')
export class PlantsController {
  @Get()
  list(@Query('page') page?: number): Plant[] { return []; }
  @Get(':id')
  one(@Param('id', ParseIntPipe) id: number): Promise<Plant> { return null; }
  @UseGuards(AuthGuard('jwt'))
  @Post()
  make(@Body() body: CreatePlant): Plant { return null; }
  @Delete(':id')
  @HttpCode(204)
  drop(@Param('id') id: string): void {}
}
@Controller({ path: 'ping', version: VERSION_NEUTRAL })
export class PingController {
  @Get()
  ping(): string { return 'pong'; }
}
"#,
        ),
    ]);
    assert_eq!(
        routes(&found),
        [
            "DELETE /api/v1/plants/{id}",
            "GET /api/v1/plants",
            "GET /api/v1/plants/{id}",
            "GET /ping",
            "POST /api/v1/plants",
        ]
    );
    let make = op(&found, "POST", "/api/v1/plants");
    assert_eq!(make.framework, "nestjs");
    assert!(statuses(make).contains(&Some(201)));
    assert_eq!(schemes(make), [[Scheme::Bearer]]);
    let one = op(&found, "GET", "/api/v1/plants/{id}");
    assert_eq!(one.params[0].schema["type"], "integer");
    assert!(found.components.schemas.contains_key("Plant"));
    assert_eq!(
        found.components.schemas["CreatePlant"]["required"],
        json!(["name"])
    );
    assert_eq!(
        statuses(op(&found, "DELETE", "/api/v1/plants/{id}")),
        [Some(204)]
    );
}

#[test]
fn fastify_plugins_and_schemas() {
    let found = read(&[
        ("package.json", &package("fastify", "^5.0.0")),
        (
            "server.ts",
            r#"
import Fastify from 'fastify';
import jars from './jars';
const app = Fastify();
app.register(jars, { prefix: '/v2/jars' });
app.listen({ port: 1 });
"#,
        ),
        (
            "jars.ts",
            r#"
export default async function jars(app, opts) {
  app.get('/:jar', {
    schema: {
      params: { type: 'object', properties: { jar: { type: 'integer' } }, required: ['jar'] },
      response: { 200: { type: 'object', properties: { label: { type: 'string' } } } },
    },
  }, async (request) => ({ label: 'x' }));
  app.route({ method: ['PUT', 'PATCH'], url: '/:jar', handler: async (request, reply) => {
    reply.code(204).send();
  } });
}
"#,
        ),
    ]);
    assert_eq!(
        routes(&found),
        [
            "GET /v2/jars/{jar}",
            "PATCH /v2/jars/{jar}",
            "PUT /v2/jars/{jar}",
        ]
    );
    let get = op(&found, "GET", "/v2/jars/{jar}");
    assert_eq!(get.params[0].schema["type"], "integer");
    let schema = get.replies[0].schema.as_ref().unwrap();
    assert_eq!(schema["properties"]["label"]["type"], "string");
}

#[test]
fn koa_hono_and_hapi() {
    let found = read(&[
        (
            "package.json",
            r#"{"dependencies": {"koa": "2", "@koa/router": "12", "hono": "4", "@hapi/hapi": "21", "zod": "3", "@hono/zod-validator": "1"}}"#,
        ),
        (
            "koa.js",
            r#"
const Koa = require('koa');
const Router = require('@koa/router');
const app = new Koa();
const inner = new Router({ prefix: '/pots' });
inner.get('/:potId', (ctx) => { ctx.body = { id: ctx.params.potId }; });
const outer = new Router({ prefix: '/k' });
outer.use(inner.routes());
app.use(outer.routes());
"#,
        ),
        (
            "hono.ts",
            r#"
import { Hono } from 'hono';
import { bearerAuth } from 'hono/bearer-auth';
import { zValidator } from '@hono/zod-validator';
import { z } from 'zod';
const sub = new Hono();
sub.use('*', bearerAuth({ token: 't' }));
sub.post('/', zValidator('json', z.object({ name: z.string(), size: z.number().optional() })), (c) => {
  const body = c.req.valid('json');
  return c.json({ name: body.name }, 201);
});
const app = new Hono().basePath('/h');
app.route('/vases', sub);
export default app;
"#,
        ),
        (
            "hapi.js",
            r#"
const Hapi = require('@hapi/hapi');
const start = async () => {
  const server = Hapi.server({ port: 1 });
  server.route([{ method: 'GET', path: '/w/{well}', handler: (request, h) => h.response({ deep: 3 }).code(200) }]);
};
start();
"#,
        ),
    ]);
    assert_eq!(
        routes(&found),
        ["GET /k/pots/{potId}", "GET /w/{well}", "POST /h/vases"]
    );
    let post = op(&found, "POST", "/h/vases");
    assert_eq!(schemes(post), [[Scheme::Bearer]]);
    assert!(statuses(post).contains(&Some(201)));
    match &post.request {
        Request::Bodies { bodies, .. } => {
            assert_eq!(bodies[0].schema["required"], json!(["name"]));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn routes_given_by_files() {
    let found = read(&[
        ("web/package.json", &package("next", "15.0.0")),
        ("web/next.config.js", "module.exports = { basePath: '/shop' };"),
        (
            "web/app/(open)/api/lamps/[lampId]/route.ts",
            r#"
import { NextResponse } from 'next/server';
export async function GET(request: Request, { params }: { params: Promise<{ lampId: string }> }) {
  const { lampId } = await params;
  return NextResponse.json({ lampId });
}
export const DELETE = async () => new Response(null, { status: 204 });
"#,
        ),
        (
            "web/pages/api/bulbs/index.js",
            r#"
export default function handler(req, res) {
  if (req.method === 'POST') {
    res.status(201).json({ made: true });
  } else if (req.method === 'GET') {
    res.status(200).json([]);
  } else {
    res.status(405).end();
  }
}
"#,
        ),
        ("kit/package.json", &package("@sveltejs/kit", "2.0.0")),
        (
            "kit/src/routes/wicks/[[size]]/+server.js",
            "import { json } from '@sveltejs/kit';\nexport function GET({ params }) { return json({ size: params.size }); }\n",
        ),
        ("nuxt/package.json", &package("nuxt", "3.0.0")),
        (
            "nuxt/server/api/wax/[id].put.ts",
            "export default defineEventHandler(async (event) => {\n  const body = await readBody(event);\n  return { id: getRouterParam(event, 'id'), hue: body.hue };\n});\n",
        ),
        ("mix/package.json", &package("@remix-run/node", "2.0.0")),
        (
            "mix/app/routes/api.flames.$flameId.ts",
            "import { json } from '@remix-run/node';\nexport async function loader({ params }) { return json({ id: params.flameId }); }\n",
        ),
        (
            "mix/app/routes/about.tsx",
            "export async function loader() { return null; }\nexport default function About() { return null; }\n",
        ),
    ]);
    assert_eq!(
        routes(&found),
        [
            "DELETE /shop/api/lamps/{lampId}",
            "GET /api/flames/{flameId}",
            "GET /shop/api/bulbs",
            "GET /shop/api/lamps/{lampId}",
            "GET /wicks",
            "GET /wicks/{size}",
            "POST /shop/api/bulbs",
            "PUT /api/wax/{id}",
        ]
    );
    assert_eq!(statuses(op(&found, "POST", "/shop/api/bulbs")), [Some(201)]);
}

#[test]
fn adonis_groups_and_resources() {
    let found = read(&[
        (
            "package.json",
            r##"{"dependencies": {"@adonisjs/core": "6.0.0"}, "imports": {"#start/*": "./start/*.js"}}"##,
        ),
        (
            "start/routes.ts",
            r#"
import router from '@adonisjs/core/services/router'
import { middleware } from '#start/kernel'
const KitesController = () => import('../app/kites_controller.js')
router.group(() => {
  router.resource('fields.kites', KitesController).apiOnly().except(['destroy'])
  router.get('/wind', async ({ response }) => response.ok({ speed: 4 })).use(middleware.auth({ guards: ['api'] }))
}).prefix('/api')
"#,
        ),
        (
            "start/kernel.ts",
            r#"
import router from '@adonisjs/core/services/router'
export const middleware = router.named({ auth: () => import('../app/auth_middleware.js') })
"#,
        ),
        (
            "app/auth_middleware.ts",
            r#"
export default class AuthMiddleware {
  async handle(ctx, next, options = {}) {
    await ctx.auth.authenticateUsing(options.guards)
    return next()
  }
}
"#,
        ),
        (
            "config/auth.ts",
            r#"
import { defineConfig } from '@adonisjs/auth'
import { tokensGuard } from '@adonisjs/auth/access_tokens'
export default defineConfig({ default: 'api', guards: { api: tokensGuard({}) } })
"#,
        ),
        (
            "app/kites_controller.ts",
            "export default class KitesController {\n  async index() { return [] }\n  async store({ request }) { return request.only(['colour']) }\n  async show({ params }) { return { id: params.id } }\n  async update() { return {} }\n}\n",
        ),
    ]);
    assert_eq!(
        routes(&found),
        [
            "GET /api/fields/{field_id}/kites",
            "GET /api/fields/{field_id}/kites/{id}",
            "GET /api/wind",
            "PATCH /api/fields/{field_id}/kites/{id}",
            "POST /api/fields/{field_id}/kites",
            "PUT /api/fields/{field_id}/kites/{id}",
        ]
    );
    assert_eq!(schemes(op(&found, "GET", "/api/wind")), [[Scheme::Bearer]]);
}

#[test]
fn elysia_and_restify() {
    let found = read(&[
        (
            "package.json",
            r#"{"dependencies": {"elysia": "1", "restify": "11"}}"#,
        ),
        (
            "e.ts",
            r#"
import { Elysia, t } from 'elysia';
const nests = new Elysia({ prefix: '/nests' })
  .get('/:id', ({ params }) => ({ id: params.id }), { params: t.Object({ id: t.Number() }) })
  .post('/', ({ body }) => body, { body: t.Object({ eggs: t.Integer() }) });
new Elysia().use(nests).group('/old', (app) => app.get('/hut', 'hut')).listen(1);
"#,
        ),
        (
            "r.js",
            r#"
const restify = require('restify');
const server = restify.createServer();
server.del('/roofs/:id', (req, res, next) => { res.send(204); return next(); });
"#,
        ),
    ]);
    assert_eq!(
        routes(&found),
        [
            "DELETE /roofs/{id}",
            "GET /nests/{id}",
            "GET /old/hut",
            "POST /nests/",
        ]
    );
}

#[test]
fn unlisted_libraries_are_read_by_their_shape() {
    let found = read(&[
        ("package.json", &package("tiny-web", "1.0.0")),
        (
            "main.js",
            r#"
import { createWeb } from 'tiny-web';
const web = createWeb();
web.get('/sails/:id', (req, res) => { res.send('x'); });
export const table = [
  { method: 'POST', path: '/masts', handler: (req, res) => { res.status(202).end(); } },
];
"#,
        ),
        (
            "client.js",
            "import axios from 'axios';\nexport const load = () => axios.get('/sails/1', { timeout: 3 });\n",
        ),
    ]);
    assert_eq!(routes(&found), ["GET /sails/{id}", "POST /masts"]);
    assert!(found.ops.iter().all(|o| o.framework == "generic"));
}

#[test]
fn versions_of_one_path_are_one_operation() {
    let found = read(&[
        ("package.json", &package("restify", "^6.4.0")),
        (
            "app.js",
            r#"
const restify = require('restify');
const server = restify.createServer({ version: '1.0.0' });
function first(req, res, next) { res.send({ a: 1 }); next(); }
function second(req, res, next) { res.send({ a: 1, unit: req.query.unit }); next(); }
server.get({ path: '/kilns/:kilnId', version: '1.0.0' }, first);
server.get({ path: '/kilns/:kilnId', version: ['2.0.0', '2.1.0'] }, second);
server.get('/ovens', first);
server.listen(8080);
"#,
        ),
    ]);
    assert_eq!(routes(&found), ["GET /kilns/{kilnId}", "GET /ovens"]);
    let get = op(&found, "GET", "/kilns/{kilnId}");
    assert_eq!(names(get, Place::Header), ["accept-version"]);
    assert_eq!(names(get, Place::Query), ["unit"]);
    let version = get
        .params
        .iter()
        .find(|p| p.place == Place::Header)
        .unwrap();
    assert!(!version.required);
    assert_eq!(
        version.description.as_deref(),
        Some("The version asked for: 1.0.0, 2.0.0, 2.1.0.")
    );
    assert!(get
        .notes
        .contains(&"Handler second: version 2.0.0, 2.1.0.".to_owned()));
    assert!(names(op(&found, "GET", "/ovens"), Place::Header).is_empty());
}

#[test]
fn candidates_of_a_conditional_handler() {
    let found = read(&[
        ("package.json", &package("restify", "^11.1.0")),
        (
            "app.js",
            r#"
const restify = require('restify');
const { conditionalHandler } = restify.plugins;
const server = restify.createServer();
server.put('/kilns/:kilnId', restify.plugins.bodyParser(), conditionalHandler([
  { version: '1.0.0', handler: (req, res, next) => { res.send(204); next(); } },
  { version: '2.0.0', handler: [
    (req, res, next) => next(),
    (req, res, next) => { res.send(200, { heat: req.body.heat }); next(); },
  ] },
]));
server.listen(8080);
"#,
        ),
    ]);
    assert_eq!(routes(&found), ["PUT /kilns/{kilnId}"]);
    let put = op(&found, "PUT", "/kilns/{kilnId}");
    assert_eq!(names(put, Place::Header), ["accept-version"]);
    assert_eq!(statuses(put), [Some(200), Some(204)]);
    let Request::Bodies { required, .. } = &put.request else {
        panic!("{:?}", put.request)
    };
    assert!(!required);
}

#[test]
fn fastify_constraints_and_literal_colons() {
    let found = read(&[
        ("package.json", &package("fastify", "^4.0.0")),
        (
            "app.js",
            r#"
const fastify = require('fastify')();
fastify.route({ method: 'GET', url: '/kilns', constraints: { version: '1.2.0' }, handler: async () => ({ a: 1 }) });
fastify.route({ method: 'GET', url: '/kilns', constraints: { version: '2.0.0' }, handler: async () => ({ b: 2 }) });
fastify.post('/kilns::batch', async () => ({ ok: true }));
fastify.listen({ port: 1 });
"#,
        ),
    ]);
    assert_eq!(routes(&found), ["GET /kilns", "POST /kilns::batch"]);
    let get = op(&found, "GET", "/kilns");
    assert!(get
        .params
        .iter()
        .any(|p| p.name == "accept-version" && p.required));
    let batch = op(&found, "POST", "/kilns::batch");
    assert!(batch.params.is_empty());
    let (path, names) = crate::text::to_openapi_path(&batch.path);
    assert_eq!((path.as_str(), names.len()), ("/kilns:batch", 0));
}

#[test]
fn nest_versions_in_a_header() {
    let found = read(&[
        ("package.json", &package("@nestjs/common", "^10.0.0")),
        (
            "main.ts",
            r#"
import { NestFactory } from '@nestjs/core';
import { Controller, Get, Module, VersioningType } from '@nestjs/common';

@Controller({ path: 'kilns', version: '1' })
export class KilnsOne { @Get(':id') one(): { a: number } { return { a: 1 }; } }

@Controller({ path: 'kilns', version: '2' })
export class KilnsTwo { @Get(':id') two(): { b: string } { return { b: '' }; } }

@Module({ controllers: [KilnsOne, KilnsTwo] })
export class AppModule {}

async function start() {
  const app = await NestFactory.create(AppModule);
  app.enableVersioning({ type: VersioningType.HEADER, header: 'X-Kiln-Version' });
  await app.listen(3000);
}
start();
"#,
        ),
    ]);
    assert_eq!(routes(&found), ["GET /kilns/{id}"]);
    let get = op(&found, "GET", "/kilns/{id}");
    assert_eq!(names(get, Place::Header), ["X-Kiln-Version"]);
    assert_eq!(
        get.replies.iter().filter(|r| r.status == Some(200)).count(),
        2
    );
}

// ----- Code without an end -----

/// The reader as it runs for a repository: running out of stack would end the
/// whole process, so that none of these tests could fail on its own.
fn read_large(files: &[(&str, &str)]) -> Found {
    crate::langs::script::on_large_stack(|| read(files))
}

fn reasons(found: &Found) -> Vec<&str> {
    found.needs_look.iter().map(|n| n.reason.as_str()).collect()
}

#[test]
fn files_that_import_each_other() {
    let found = read_large(&[
        ("package.json", &package("express", "4.19.0")),
        (
            "src/a.js",
            "import express from 'express';\nimport { name } from './b';\nexport * from './b';\nexport const app = express();\nexport const port = 1;\napp.get('/' + name, (req, res) => res.send('ok'));\n",
        ),
        (
            "src/b.js",
            "import * as all from './a';\nexport * from './a';\nexport * from './b';\nexport const name = 'tides';\nfor (const one of Object.keys(all)) { console.log(one); }\nObject.values(all).forEach((x) => x);\n",
        ),
        ("src/c.js", "import * as all from './b';\nimport { missing } from './b';\nmissing(Object.keys({ ...all }));\n"),
    ]);
    assert_eq!(routes(&found), ["GET /tides"]);
}

#[test]
fn types_and_values_that_contain_themselves() {
    let found = read_large(&[
        ("package.json", &package("express", "4.19.0")),
        (
            "src/app.ts",
            r#"
import express from 'express';
import { z } from 'zod';
type Loop = Loop;
type One = Two;
type Two = One | One[];
type Json = string | Json[] | { [key: string]: Json };
interface Branch extends Partial<Branch> { left: Branch; right: Branch | null; all: Branch[] }
interface Odd extends Even { odd: string }
interface Even extends Odd { even: string }
type Wide<T> = Wide<T[]> & { item: T };
class Knot extends Knot { knot!: Knot }
const node: any = z.lazy(() => z.object({ size: z.number(), kids: z.array(node), more: node.partial() }));
const ring: any = { size: 1 };
ring.self = ring;
ring.twice = [ring, ring];
const list: any[] = [];
list.push(list, list);
const app = express();
app.get('/loop', (req, res) => { const x: Loop = make(); res.json(x); });
app.get('/one', (req, res) => { const x: One = make(); res.json(x); });
app.get('/json', (req, res) => { const x: Json = make(); res.json(x); });
app.get('/branch', (req, res) => { const x: Branch = make(); res.json(x); });
app.get('/odd', (req, res) => { const x: Odd = make(); res.json({ ...x, odd: x.odd }); });
app.get('/wide', (req, res) => { const x: Wide<string> = make(); res.json(x); });
app.get('/knot', (req, res) => { res.json(new Knot()); });
app.post('/node', (req, res) => { const x = node.parse(req.body); res.json(x); });
app.get('/ring', (req, res) => { res.json(ring); });
app.get('/list', (req, res) => { res.json(list.flat()); });
app.get('/used', list, (req, res) => { res.json({ ok: true }); });
"#,
        ),
    ]);
    assert_eq!(found.ops.len(), 11, "{:?}", routes(&found));
    let branch = &found.components.schemas["Branch"];
    assert_eq!(
        branch["properties"]["left"],
        json!({"$ref": "#/components/schemas/Branch"})
    );
}

#[test]
fn routers_mounted_into_each_other() {
    let found = read_large(&[
        ("package.json", &package("express", "4.19.0")),
        (
            "app.js",
            r#"
const express = require('express');
const app = express();
const quay = express.Router();
const crane = express.Router();
quay.get('/ropes', (req, res) => res.send('ok'));
crane.get('/hooks', (req, res) => res.send('ok'));
quay.use('/crane', crane);
crane.use('/quay', quay);
app.use('/quay', quay);
let row = express.Router();
row.get('/last', (req, res) => res.send('ok'));
for (let i = 0; i < 5000; i++) { const next = express.Router(); next.use('/n', row); next.use('/m', row); row = next; }
app.use('/row', row);
"#,
        ),
    ]);
    assert_eq!(routes(&found), ["GET /quay/crane/hooks", "GET /quay/ropes"]);
    assert!(
        reasons(&found).contains(&crate::langs::script::INSIDE_ITSELF),
        "{:?}",
        reasons(&found)
    );
}

#[test]
fn functions_that_call_each_other() {
    let found = read_large(&[
        ("package.json", &package("express", "4.19.0")),
        (
            "app.js",
            r#"
const express = require('express');
const app = express();
const even = (n) => (n === 0 ? 'even' : odd(n - 1));
const odd = (n) => (n === 0 ? 'odd' : even(n - 1));
function again() { return again; }
function deeper(x) { return deeper({ x, y: x }); }
class Ship { get next() { return this.next; } toJSON() { return this.toJSON(); } }
const wrap = (fn) => wrap((req, res) => fn(req, res));
function both(req, res, next) { either(req, res, next); }
function either(req, res, next) { both(req, res, next); next(); }
app.use(both);
app.get('/even', (req, res) => res.json({ kind: even(Number(req.query.n)) }));
app.get('/again', again(), (req, res) => res.json(again()()()));
app.get('/deeper', (req, res) => res.json(deeper(req.query.start)));
app.get('/ship', (req, res) => res.json({ ship: new Ship().next, whole: new Ship() }));
app.get('/wrapped', wrap((req, res) => res.send('ok')));
"#,
        ),
    ]);
    assert_eq!(found.ops.len(), 5, "{:?}", routes(&found));
    assert_eq!(names(op(&found, "GET", "/even"), Place::Query), ["n"]);
}

/// A file with one expression, and a route beside it in another one.
fn beside(code: &str) -> Found {
    let found = read_large(&[
        ("package.json", &package("express", "4.19.0")),
        ("deep.js", code),
        (
            "app.js",
            "const deep = require('./deep');\nconst app = require('express')();\napp.get('/tides', (req, res) => res.json(deep.value));\n",
        ),
    ]);
    assert_eq!(routes(&found), ["GET /tides"]);
    found
}

/// The same piece again and again, each on a line of its own: a file with one
/// endless line is the output of a build.
fn lines(piece: &str, times: usize) -> String {
    format!("{piece}\n").repeat(times)
}

#[test]
fn code_that_is_nested_very_deep() {
    let n = 40_000;
    for code in [
        format!("exports.value = {}1{};", lines("[", n), lines("]", n)),
        format!("exports.value = {}1{};", lines("{ a: ", n), lines(" }", n)),
        format!("exports.value = {}1{};", lines("f(", n), lines(")", n)),
        format!("exports.value = 'a'{};", lines(" + 'a'", n)),
        format!("exports.value = lib{};", lines(".a()", n)),
        format!("exports.value = {}1;", lines("!", n)),
        format!("exports.value = x{};", lines(" && x", n)),
        format!("exports.value = {}1;", lines("x ? 2 : ", n)),
        format!(
            "{}exports.value = 1;{}",
            lines("if (x) { ", n / 4),
            lines(" }", n / 4)
        ),
        format!(
            "exports.value = {}1{};",
            lines("(() => ", n),
            lines(")()", n)
        ),
    ] {
        beside(&code);
    }
    let found = beside(&format!(
        "exports.value = {}1{};",
        lines("f(", 150_000),
        lines(")", 150_000)
    ));
    assert!(
        reasons(&found).contains(&crate::langs::script::TOO_DEEP),
        "{:?}",
        reasons(&found)
    );
}

#[test]
fn a_type_that_is_nested_very_deep() {
    let n = 40_000;
    for ty in [
        format!("{}string{}", lines("Array<", n), lines(">", n)),
        format!("string{}", lines("[]", n)),
        format!("string{}", lines(" | number", n)),
        format!("{}string{}", lines("{ a: ", n), lines(" }", n)),
        format!("{}string{}", lines("(", n), lines(")", n)),
    ] {
        let code = format!(
            "import express from 'express';\nconst app = express();\ntype Deep = {ty};\napp.get('/tides', (req, res) => {{ const x: Deep = make(); res.json(x); }});\n"
        );
        let found = read_large(&[
            ("package.json", &package("express", "4.19.0")),
            ("app.ts", &code),
        ]);
        assert_eq!(routes(&found), ["GET /tides"]);
        // What is written and let go later on has only a small stack.
        serde_json::to_string(&found.components.schemas).unwrap();
    }
}

#[test]
fn values_that_grow_without_an_end() {
    let found = beside(
        r#"
let text = 'tide';
let list = [1, 2];
let all = [1, 2];
let inner = null;
let chain = lib;
let either = 1;
for (let i = 0; i < 200; i++) {
  text = text + text;
  text = `${text}${text}`;
  text = text.replaceAll('t', text);
  text = [text, text].join(text);
  list = [...list, ...list];
  list = list.concat(list);
  all.push(...all);
  either = x ? either : either || [either];
}
for (let i = 0; i < 300000; i++) { inner = { inner }; chain = chain.next(i); }
exports.value = { text, list, all, inner, chain, either };
"#,
    );
    assert!(found.ops[0].replies.len() < 5);
}

/// Two routes on one line: the one that was read does not answer for the other.
#[test]
fn an_unknown_path_beside_a_known_one() {
    let found = read(&[
        ("package.json", &package("express", "^4.18.0")),
        (
            "app.js",
            r#"
const app = require('express')();
app.get(process.env.P, (req, res) => res.json({})); app.get('/ok', (req, res) => res.json({}));
app.listen(3000);
"#,
        ),
    ]);
    assert_eq!(routes(&found), ["GET /ok"]);
    let reasons: Vec<&str> = found.needs_look.iter().map(|n| n.reason.as_str()).collect();
    assert_eq!(reasons, ["The path is only known at run time."]);
}

#[test]
fn koa_values_put_there_by_a_parameter() {
    let found = read(&[
        (
            "package.json",
            &json!({"name": "greenhouse", "dependencies": {
                "koa": "^3.0.0", "@koa/router": "^15.0.0", "@koa/multer": "^4.0.0"
            }})
            .to_string(),
        ),
        (
            "app.js",
            r#"
import Koa from 'koa';
import multer from '@koa/multer';
import Router from '@koa/router';
const upload = multer();
const plant = { id: 1, kind: 'fern', tall: 2.5 };
const plants = new Router();
plants.param('plantId', (id, ctx, next) => {
  if (id === '0') return ctx.throw(404, 'no such plant');
  ctx.state.plant = { ...plant, id: Number(id) };
  return next();
});
plants
  .get('/:plantId', (ctx) => {
    ctx.body = ctx.state.plant;
  })
  .put('/:plantId/photo', upload.single('photo'), (ctx) => {
    ctx.body = { file: ctx.file.originalname };
  });
plants.get(/^\/beds\/(\d+)$/, (ctx) => {
  ctx.body = { bed: ctx.params[0] };
});
const api = new Router({ prefix: '/api' });
api.use('/plants', plants.routes(), plants.allowedMethods());
const app = new Koa();
app.use(api.routes());
app.listen(3000);
"#,
        ),
    ]);
    let good = |method: &str, path: &str| {
        let reply = op(&found, method, path)
            .replies
            .iter()
            .find(|r| r.status == Some(200))
            .and_then(|r| r.schema.clone())
            .unwrap_or_default();
        reply
    };
    let plant = good("GET", "/api/plants/{plantId}");
    assert_eq!(
        plant["properties"]["kind"],
        json!({"type": "string"}),
        "{plant}"
    );
    assert_eq!(plant["properties"]["id"]["type"], "number", "{plant}");
    let photo = good("PUT", "/api/plants/{plantId}/photo");
    assert_eq!(
        photo["properties"]["file"],
        json!({"type": "string"}),
        "{photo}"
    );
}

fn sends(op: &Op, status: i64) -> serde_json::Value {
    op.replies
        .iter()
        .find(|r| r.status == Some(status))
        .and_then(|r| r.schema.clone())
        .unwrap_or_default()
}

#[test]
fn fastify_five_options_of_the_router() {
    let found = read(&[
        ("package.json", &package("fastify", "^5.0.0")),
        (
            "app.js",
            r#"
const app = require('fastify')({
  routerOptions: {
    constraints: {
      soil: {
        name: 'soil',
        storage: () => { const m = {}; return { get: (k) => m[k], set: (k, v) => { m[k] = v; } }; },
        deriveConstraint: (req) => req.headers['x-soil'],
      },
    },
  },
});
app.register(require('@fastify/formbody'));
app.get('/mix', { constraints: { soil: 'clay' } }, async () => ({ ok: true }));
app.post('/mix', { schema: { body: { type: 'object', properties: { sand: { type: 'number' } } } } }, async (req) => ({ ok: true }));
app.post('/note', async (req) => ({ text: req.body.text }));
app.listen({ port: 3000 });
"#,
        ),
    ]);
    assert_eq!(names(op(&found, "GET", "/mix"), Place::Header), ["x-soil"]);
    let mimes = |path: &str| match &op(&found, "POST", path).request {
        Request::Bodies { bodies, .. } => bodies.iter().map(|b| b.mime.clone()).collect(),
        other => panic!("{other:?}"),
    };
    let stated: Vec<String> = mimes("/mix");
    assert_eq!(stated, ["application/json"]);
    let open: Vec<String> = mimes("/note");
    assert_eq!(open.len(), 2, "{open:?}");
}

#[test]
fn hapi_rules_of_a_plugin() {
    let found = read(&[
        ("package.json", &package("@hapi/hapi", "^21.0.0")),
        (
            "server.js",
            r#"
const Hapi = require('@hapi/hapi');
const Joi = require('joi');
const kites = {
  name: 'kites',
  register(server) {
    server.rules((rules) => ({
      auth: rules.staff ? 'key' : false,
      validate: rules.body ? { payload: Joi.object(rules.body) } : {},
    }));
    server.route({
      method: 'POST',
      path: '/kites',
      rules: { staff: true, body: { span: Joi.number().required() } },
      handler: (request) => ({ span: request.payload.span }),
    });
    server.route({ method: 'GET', path: '/kites', rules: {}, handler: () => [] });
  },
};
const start = async () => {
  const server = Hapi.server({ port: 3000 });
  server.auth.scheme('header-key', () => ({
    authenticate: (request, h) => {
      if (!request.headers['x-kite-key']) throw new Error('no');
      return h.authenticated({ credentials: {} });
    },
  }));
  server.auth.strategy('key', 'header-key');
  await server.register(kites);
  await server.start();
};
start();
"#,
        ),
    ]);
    let post = op(&found, "POST", "/kites");
    assert!(!matches!(post.auth, Auth::None), "{:?}", post.auth);
    match &post.request {
        Request::Bodies { bodies, .. } => {
            assert_eq!(bodies[0].schema["properties"]["span"]["type"], "number");
        }
        other => panic!("{other:?}"),
    }
    assert!(matches!(op(&found, "GET", "/kites").auth, Auth::None));
}

#[test]
fn hapi_optional_parts_that_are_left_out() {
    let found = read(&[
        ("package.json", &package("@hapi/hapi", "^21.0.0")),
        (
            "server.js",
            r#"
const Hapi = require('@hapi/hapi');
const server = Hapi.server({ port: 3000 });
server.route({ method: 'GET', path: '/tree/{leaf?}', handler: (request) => request.params });
server.route({ method: 'GET', path: '/bush{size?}/leaves', handler: (request) => request.params });
server.start();
"#,
        ),
    ]);
    let none = sends(op(&found, "GET", "/tree"), 200);
    assert!(none["properties"].get("leaf").is_none(), "{none}");
    let empty = sends(op(&found, "GET", "/bush/leaves"), 200);
    assert_eq!(
        empty["properties"]["size"],
        json!({"type": "string"}),
        "{empty}"
    );
}

#[test]
fn adonis_default_for_a_part_that_is_left_out() {
    let found = read(&[
        ("package.json", &package("@adonisjs/core", "6.0.0")),
        (
            "start/routes.ts",
            r#"
import router from '@adonisjs/core/services/router'
router.where('id', router.matchers.number())
router.get('/letters/:id?', async ({ params }) => ({ id: params.id ?? 'all' }))
router.get('/garden', async ({ subdomains }) => ({ kind: typeof subdomains.plot }))
"#,
        ),
    ]);
    let all = sends(op(&found, "GET", "/letters"), 200);
    assert_eq!(all["properties"]["id"]["type"], "string", "{all}");
    let kind = sends(op(&found, "GET", "/garden"), 200);
    assert_eq!(
        kind["properties"]["kind"],
        json!({"type": "string"}),
        "{kind}"
    );
}

#[test]
fn nuxt_modules_metadata_and_hooks() {
    let found = read(&[
        ("package.json", &package("nuxt", "^4.0.0")),
        (
            "nuxt.config.ts",
            "export default defineNuxtConfig({ modules: ['./extras/radio'] });\n",
        ),
        (
            "extras/radio/index.ts",
            r#"
import { addServerHandler, createResolver, defineNuxtModule } from 'nuxt/kit';
export default defineNuxtModule({
  setup() {
    const { resolve } = createResolver(import.meta.url);
    addServerHandler({ route: '/radio/:wave', method: 'get', handler: resolve('./wave.get') });
  },
});
"#,
        ),
        (
            "extras/radio/wave.get.ts",
            "import { defineEventHandler, getRouterParam } from 'h3';\nexport default defineEventHandler((event) => ({ wave: getRouterParam(event, 'wave') }));\n",
        ),
        (
            "server/utils/staff.ts",
            r#"
export const onlyStaff = (event) => {
  if (getHeader(event, 'x-staff-key') !== 'k') throw createError({ statusCode: 401 });
};
"#,
        ),
        (
            "server/api/songs/[id].delete.ts",
            r#"
export default defineEventHandler({
  onRequest: [onlyStaff],
  handler: (event) => sendNoContent(event),
});
"#,
        ),
        (
            "server/api/wishes.post.ts",
            r#"
defineRouteMeta({ openAPI: { requestBody: { content: { 'application/json': { schema: { type: 'object', properties: { song: { type: 'string' } } } } } } } });
export default defineEventHandler(async (event) => {
  const body = await readBody(event);
  return { song: body.song };
});
"#,
        ),
    ]);
    op(&found, "GET", "/radio/{wave}");
    let gone = op(&found, "DELETE", "/api/songs/{id}");
    assert_eq!(schemes(gone), [[Scheme::Header("x-staff-key".to_owned())]]);
    match &op(&found, "POST", "/api/wishes").request {
        Request::Bodies { bodies, .. } => assert_eq!(bodies.len(), 1, "{bodies:?}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn nest_answers_that_are_only_described() {
    let found = read(&[
        (
            "package.json",
            r#"{"dependencies": {"@nestjs/common": "11.0.0", "@nestjs/core": "11.0.0", "@nestjs/platform-express": "11.0.0", "@nestjs/swagger": "11.0.0"}}"#,
        ),
        (
            "src/main.ts",
            r#"
import { Controller, Get, Module, NotFoundException, Param, Post, UploadedFile, UseInterceptors } from '@nestjs/common';
import { NestFactory } from '@nestjs/core';
import { FileInterceptor } from '@nestjs/platform-express';
import { ApiBody, ApiConsumes, ApiNotFoundResponse } from '@nestjs/swagger';
@Controller('nests')
class NestsController {
  @Get(':id')
  @ApiNotFoundResponse({ description: 'No such nest' })
  one(@Param('id') id: string) {
    if (id === '0') throw new NotFoundException();
    return { id };
  }
  @Post('map')
  @UseInterceptors(FileInterceptor('map'))
  @ApiConsumes('multipart/form-data')
  @ApiBody({ schema: { type: 'object', properties: { map: { type: 'string', format: 'binary' } } } })
  draw(@UploadedFile() file: Express.Multer.File) {
    return { name: file?.originalname };
  }
  @Post('photo')
  @UseInterceptors(FileInterceptor('photo'))
  photo(@UploadedFile() file: Express.Multer.File) {
    return { bytes: file.size };
  }
}
@Module({ controllers: [NestsController] })
class AppModule {}
async function boot() {
  const app = await NestFactory.create(AppModule);
  await app.listen(3000);
}
boot();
"#,
        ),
    ]);
    let missing = sends(op(&found, "GET", "/nests/{id}"), 404);
    assert!(missing.get("properties").is_some(), "{missing}");
    let map = op(&found, "POST", "/nests/map");
    let name = sends(map, 201);
    assert_eq!(
        name["properties"]["name"],
        json!({"type": "string"}),
        "{name}"
    );
    let needed = |path: &str| match &op(&found, "POST", path).request {
        Request::Bodies { bodies, .. } => bodies[0].schema.get("required").cloned(),
        other => panic!("{other:?}"),
    };
    assert!(needed("/nests/map").is_none_or(|r| r == json!([])));
    assert_eq!(needed("/nests/photo"), Some(json!(["photo"])));
}

#[test]
fn groups_of_a_text_that_is_not_known() {
    let found = read(&[
        ("package.json", &package("express", "^5.0.0")),
        (
            "app.js",
            r#"
const app = require('express')();
app.get('/look', (req, res) => {
  const text = req.headers.cookie ?? '';
  const colour = /colour=(\w+)/.exec(text)?.[1] ?? 'plain';
  const named = /size=(?<size>\d+)/.exec(text);
  if (!named) return res.status(404).json({ why: 'no size' });
  res.json({ colour, size: named.groups.size });
});
app.listen(3000);
"#,
        ),
    ]);
    let look = op(&found, "GET", "/look");
    let good = sends(look, 200);
    assert_eq!(
        good["properties"]["colour"],
        json!({"type": "string"}),
        "{good}"
    );
    assert_eq!(
        good["properties"]["size"],
        json!({"type": "string"}),
        "{good}"
    );
    assert!(statuses(look).contains(&Some(404)));
}
