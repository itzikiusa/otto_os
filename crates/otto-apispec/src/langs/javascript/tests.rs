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
app.get(/^\/bed-(\d+)$/, (req, res) => res.sendStatus(204));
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
    let version = get.params.iter().find(|p| p.place == Place::Header).unwrap();
    assert!(!version.required);
    assert_eq!(
        version.description.as_deref(),
        Some("The version asked for: 1.0.0, 2.0.0, 2.1.0.")
    );
    assert!(get.notes.contains(&"Handler second: version 2.0.0, 2.1.0.".to_owned()));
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
    assert!(get.params.iter().any(|p| p.name == "accept-version" && p.required));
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
    assert_eq!(get.replies.iter().filter(|r| r.status == Some(200)).count(), 2);
}
