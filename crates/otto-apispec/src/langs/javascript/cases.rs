//! Shapes of registering routes that real programs use, each as a small invented
//! program with all the routes it has.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use super::read_sources;
use crate::langs::script::{on_large_stack, Sources};

/// The program has exactly these routes. As in the finished collection, a route
/// for every method stands for the five usual ones, and one that is there twice
/// counts once.
fn check(files: &[(&str, &str)], expected: &[&str]) {
    let texts: BTreeMap<String, String> = files
        .iter()
        .map(|(rel, text)| ((*rel).to_owned(), (*text).to_owned()))
        .collect();
    let paths: BTreeSet<String> = texts.keys().cloned().collect();
    let found =
        on_large_stack(|| read_sources(Sources { texts, paths }, Arc::new(AtomicBool::new(false))));
    let mut routes: BTreeSet<String> = BTreeSet::new();
    for op in &found.ops {
        let methods = match op.method.as_str() {
            "ANY" => vec!["GET", "POST", "PUT", "PATCH", "DELETE"],
            one => vec![one],
        };
        routes.extend(methods.iter().map(|m| format!("{m} {}", op.path)));
    }
    let routes: Vec<String> = routes.into_iter().collect();
    assert_eq!(routes, expected, "{:?}", found.needs_look);
}

#[test]
fn express_lists_of_paths_and_tables_of_definitions() {
    check(
        &[
            (
                "package.json",
                r#"{"name":"x","dependencies":{"express":"^4"}}"#,
            ),
            (
                "index.js",
                r#"const express=require('express'); const path=require('path'); const fs=require('fs'); const glob=require('glob');
const app=express();
require('./routes/index')(app);
app.use(['/p','/q'], require('./multi'));
const defs=[{method:'get',path:'/t1',handler:h},{method:'post',path:'/t2',handler:h}];
defs.forEach(({method,path,handler})=>app[method](path,handler));
for (const d of defs) { app[d.method]('/again'+d.path, d.handler); }
const map={ '/m1': require('./multi'), '/m2': require('./multi') };
Object.entries(map).forEach(([p,r])=>app.use(p,r));
Object.keys(map).forEach(k=>app.use('/keys'+k,map[k]));
for (const k in map) app.use('/in'+k, map[k]);
const add=(m,p,...hs)=>app[m]('/w'+p,...hs);
add('get','/one',h); add('delete','/two',h,h);
const get=app.get.bind(app); get('/bound',h);
app['put']('/idx',h);
app.get(['/arr1','/arr2'],h);
app.route('/r').get(h).post(h).all(h);
glob.sync('./modules/**/*.route.js',{cwd:__dirname}).forEach(f=>app.use('/g',require(path.resolve(f))));
fs.readdirSync(path.join(__dirname,'auto')).filter(f=>f.endsWith('.js')).forEach(file=>{ const r=require(path.join(__dirname,'auto',file)); app.use('/auto/'+file.replace('.js',''),r); });
fs.readdirSync('./auto').map(f=>{ const n=path.basename(f,path.extname(f)); app.use(`/auto2/${n}`, require('./auto/'+f)); });
function h(req,res){ res.json({ok:true}); }
app.listen(3000);"#,
            ),
            (
                "routes/index.js",
                r#"module.exports=function(app){ app.get('/viafn',(q,s)=>s.send('x')); app.use('/sub', require('./sub')()); };"#,
            ),
            (
                "routes/sub.js",
                r#"const {Router}=require('express'); module.exports=(deps={})=>{ const router=Router(); router.get('/',(q,s)=>s.send('x')); router.route('/:id').get((q,s)=>s.send('')).patch((q,s)=>s.send('')); return router; };"#,
            ),
            (
                "multi.js",
                r#"const r=require('express').Router(); r.get('/x',(q,s)=>s.send('')); module.exports=r;"#,
            ),
            (
                "modules/a/a.route.js",
                r#"const r=require('express').Router(); r.get('/ga',(q,s)=>s.send('')); module.exports=r;"#,
            ),
            (
                "auto/users.js",
                r#"const r=require('express').Router(); r.get('/u',(q,s)=>s.send('')); module.exports=r;"#,
            ),
        ],
        &[
            "DELETE /r",
            "DELETE /w/two",
            "GET /again/t1",
            "GET /arr1",
            "GET /arr2",
            "GET /auto/users/u",
            "GET /auto2/users/u",
            "GET /bound",
            "GET /g/ga",
            "GET /in/m1/x",
            "GET /in/m2/x",
            "GET /keys/m1/x",
            "GET /keys/m2/x",
            "GET /m1/x",
            "GET /m2/x",
            "GET /p/x",
            "GET /q/x",
            "GET /r",
            "GET /sub",
            "GET /sub/{id}",
            "GET /t1",
            "GET /viafn",
            "GET /w/one",
            "PATCH /r",
            "PATCH /sub/{id}",
            "POST /again/t2",
            "POST /r",
            "POST /t2",
            "PUT /idx",
            "PUT /r",
        ],
    );
}

#[test]
fn express_class_with_aliases_of_the_tsconfig() {
    check(
        &[
            (
                "package.json",
                r#"{"name":"x","dependencies":{"express":"^4","express-promise-router":"^4","express-ws":"5","swagger-ui-express":"1"}}"#,
            ),
            (
                "tsconfig.json",
                r#"{"compilerOptions":{"baseUrl":"src","paths":{"@/*":["*"]}}}"#,
            ),
            (
                "src/server.ts",
                r#"import App from '@/app'; import { UserRoute } from '@/routes/user.route'; import { ItemRoute } from '@/routes/item.route';
const app = new App([new UserRoute(), new ItemRoute()]); app.listen();"#,
            ),
            (
                "src/app.ts",
                r#"import express from 'express'; import { Routes } from '@/interfaces/routes'; import { API_PREFIX } from '@/config';
export default class App { public app: express.Application; constructor(routes: Routes[]) { this.app = express(); this.initializeRoutes(routes); this.initExtra(); }
 public listen(){ this.app.listen(3000); }
 private initializeRoutes(routes: Routes[]) { routes.forEach(route => { this.app.use(API_PREFIX, route.router); }); }
 private initExtra(){ const ctrls=[HealthController]; ctrls.forEach(C=>{ const c=new C(); this.app.use(c.path, c.router); }); this.app.use('/v:version', express.Router().get('/ping',(q,s)=>s.send('p'))); } }
class HealthController { public path='/health'; public router=express.Router(); constructor(){ this.router.get(`${this.path}/live`, this.live); this.router.get('/', this.live.bind(this)); } live = (req, res) => { res.json({a:1}); } }"#,
            ),
            (
                "src/config.ts",
                r#"export const API_PREFIX = process.env.API_PREFIX || '/api/v1';"#,
            ),
            (
                "src/interfaces/routes.ts",
                r#"import { Router } from 'express'; export interface Routes { path?: string; router: Router; }"#,
            ),
            (
                "src/routes/base.ts",
                r#"import { Router } from 'express'; export abstract class BaseRoute { public router = Router(); abstract path: string; protected crud(ctrl: any){ this.router.get(this.path, ctrl.list); this.router.get(this.path + '/:id(\\d+)', ctrl.one); this.router.post(this.path, ctrl.create); } }"#,
            ),
            (
                "src/routes/user.route.ts",
                r#"import { Router } from 'express'; import { Routes } from '@/interfaces/routes'; export class UserRoute implements Routes { public path = '/users'; public router = Router(); constructor(){ this.init(); } private init(){ this.router.get(`${this.path}`, (req,res)=>{res.json([])}); this.router.put(`${this.path}/:id`, (req,res)=>{res.json([])}); } }"#,
            ),
            (
                "src/routes/item.route.ts",
                r#"import { BaseRoute } from './base'; export class ItemRoute extends BaseRoute { path = '/items'; constructor(){ super(); this.crud({list:(q,s)=>s.json([]), one:(q,s)=>s.json({}), create:(q,s)=>s.status(201).json({})}); } }"#,
            ),
        ],
        &[
            "GET /api/v1/items",
            "GET /api/v1/items/{id}",
            "GET /api/v1/users",
            "GET /health",
            "GET /health/health/live",
            "GET /v{version}/ping",
            "POST /api/v1/items",
            "PUT /api/v1/users/{id}",
        ],
    );
}

#[test]
fn express_handlers_in_a_wrapper() {
    check(
        &[
            (
                "package.json",
                r#"{"name":"x","dependencies":{"express":"^4","http-proxy-middleware":"2","tsyringe":"4"}}"#,
            ),
            (
                "src/index.js",
                r#"import express from 'express';
import { bind, Controller } from './deco.js';
import routes from './routes/index.js';
import { setupV } from './v.js';
const app = express();
const router = express.Router();
const wrap = (fn) => (req, res, next) => Promise.resolve(fn(req, res, next)).catch(next);
const { API_BASE = '/base' } = process.env;
app.use(API_BASE, router);
router.use('/r', ...routes);
class Api { constructor(r){ this.r = r; } register(method, path, ...h){ this.r[method.toLowerCase()](path, ...h.map(wrap)); return this; } get(p, h){ return this.register('GET', p, h); } post(p, h){ return this.register('POST', p, h); } }
const api = new Api(router); api.get('/c1', h).post('/c2', h);
function resource(name, ctl){ const r = express.Router(); if (ctl.list) r.get('/', ctl.list); if (ctl.create) r.post('/', ctl.create); if (ctl.remove) r.delete('/:id', ctl.remove); router.use('/' + name, r); }
resource('dogs', { list: h, create: h }); resource('cats', { list: h, remove: h });
setupV(app);
app.use('/obj', { '/x': h });
[1, 2].map((v) => app.get(`/v${v}/num`, h));
app.get(['/m1', /^\/rx/], h);
app.get('/cond', h); if (process.env.NODE_ENV !== 'production') { app.get('/dev', h); }
switch (process.env.MODE) { case 'a': app.get('/sw-a', h); break; default: app.get('/sw-d', h); }
try { app.get('/try', h); } catch (e) {}
new Map([['/map1', h], ['/map2', h]]).forEach((fn, p) => app.get(p, fn));
app.route('/multi').all(mw).get(h).put(h);
export function h(req, res) { res.json({}); } function mw(req, res, next) { next(); }
app.listen(1);"#,
            ),
            (
                "src/routes/index.js",
                r#"import a from './a.js'; import b from './b.js'; export default [a, b];"#,
            ),
            (
                "src/routes/a.js",
                r#"import { Router } from 'express'; const r = Router(); r.get('/a', (q, s) => s.json({})); export default r;"#,
            ),
            (
                "src/routes/b.js",
                r#"import { Router } from 'express'; const r = Router(); r.get('/b', (q, s) => s.json({})); export { r as default };"#,
            ),
            ("src/deco.js", r#""#),
            (
                "src/v.js",
                r#"import express from 'express'; export const setupV = (app) => { ['v1','v2'].forEach((v) => { const r = express.Router(); r.get('/ping', (q, s) => s.json({})); app.use(['/api', v].join('/'), r); }); };"#,
            ),
        ],
        &[
            "DELETE /base/cats/{id}",
            "GET /api/v1/ping",
            "GET /api/v2/ping",
            "GET /base/c1",
            "GET /base/cats",
            "GET /base/dogs",
            "GET /base/r/a",
            "GET /base/r/b",
            "GET /cond",
            "GET /dev",
            "GET /m1",
            "GET /map1",
            "GET /map2",
            "GET /multi",
            "GET /sw-a",
            "GET /sw-d",
            "GET /try",
            "GET /v1/num",
            "GET /v2/num",
            "POST /base/c2",
            "POST /base/dogs",
            "PUT /multi",
        ],
    );
}

#[test]
fn express_app_exported_before_its_routes() {
    check(
        &[
            (
                "package.json",
                r#"{"name":"x","dependencies":{"express":"^4","awilix-express":"9","express-openapi":"1"}}"#,
            ),
            (
                "app.js",
                r#"const express = require('express');
var app = module.exports = express();
var routes = require('./r');
app.get('/a', routes.index);
app.use(require('./r/user'));
app.use('/x', require('./r/fn')(app));
const { users, posts: p } = require('./r/many');
app.use('/u', users); app.use('/p', p);
app.use('/spread', ...[users]);
const server = require('http').createServer(app); server.listen(1);
exports = module.exports = app;"#,
            ),
            (
                "r/index.js",
                r#"exports.index = function (req, res) { res.send(''); }"#,
            ),
            (
                "r/user.js",
                r#"const express = require('express'); const app = express(); app.get('/sub', (q, s) => s.send('')); module.exports = app;"#,
            ),
            (
                "r/fn.js",
                r#"module.exports = (app) => { const r = require('express').Router(); r.get('/fn', (q, s) => s.send('')); app.get('/direct', (q, s) => s.send('')); return r; };"#,
            ),
            (
                "r/many.js",
                r#"const { Router } = require('express'); const users = Router(), posts = Router(); users.get('/', (q, s) => s.send('')); posts.route('/:id').get((q, s) => s.send('')).delete((q, s) => s.send('')); module.exports = { users, posts };"#,
            ),
        ],
        &[
            "DELETE /p/{id}",
            "GET /a",
            "GET /direct",
            "GET /p/{id}",
            "GET /spread",
            "GET /sub",
            "GET /u",
            "GET /x/fn",
        ],
    );
}

#[test]
fn express_folder_of_route_files() {
    check(
        &[
            ("package.json", r#"{"dependencies":{"express":"4"}}"#),
            (
                "app.js",
                r#"const express=require('express'); const fs=require('fs'); const path=require('path'); const app=express(); fs.readdirSync(path.join(__dirname,'routes')).filter(f=>f.endsWith('.js')).forEach(f=>{ const r=require('./routes/'+f); app.use('/api/'+path.basename(f,'.js'), r); }); app.route('/z').get((q,s)=>s.json([])).post((q,s)=>s.json({})); app.listen(1);"#,
            ),
            (
                "routes/cats.js",
                r#"const r=require('express').Router(); r.get('/',(q,s)=>s.json([])); module.exports=r;"#,
            ),
        ],
        &["GET /api/cats", "GET /z", "POST /z"],
    );
}

#[test]
fn express_classes_with_a_router() {
    check(
        &[
            ("package.json", r#"{"dependencies":{"express":"4"}}"#),
            (
                "app.js",
                r#"const express=require('express'); const {Router}=express; class App { constructor(cs){ this.app=express(); this.mw(); cs.forEach(c=>this.app.use('/api', c.router)); } mw(){ this.app.use(express.json()); } listen(){ this.app.listen(1); } } class Cats { path='/cats'; router=Router(); constructor(){ this.init(); } init(){ this.router.get(this.path, this.all); this.router.all(this.path+'/*', this.mid).patch(this.path+'/:id', this.mid, this.mod); } all=async(q,s)=>{ s.json([]); }; mod=async(q,s)=>{ s.json({}); }; mid=(q,s,n)=>n(); } new App([new Cats()]).listen();"#,
            ),
        ],
        &["GET /api/cats", "PATCH /api/cats/{id}"],
    );
}

#[test]
fn express_methods_from_a_list() {
    check(
        &[
            ("package.json", r#"{"dependencies":{"express":"4"}}"#),
            (
                "app.js",
                r#"const express=require('express'); const app=express(); const v1=express.Router({mergeParams:true}); app.use('/orgs/:org', v1); v1.param('id',(q,s,n)=>n()); v1.get('/x/:id?', (q,s)=>s.send(q.params.org)); const methods=['get','post']; methods.forEach(m=>v1[m]('/m',(q,s)=>s.json({}))); app.use(function(q,s){ s.status(404).send('no'); }); module.exports=app;"#,
            ),
        ],
        &[
            "GET /orgs/{org}/m",
            "GET /orgs/{org}/x",
            "GET /orgs/{org}/x/{id}",
            "POST /orgs/{org}/m",
        ],
    );
}

#[test]
fn express_routes_from_a_json_file() {
    check(
        &[
            (
                "package.json",
                r#"{"name":"x","dependencies":{"express":"^4"}}"#,
            ),
            (
                "i.js",
                r#"const express=require('express'); const app=express();
const routes=require('./routes.json'); const ctl=require('./c');
routes.forEach((r)=>{ app[r.method](r.path, ctl[r.handler]); });
const fs=require('fs'); const more=JSON.parse(fs.readFileSync(require('path').join(__dirname,'more.json'),'utf8'));
for(const p of more.paths) app.get(p,ctl.a);
app.listen(1);"#,
            ),
            ("c.js", r#"exports.a=(q,s)=>s.json({});"#),
            (
                "routes.json",
                r#"[{"method":"post","path":"/j1","handler":"a"}]"#,
            ),
            ("more.json", r#"{"paths":["/j2"]}"#),
        ],
        &["GET /j2", "POST /j1"],
    );
}

#[test]
fn consign_loads_folders_into_the_app() {
    check(
        &[
            (
                "package.json",
                r#"{"name":"x","dependencies":{"express":"^4","consign":"0.1"}}"#,
            ),
            (
                "app.js",
                r#"const express=require('express'); const consign=require('consign'); const app=express();
consign({cwd:'app'}).include('models').into(app);
app.get('/own',(q,s)=>s.send('')); app.listen(1);"#,
            ),
            (
                "app/controllers/user.js",
                r#"module.exports=(app)=>{ const c={}; c.list=(q,s)=>s.json([]); return c; }"#,
            ),
            ("app/models/m.js", r#"module.exports=()=>({})"#),
            (
                "app/routes/user.js",
                r#"module.exports=(app)=>{ const ctl=app.controllers.user; app.get('/users', ctl.list); app.route('/users/:id').get(ctl.list); }"#,
            ),
        ],
        &["GET /own"],
    );
}

#[test]
fn decorators_of_the_project_keep_metadata() {
    check(
        &[
            (
                "package.json",
                r#"{"name":"x","dependencies":{"express":"^4","reflect-metadata":"0.1"}}"#,
            ),
            (
                "src/server.ts",
                r#"import express from 'express'; import 'reflect-metadata'; import { UserController } from './user'; const app = express();
[UserController].forEach((C) => { const inst: any = new C(); const prefix = Reflect.getMetadata('prefix', C); const routes = Reflect.getMetadata('routes', C); const r = express.Router(); routes.forEach((x) => { r[x.method](x.path, inst[x.name].bind(inst)); }); app.use(prefix, r); }); app.listen(1);"#,
            ),
            (
                "src/deco.ts",
                r#"export const Controller = (prefix = '') => (target) => { Reflect.defineMetadata('prefix', prefix, target); if (!Reflect.hasMetadata('routes', target)) Reflect.defineMetadata('routes', [], target); };
const make = (method) => (path) => (target, name) => { if (!Reflect.hasMetadata('routes', target.constructor)) Reflect.defineMetadata('routes', [], target.constructor); const routes = Reflect.getMetadata('routes', target.constructor); routes.push({ method, path, name }); Reflect.defineMetadata('routes', routes, target.constructor); }; export const Get = make('get'); export const Post = make('post');"#,
            ),
            (
                "src/user.ts",
                r#"import { Controller, Get, Post } from './deco'; @Controller('/users') export class UserController { @Get('/') list(req, res) { res.json([]); } @Post('/:id') add(req, res) { res.json({}); } }"#,
            ),
        ],
        &["GET /users", "POST /users/{id}"],
    );
}

#[test]
fn awilix_container_gives_the_router() {
    check(
        &[
            (
                "package.json",
                r#"{"name":"x","dependencies":{"express":"4","awilix":"8"}}"#,
            ),
            (
                "src/container.js",
                r#"const { createContainer, asClass, asFunction, asValue }=require('awilix'); const { scopePerRequest }=require('awilix-express'); const App=require('./app'); const Server=require('./server'); const router=require('./router'); const container=createContainer(); container.register({ app: asClass(App).singleton(), server: asClass(Server).singleton(), config: asValue({port:1}) }).register({ router: asFunction(router).singleton(), containerMiddleware: asValue(scopePerRequest(container)) }); module.exports=container;"#,
            ),
            (
                "src/index.js",
                r#"const container=require('./container'); const app=container.resolve('app'); app.start().catch(e=>process.exit());"#,
            ),
            (
                "src/app.js",
                r#"class A { constructor({ server }){ this.server=server; } async start(){ await this.server.start(); } } module.exports=A;"#,
            ),
            (
                "src/server.js",
                r#"const express=require('express'); class S { constructor(opts){ this.config=opts.config; this.express=express(); this.express.use(opts.router); } start(){ return this.express.listen(1); } } module.exports=S;"#,
            ),
            (
                "src/router.js",
                r#"const { Router }=require('express'); module.exports=({ config, containerMiddleware })=>{ const router=Router(); const api=Router(); api.use(containerMiddleware); api.use('/users', require('./users')); router.use('/api', api); return router; };"#,
            ),
            (
                "src/users.js",
                r#"const { Router }=require('express'); const r=Router(); r.get('/', (q,s)=>s.json([])); module.exports=r;"#,
            ),
        ],
        &["GET /api/users"],
    );
}

#[test]
fn fastify_app_built_by_a_function() {
    check(
        &[
            (
                "package.json",
                r#"{"name":"x","dependencies":{"fastify":"^5","fastify-plugin":"5","@fastify/autoload":"6","@fastify/cors":"1"}}"#,
            ),
            (
                "server.js",
                r#"const buildApp=require('./app'); const start=async()=>{ const app=await buildApp({logger:true}); await app.listen({port:1}); }; start();"#,
            ),
            (
                "app.js",
                r#"const fastify=require('fastify'); const fp=require('fastify-plugin'); const path=require('node:path');
module.exports = async function build(opts={}) { const app = fastify(opts);
 app.register(require('@fastify/cors')); app.register(fp(async (f)=>{ f.get('/fp', h); }), {prefix:'/ignored'});
 await app.register(async function pub(api){ api.addHook('onRequest', async()=>{}); api.register(require('./routes/users'), {prefix:'/users'}); api.register(import('./routes/esm.mjs'), {prefix:'/esm'}); }, {prefix:'/api/v1'});
 const routes=require('./routes/table'); routes.forEach((r)=>app.route(r)); for (const r of Object.values(require('./routes/objs'))) app.route({...r, url:'/o'+r.url});
 app.register(require('@fastify/autoload'), {dir: path.join(__dirname,'auto'), options:{prefix:'/au'}});
 app.route({method:['GET','PUT'],url:'/multi',handler:h}); app.all('/all',h); app.get('/opt/:id?',h); app.get('/file/:name(^\\w+).png',h); app.get('/wild/*',h);
 app.after(()=>{ app.get('/after',h); }); app.ready(()=>{}); app.register((f,o,done)=>{ f.withTypeProvider().get('/tp',{schema:{}},h); done(); });
 app.decorate('crud', function(name){ this.get('/'+name,h); this.post('/'+name,h); }); app.crud('pets');
 return app; }; async function h(){ return {a:1}; }"#,
            ),
            (
                "routes/users.js",
                r#"module.exports=function(f,opts,next){ f.get('/',async()=>[]); f.get('/:id',async()=>({})); f.register(sub,{prefix:'/:id/sub'}); next(); }; async function sub(f){ f.delete('/',async()=>({})); }"#,
            ),
            (
                "routes/esm.mjs",
                r#"export default async function(f){ f.get('/x',async()=>({})); } export const autoPrefix='/no';"#,
            ),
            (
                "routes/table.js",
                r#"const c=require('../ctl'); module.exports=[{method:'GET',url:'/tab',handler:c.list},{method:'POST',path:'/tab2',handler:c.list}];"#,
            ),
            (
                "routes/objs.js",
                r#"exports.a={method:'GET',url:'/a',handler:async()=>1}; exports.b={method:'GET',url:'/b',handler:async()=>1};"#,
            ),
            ("ctl.js", r#"exports.list=async()=>[];"#),
            (
                "auto/root.js",
                r#"module.exports=async(f)=>{ f.get('/',async()=>1); };"#,
            ),
            (
                "auto/cats/index.js",
                r#"module.exports=async(f)=>{ f.get('/',async()=>1); f.get('/:id',async()=>1); };"#,
            ),
        ],
        &[
            "DELETE /all",
            "DELETE /api/v1/users/{id}/sub",
            "GET /after",
            "GET /all",
            "GET /api/v1/esm/x",
            "GET /api/v1/users",
            "GET /api/v1/users/{id}",
            "GET /au",
            "GET /au/cats",
            "GET /au/cats/{id}",
            "GET /file/{name}.png",
            "GET /fp",
            "GET /multi",
            "GET /o/a",
            "GET /o/b",
            "GET /opt",
            "GET /opt/{id}",
            "GET /pets",
            "GET /tab",
            "GET /tp",
            "GET /wild/{wildcard}",
            "PATCH /all",
            "POST /all",
            "POST /pets",
            "POST /tab2",
            "PUT /all",
            "PUT /multi",
        ],
    );
}

#[test]
fn koa_prefix_set_twice_and_register() {
    check(
        &[
            (
                "package.json",
                r#"{"name":"x","dependencies":{"koa":"2","@koa/router":"12","koa-mount":"4","koa-combine-routers":"4","koa-route":"3","koa-body":"5"}}"#,
            ),
            (
                "index.js",
                r#"const Koa=require('koa'); const Router=require('@koa/router'); const mount=require('koa-mount'); const combine=require('koa-combine-routers'); const _=require('koa-route'); const fs=require('fs');
const app=new Koa(); const r=new Router({prefix:'/api'}); r.prefix('/v1'); r.get('/a',h).post('/a',h); r.all('/all',h); r.register('/reg',['get','post'],h); r.get('named','/n/:id',h); r.del('/d',h); r.get(['/x1','/x2'],h);
const nested=new Router(); nested.get('/in',h); r.use('/nest/:pid', nested.routes(), nested.allowedMethods());
app.use(r.routes()).use(r.allowedMethods()); const c1=new Router(); c1.get('/c1',h); const c2=new Router(); c2.get('/c2',h); app.use(combine(c1,c2)()); app.use(combine([c1])()) ;
const sub=new Koa(); const sr=new Router(); sr.get('/s',h); sub.use(sr.routes()); app.use(mount('/m',sub)); app.use(mount('/fnm', c2.routes())); app.use(_.get('/kr/:id',h));
fs.readdirSync(__dirname+'/routes').forEach(f=>{ const x=require('./routes/'+f); app.use(x.routes(), x.allowedMethods()); }); require('./more').default(app);
const compose=require('koa-compose'); app.use(compose([new Router().get('/cmp',h).routes()]));
async function h(ctx){ ctx.body={a:1}; } app.listen(1);"#,
            ),
            (
                "routes/z.js",
                r#"const R=require('@koa/router'); const r=R({prefix:'/z'}); r.get('/',async c=>{c.body='';}); module.exports=r;"#,
            ),
            (
                "more.js",
                r#"const Router=require('@koa/router'); exports.default=(app)=>{ const r=new Router(); [['get','/l1'],['put','/l2']].forEach(([m,p])=>r[m](p,async c=>{c.body='';})); app.use(r.middleware()); };"#,
            ),
        ],
        &[
            "DELETE /v1/all",
            "DELETE /v1/d",
            "GET /c1",
            "GET /c2",
            "GET /cmp",
            "GET /fnm/c2",
            "GET /kr/{id}",
            "GET /l1",
            "GET /m/s",
            "GET /v1/a",
            "GET /v1/all",
            "GET /v1/n/{id}",
            "GET /v1/nest/{pid}/in",
            "GET /v1/reg",
            "GET /v1/x1",
            "GET /v1/x2",
            "GET /z",
            "PATCH /v1/all",
            "POST /v1/a",
            "POST /v1/all",
            "POST /v1/reg",
            "PUT /l2",
            "PUT /v1/all",
        ],
    );
}

#[test]
fn hono_base_path_and_lists_of_methods() {
    check(
        &[
            (
                "package.json",
                r#"{"name":"x","dependencies":{"hono":"4","@hono/zod-openapi":"0.18","@hono/node-server":"1","zod":"3"}}"#,
            ),
            (
                "src/index.ts",
                r#"import { Hono } from 'hono'; import { serve } from '@hono/node-server'; import { OpenAPIHono, createRoute, z } from '@hono/zod-openapi'; import users from './users'; import { createApp } from './lib'; import * as mods from './mods';
const app = new Hono().basePath('/api'); app.route('/users', users); app.get('/a', c=>c.json({})).post('/a', c=>c.json({})); app.on(['PUT','DELETE'],['/on1','/on2'],c=>c.text('')); app.on('PURGE','/cache',c=>c.text('')); app.all('/all',c=>c.text(''));
app.get('/chain/:id{[0-9]+}', c=>c.text('')); app.get('/opt/:x?', c=>c.text('')); app.use('*', async(c,n)=>n());
const o = new OpenAPIHono(); const rt=createRoute({method:'get',path:'/oa/{id}',request:{params:z.object({id:z.string()})},responses:{200:{description:'x'}}}); o.openapi(rt,c=>c.json({})); app.route('/', o);
const defs=[mods.one, mods.two] as const; defs.forEach(m=>{ app.route('/mods', m); }); app.mount('/ext', ()=>new Response('')); const v2=app.basePath('/v2'); v2.get('/x',c=>c.text(''));
const factoryApp=createApp(); factoryApp.get('/fac', c=>c.text('')); app.route('/f', factoryApp); serve({fetch: app.fetch, port:3000});"#,
            ),
            (
                "src/lib.ts",
                r#"import { Hono } from 'hono'; import { createFactory } from 'hono/factory'; export function createRouter(){ return new Hono<{Variables:{a:string}}>({strict:false}); } export function createApp(){ const app=createRouter(); app.get('/health',c=>c.text('')); return app; }"#,
            ),
            (
                "src/users.ts",
                r#"import { createRouter } from './lib'; const r=createRouter().get('/',c=>c.json([])).get('/:id',c=>c.json({})); export default r;"#,
            ),
            (
                "src/mods.ts",
                r#"import { Hono } from 'hono'; export const one=new Hono().get('/one',c=>c.text('')); export const two=new Hono(); two.delete('/two',c=>c.text(''));"#,
            ),
        ],
        &[
            "DELETE /api/all",
            "DELETE /api/ext/{path}",
            "DELETE /api/mods/two",
            "DELETE /api/on1",
            "DELETE /api/on2",
            "GET /api/a",
            "GET /api/all",
            "GET /api/chain/{id}",
            "GET /api/ext/{path}",
            "GET /api/f/fac",
            "GET /api/f/health",
            "GET /api/mods/one",
            "GET /api/oa/{id}",
            "GET /api/opt",
            "GET /api/opt/{x}",
            "GET /api/users",
            "GET /api/users/{id}",
            "GET /api/v2/x",
            "PATCH /api/all",
            "PATCH /api/ext/{path}",
            "POST /api/a",
            "POST /api/all",
            "POST /api/ext/{path}",
            "PURGE /api/cache",
            "PUT /api/all",
            "PUT /api/ext/{path}",
            "PUT /api/on1",
            "PUT /api/on2",
        ],
    );
}

#[test]
fn hapi_lists_of_methods_and_optional_parts() {
    check(
        &[
            (
                "package.json",
                r#"{"name":"x","dependencies":{"@hapi/hapi":"21","@hapi/boom":"10"}}"#,
            ),
            (
                "index.js",
                r#"const Hapi=require('@hapi/hapi'); const Path=require('path'); const init=async()=>{ const server=Hapi.server({port:3,routes:{cors:true}}); server.realm.modifiers.route.prefix='/r';
 server.route({method:'GET',path:'/a',handler:h}); server.route([{method:['PUT','PATCH'],path:'/b/{id?}',handler:h},{method:'*',path:'/star',handler:h}]); server.route(require('./routes'));
 await server.register({plugin:require('./plug'),options:{x:1},routes:{prefix:'/pl'}}); await server.register([require('./plug2')],{routes:{prefix:'/p2'}}); await server.start(); }; const h=(r,t)=>'x'; init();"#,
            ),
            (
                "routes/index.js",
                r#"const a=require('./a'); module.exports=[].concat(a, require('./b'));"#,
            ),
            (
                "routes/a.js",
                r#"module.exports=[{method:'GET',path:'/ra',options:{handler:()=>1}}];"#,
            ),
            (
                "routes/b.js",
                r#"module.exports={method:'post',path:'/rb',config:{handler:()=>1}};"#,
            ),
            (
                "plug.js",
                r#"exports.plugin={name:'p',register:async(server,o)=>{ server.route({method:'GET',path:'/',handler:()=>1}); server.route(['x','y'].map(n=>({method:'GET',path:'/'+n,handler:()=>1}))); }};"#,
            ),
            (
                "plug2.js",
                r#"module.exports={name:'p2',version:'1',register(server){ server.route({method:'GET',path:'/z',handler:()=>1}); }};"#,
            ),
        ],
        &[
            "DELETE /star",
            "GET /a",
            "GET /p2/z",
            "GET /pl",
            "GET /pl/x",
            "GET /pl/y",
            "GET /ra",
            "GET /star",
            "PATCH /b",
            "PATCH /b/{id}",
            "PATCH /star",
            "POST /rb",
            "POST /star",
            "PUT /b",
            "PUT /b/{id}",
            "PUT /star",
        ],
    );
}

#[test]
fn restify_router_groups() {
    check(
        &[
            (
                "package.json",
                r#"{"name":"x","dependencies":{"restify":"11","restify-router":"0.6"}}"#,
            ),
            (
                "index.js",
                r#"const restify=require('restify'); const {Router}=require('restify-router'); const server=restify.createServer({name:'x'}); server.get('/a',h); server.get({path:'/b/:id',version:'1.0.0'},h); server.del('/c',h); server.opts('/o',h); server.head('/a',h); server.get({name:'n',path:'/n'},h); server.post('/p',[h,h]);
const r=new Router(); r.get('/r1',h); r.group('/g',(g)=>{ g.get('/r2',h); }); r.applyRoutes(server,'/rr'); server.get('/s/*',restify.plugins.serveStatic({directory:'./public'})); const routes={ '/t1':{get:h,post:h} }; Object.keys(routes).forEach(p=>Object.keys(routes[p]).forEach(m=>server[m](p,routes[p][m]))); require('./x')(server); function h(q,s,n){ s.send({}); n(); } server.listen(1);"#,
            ),
            (
                "x.js",
                r#"module.exports=function(server){ server.put('/x/:id',(q,s,n)=>{ s.json(1); }); };"#,
            ),
        ],
        &[
            "DELETE /c",
            "GET /a",
            "GET /b/{id}",
            "GET /n",
            "GET /rr/g/r2",
            "GET /rr/r1",
            "GET /s/{wildcard}",
            "GET /t1",
            "HEAD /a",
            "OPTIONS /o",
            "POST /p",
            "POST /t1",
            "PUT /x/{id}",
        ],
    );
}

#[test]
fn elysia_groups_guards_and_plugins() {
    check(
        &[
            (
                "package.json",
                r#"{"name":"x","dependencies":{"elysia":"1"}}"#,
            ),
            (
                "src/index.ts",
                r#"import { Elysia, t } from 'elysia'; import { users, plug } from './u'; import * as all from './all';
const app = new Elysia({ prefix: '/api' }).use(users).use(plug('/pp')).group('/g', (a) => a.get('/x', () => 1).guard({}, (b) => b.post('/y', () => 1))).group('/gg', {}, (a) => a.get('/x', () => 1)).route('GET', '/rt', () => 1).all('/all', () => 1).mount('/mnt', new Elysia().get('/q', () => 1).fetch).listen(1);
Object.values(all).forEach((p) => app.use(p)); app.guard({ body: t.Any() }).put('/late', () => 1); app.use(import('./lazy')); app.ws('/ws', {});"#,
            ),
            (
                "src/u.ts",
                r#"import { Elysia } from 'elysia'; const base = new Elysia({ name: 'b' }); export const users = new Elysia({ prefix: '/users' }).use(base).get('/', () => []).delete('/:id', () => 1); export const plug = (p: string) => (app: Elysia) => app.get(p, () => 1);"#,
            ),
            (
                "src/all.ts",
                r#"import { Elysia } from 'elysia'; export const one = new Elysia().get('/one', 'hi'); export const two = new Elysia().get('/two', () => 1);"#,
            ),
            (
                "src/lazy.ts",
                r#"import { Elysia } from 'elysia'; export default new Elysia().get('/lazy', () => 1);"#,
            ),
        ],
        &[
            "DELETE /api/all",
            "DELETE /api/users/{id}",
            "GET /api/all",
            "GET /api/g/x",
            "GET /api/gg/x",
            "GET /api/lazy",
            "GET /api/mnt/q",
            "GET /api/one",
            "GET /api/pp",
            "GET /api/rt",
            "GET /api/two",
            "GET /api/users/",
            "PATCH /api/all",
            "POST /api/all",
            "POST /api/g/y",
            "PUT /api/all",
            "PUT /api/late",
        ],
    );
}

#[test]
fn nest_dynamic_modules_and_a_table_of_paths() {
    check(
        &[
            (
                "package.json",
                r#"{"name":"x","dependencies":{"@nestjs/common":"10","@nestjs/core":"10","@nestjs/platform-express":"10"}}"#,
            ),
            (
                "src/main.ts",
                r#"import { NestFactory } from '@nestjs/core'; import { VersioningType, RequestMethod } from '@nestjs/common'; import { AppModule } from './app.module'; import { setup } from './setup'; async function bootstrap(){ const app=await NestFactory.create(AppModule); setup(app); app.setGlobalPrefix('api',{exclude:[{path:'health',method:RequestMethod.GET},'raw']}); await app.listen(3000);} bootstrap();"#,
            ),
            (
                "src/setup.ts",
                r#"import { VersioningType } from '@nestjs/common'; export function setup(app){ app.enableVersioning({type:VersioningType.URI, defaultVersion:'1', prefix:'v'}); }"#,
            ),
            (
                "src/app.module.ts",
                r#"import { Module } from '@nestjs/common'; import { RouterModule } from '@nestjs/core'; import { CatsController, HealthController, CatsCrud } from './c'; import { AdminModule } from './admin'; import { DynModule } from './dyn';
@Module({imports:[AdminModule, DynModule.forRoot('dyn'), RouterModule.register([{path:'admin',module:AdminModule,children:[{path:'deep',module:DynModule}]}])],controllers:[CatsController,HealthController,CatsCrud]}) export class AppModule{}"#,
            ),
            (
                "src/c.ts",
                r#"import { Controller, Get, Post, All, Version, VERSION_NEUTRAL, Delete, applyDecorators, UseGuards } from '@nestjs/common'; const P='cats'; enum R { list='list' }
export function ApiGet(path){ return applyDecorators(Get(path), UseGuards()); }
@Controller(P) export class CatsController { @Get() a(){return []} @Get(R.list) b(){return []} @Version('2') @Get(':id') c(){return {}} @Post(['m1','m2']) d(){return {}} @ApiGet('dec') e(){return 1} }
@Controller({path:['health'],version:VERSION_NEUTRAL}) export class HealthController { @Get() h(){return 'ok'} }
export abstract class Crud<T>{ @Get() list(){return []} @Get(':id') one(){return {}} @Delete(':id') rm(){} }
export function CrudFor(path:string){ @Controller() abstract class X { @Get('via') via(){return 1} } return X; }
@Controller({path:'crud',version:['1','2']}) export class CatsCrud extends Crud<any> {}"#,
            ),
            (
                "src/admin.ts",
                r#"import { Module, Controller, Get } from '@nestjs/common'; @Controller('u') export class U { @Get() g(){return 1} } @Module({controllers:[U]}) export class AdminModule {}"#,
            ),
            (
                "src/dyn.ts",
                r#"import { Module, Controller, Get } from '@nestjs/common'; import { CrudFor } from './c'; @Controller('d') export class D extends CrudFor('q') { @Get('own') g(){return 1} } @Module({}) export class DynModule { static forRoot(p){ return { module: DynModule, controllers:[D] }; } }"#,
            ),
        ],
        &[
            "DELETE /api/v1/crud/{id}",
            "DELETE /api/v2/crud/{id}",
            "GET /api/v1/admin/deep/d/own",
            "GET /api/v1/admin/deep/d/via",
            "GET /api/v1/admin/u",
            "GET /api/v1/cats",
            "GET /api/v1/cats/dec",
            "GET /api/v1/cats/list",
            "GET /api/v1/crud",
            "GET /api/v1/crud/{id}",
            "GET /api/v2/cats/{id}",
            "GET /api/v2/crud",
            "GET /api/v2/crud/{id}",
            "GET /health",
            "POST /api/v1/cats/m1",
            "POST /api/v1/cats/m2",
        ],
    );
}

#[test]
fn nest_modules_from_an_index_file_with_versions() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"@nestjs/common":"10","@nestjs/core":"10"}}"#,
            ),
            (
                "src/main.ts",
                r#"import {NestFactory} from '@nestjs/core'; import {AppModule} from './app.module'; import {ConfigService} from '@nestjs/config'; async function b(){ const app=await NestFactory.create(AppModule); const cfg=app.get(ConfigService); app.setGlobalPrefix(cfg.get('PREFIX','api')); app.enableVersioning(); await app.listen(cfg.getOrThrow('PORT')); } b();"#,
            ),
            (
                "src/app.module.ts",
                r#"import {Module} from '@nestjs/common'; import * as mods from './mods'; import {LazyModuleLoader} from '@nestjs/core'; @Module({imports:[...Object.values(mods)]}) export class AppModule {}"#,
            ),
            ("src/mods/index.ts", r#"export * from './cat.module';"#),
            (
                "src/mods/cat.module.ts",
                r#"import {Module,Controller,Get,Post,Version} from '@nestjs/common'; @Controller({path:'cats',version:'1'}) export class CatCtl { @Get() a(){return 1;} @Version('2') @Post('x') b(){return 1;} } @Module({controllers:[CatCtl]}) export class CatModule {}"#,
            ),
        ],
        &["GET /api/v1/cats", "POST /api/v2/cats/x"],
    );
}

#[test]
fn nest_routes_of_a_base_class_and_own_decorators() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"@nestjs/common":"10","@nestjs/core":"10"}}"#,
            ),
            (
                "src/main.ts",
                r#"import {NestFactory} from '@nestjs/core'; import {Module,Controller,Get,Post,Param,Body,Delete,applyDecorators,UseGuards,Type} from '@nestjs/common'; 
function Base<T>(name:string){ @Controller() abstract class C { @Get() list(){return [];} @Get(':id') one(@Param('id') id:string){return id;} @Delete(':id') del(){}} return C; }
const Auth=(p)=>applyDecorators(Post(p), UseGuards(G)); class G{ canActivate(){return true;} }
@Controller('dogs') class Dogs extends Base('dogs') { @Auth('bark') bark(){return 1;} } @Controller(['a','b']) class AB { @Get(['x','y']) z(){return 1;} }
@Module({controllers:[Dogs,AB]}) class M {} NestFactory.create(M).then(a=>a.listen(1));"#,
            ),
        ],
        &[
            "DELETE /dogs/{id}",
            "GET /a/x",
            "GET /a/y",
            "GET /b/x",
            "GET /b/y",
            "GET /dogs",
            "GET /dogs/{id}",
            "POST /dogs/bark",
        ],
    );
}

#[test]
fn nest_root_module_with_settings() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"@nestjs/common":"10","@nestjs/core":"10"}}"#,
            ),
            (
                "src/main.ts",
                r#"import {NestFactory} from '@nestjs/core'; import {FastifyAdapter} from '@nestjs/platform-fastify'; import {setup} from './setup'; import {M} from './m'; const bootstrap = async () => { const app = await NestFactory.create<NestFastifyApplication>(M.forRoot(), new FastifyAdapter()); setup(app); await app.listen(1); }; void bootstrap();"#,
            ),
            (
                "src/setup.ts",
                r#"import {RequestMethod} from '@nestjs/common'; export function setup(app){ app.setGlobalPrefix('v1', {exclude:[{path:'health',method:RequestMethod.GET},'ping']}); return app; }"#,
            ),
            (
                "src/m.ts",
                r#"import {Module,Controller,Get} from '@nestjs/common'; @Controller() class H { @Get('health') h(){return 1;} @Get('ping') p(){return 1;} @Get('data') d(){return 1;} } @Module({}) export class M { static forRoot(){ return {module:M, controllers:[H]}; } } "#,
            ),
        ],
        &["GET /health", "GET /ping", "GET /v1/data"],
    );
}

#[test]
fn nest_two_applications_in_one_repository() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"@nestjs/common":"10","@nestjs/core":"10"}}"#,
            ),
            ("nest-cli.json", r#"{}"#),
            (
                "apps/api/src/main.ts",
                r#"import {NestFactory} from '@nestjs/core'; import {M} from './m'; (async()=>{ const app=await NestFactory.create(M); app.setGlobalPrefix('api'); await app.listen(1);})();"#,
            ),
            (
                "apps/api/src/m.ts",
                r#"import {Module,Controller,Get} from '@nestjs/common'; @Controller('one') class A{ @Get() g(){return 1;} } @Module({controllers:[A]}) export class M{}"#,
            ),
            (
                "apps/admin/src/main.ts",
                r#"import {NestFactory} from '@nestjs/core'; import {M} from './m'; (async()=>{ const app=await NestFactory.create(M); await app.listen(2);})();"#,
            ),
            (
                "apps/admin/src/m.ts",
                r#"import {Module,Controller,Get} from '@nestjs/common'; @Controller('two') class A{ @Get() g(){return 1;} } @Module({controllers:[A]}) export class M{}"#,
            ),
        ],
        &["GET /api/one", "GET /two"],
    );
}

#[test]
fn nest_module_list_from_a_switch() {
    check(
        &[
            (
                "package.json",
                r#"{"name":"x","dependencies":{"@nestjs/common":"10","@nestjs/core":"10"}}"#,
            ),
            (
                "src/main.ts",
                r#"import { NestFactory } from '@nestjs/core';
import { AppModule } from './app.module';
async function boot(){ const app = await NestFactory.create(AppModule); await app.listen(1); }
boot();"#,
            ),
            (
                "src/env.ts",
                r#"export function readFlag(env, name, fallback, warn){ const raw = env[name]; if (raw === undefined || raw === '') return fallback; if (raw === 'true') return true; if (raw === 'false') return false; warn(name); return fallback; }
export function readAll(env){ return { a: env.A_ON !== 'false', b: env.B_ON === 'true', c: readFlag(env,'C_ON', false, console.warn) }; }"#,
            ),
            (
                "src/config.ts",
                r#"import { readAll } from './env';
const env = process.env;
export const config = { more: readAll(env) };"#,
            ),
            (
                "src/mods.ts",
                r#"import { AModule, BModule, CModule } from './m';
export function mods(s){ return [ ...(s.a ? [AModule] : []), ...(s.b ? [BModule] : []), ...(s.c ? [CModule] : []) ]; }"#,
            ),
            (
                "src/m.ts",
                r#"import { Controller, Get, Module } from '@nestjs/common';
@Controller('a') class A { @Get() x(){ return 1; } }
@Module({ controllers: [A] }) export class AModule {}
@Controller('b') class B { @Get() x(){ return 1; } }
@Module({ controllers: [B] }) export class BModule {}
@Controller('c') class C { @Get() x(){ return 1; } }
@Module({ controllers: [C] }) export class CModule {}"#,
            ),
            (
                "src/app.module.ts",
                r#"import { Module } from '@nestjs/common';
import { mods } from './mods';
import { config } from './config';
@Module({ imports: [...mods(config.more)] }) export class AppModule {}"#,
            ),
        ],
        &["GET /a", "GET /b", "GET /c"],
    );
}

#[test]
fn next_base_path_and_rewrites() {
    check(
        &[
            (
                "package.json",
                r#"{"name":"x","dependencies":{"next":"15"}}"#,
            ),
            (
                "next.config.mjs",
                r#"const nextConfig = { basePath: '/base', async rewrites() { return { beforeFiles: [{source:'/old/:id', destination:'/api/a/:id'}], fallback: [{source:'/:p*', destination:'https://x.com/:p*'}] } } }; export default nextConfig;"#,
            ),
            (
                "src/app/api/a/[id]/route.ts",
                r#"import { handler } from '@/lib/h'; export const GET = handler; export { POST } from '@/lib/h'; export const dynamic='x';"#,
            ),
            (
                "src/lib/h.ts",
                r#"export async function handler(){ return Response.json({}); } export const POST = async () => Response.json({}); export const { PUT, DELETE } = { PUT: handler, DELETE: handler };"#,
            ),
            (
                "src/app/api/b/[...all]/route.js",
                r#"export * from '../../../../lib/h';"#,
            ),
            (
                "src/app/(grp)/c/route.ts",
                r#"const h=()=>Response.json({}); export { h as GET, h as PATCH };"#,
            ),
            (
                "src/app/@slot/d/route.ts",
                r#"export function GET(){ return new Response(''); }"#,
            ),
            (
                "src/app/_priv/e/route.ts",
                r#"export function GET(){ return new Response(''); }"#,
            ),
            (
                "src/app/api/o/[[...opt]]/route.ts",
                r#"import { Hono } from 'hono'; import { handle } from 'hono/vercel'; const app=new Hono().basePath('/base/api/o'); app.get('/hi', c=>c.json({})); export const GET = handle(app); export const POST = handle(app);"#,
            ),
            (
                "src/pages/api/p/[id].ts",
                r#"export default function h(req,res){ if (req.method==='GET') return res.json({}); if (req.method==='DELETE') return res.status(204).end(); res.status(405).end(); }"#,
            ),
            (
                "src/pages/api/index.ts",
                r#"export default function h(req,res){ res.json({}); }"#,
            ),
        ],
        &[
            "DELETE /base/api",
            "DELETE /base/api/b/{all}",
            "DELETE /base/api/p/{id}",
            "GET /base/api",
            "GET /base/api/a/{id}",
            "GET /base/api/o/hi",
            "GET /base/api/p/{id}",
            "GET /base/c",
            "GET /base/d",
            "GET /base/old/{id}",
            "PATCH /base/api",
            "PATCH /base/c",
            "POST /base/api",
            "POST /base/api/a/{id}",
            "POST /base/api/b/{all}",
            "POST /base/old/{id}",
            "PUT /base/api",
            "PUT /base/api/b/{all}",
        ],
    );
}

#[test]
fn next_page_handler_with_a_table_of_methods() {
    check(
        &[
            (
                "package.json",
                r#"{"name":"x","dependencies":{"next":"14"}}"#,
            ),
            (
                "pages/api/a.ts",
                r#"const H={GET:g,POST:p}; function g(q,s){s.json({})} function p(q,s){s.json({})} export default async function h(req,res){ const f=H[req.method]; if(!f) return res.status(405).end(); await f(req,res); }"#,
            ),
            (
                "pages/api/b.ts",
                r#"import { dh } from '../../lib/dh'; import g from '../../lib/g'; export default dh({GET:g});"#,
            ),
            (
                "pages/api/c.ts",
                r#"import { dh2 } from '../../lib/dh'; export default dh2({ GET: import('../../lib/g') });"#,
            ),
            ("lib/g.ts", r#"export default (q,s)=>s.json({})"#),
            (
                "lib/dh.ts",
                r#"export const dh=(hs)=>async(req,res)=>{ const f=hs[req.method]; if(!f) return res.status(405).end(); await f(req,res); }; export const dh2=(hs)=>async(req,res)=>{ const f=(await hs[req.method])?.default; if(!f) return res.status(405).end(); await f(req,res); };"#,
            ),
        ],
        &["GET /api/a", "GET /api/b", "GET /api/c", "POST /api/a"],
    );
}

#[test]
fn next_switch_without_a_default() {
    check(
        &[
            ("package.json", r#"{"dependencies":{"next":"14"}}"#),
            (
                "pages/api/x.ts",
                r#"export default async function handler(req,res){ switch(req.method){ case 'GET': res.json([]); break; case 'POST': return res.status(201).json({id:1}); } }"#,
            ),
        ],
        &["GET /api/x", "POST /api/x"],
    );
}

#[test]
fn next_handler_that_hands_the_request_on() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"next":"14","next-auth":"4"}}"#,
            ),
            (
                "pages/api/x.ts",
                r#"import lib from 'some-lib'; export default async function handler(req,res){ if (req.method === 'GET') { return res.json([]); } return lib(req, res, {}); }"#,
            ),
        ],
        &[
            "DELETE /api/x",
            "GET /api/x",
            "PATCH /api/x",
            "POST /api/x",
            "PUT /api/x",
        ],
    );
}

#[test]
fn nuxt_router_below_a_folder() {
    check(
        &[
            (
                "package.json",
                r#"{"name":"x","dependencies":{"nuxt":"3"}}"#,
            ),
            (
                "server/api/hello/[...slug].ts",
                r#"import { createRouter, defineEventHandler, useBase } from 'h3'
const router = createRouter()
router.get('/test', defineEventHandler(() => 'Hello World'))
router.post('/t/:id', defineEventHandler(() => 'Hello World'))
export default useBase('/api/hello', router.handler)
"#,
            ),
            (
                "server/api/two/[...].ts",
                r#"import { createRouter, defineEventHandler, useBase } from 'h3'
const router = createRouter().get('/z', defineEventHandler(() => 1))
export default useBase('/api/two', defineEventHandler((e) => router.handler(e)))
"#,
            ),
        ],
        &[
            "GET /api/hello/test",
            "GET /api/two/z",
            "POST /api/hello/t/{id}",
        ],
    );
}

#[test]
fn nuxt_router_with_a_base() {
    check(
        &[
            (
                "package.json",
                r#"{"name":"x","dependencies":{"nuxt":"3"}}"#,
            ),
            (
                "nuxt.config.ts",
                r#"export default defineNuxtConfig({ app:{baseURL:'/n'} });"#,
            ),
            (
                "server/routes/r/[...slug].ts",
                r#"const router=createRouter();
router.get('/in', defineEventHandler(()=>1));
export default useBase('/r', router.handler);"#,
            ),
        ],
        &["GET /n/r/in"],
    );
}

#[test]
fn svelte_exports_from_other_files() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"@sveltejs/kit":"2","svelte":"5"}}"#,
            ),
            ("svelte.config.js", r#"export default { kit: {  } };"#),
            (
                "src/routes/a/+server.ts",
                r#"export { GET, POST as PUT } from '$lib/h';"#,
            ),
            (
                "src/lib/h.ts",
                r#"export const GET=()=>new Response(''); export const POST=()=>new Response('');"#,
            ),
            (
                "src/routes/b/+server.js",
                r#"export * from '../a/+server';"#,
            ),
        ],
        &["GET /a", "GET /b", "PUT /a", "PUT /b"],
    );
}

#[test]
fn svelte_groups_matchers_and_fallback() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"@sveltejs/kit":"2","svelte":"5"}}"#,
            ),
            ("svelte.config.js", r#"export default { kit: {  } };"#),
            (
                "src/routes/(app)/x/[id=integer]/+server.ts",
                r#"import type {RequestHandler} from './$types'; export const GET: RequestHandler = async ({params}) => { return new Response(params.id); }; export const DELETE = GET;"#,
            ),
            (
                "src/routes/[[lang]]/y/+server.ts",
                r#"export const GET=()=>new Response('');"#,
            ),
            (
                "src/routes/z/[...rest]/+server.ts",
                r#"export const fallback = ({request})=>new Response(request.method);"#,
            ),
        ],
        &[
            "DELETE /x/{id}",
            "DELETE /z/{rest}",
            "GET /x/{id}",
            "GET /y",
            "GET /z/{rest}",
            "GET /{lang}/y",
            "PATCH /z/{rest}",
            "POST /z/{rest}",
            "PUT /z/{rest}",
        ],
    );
}

#[test]
fn svelte_routes_in_another_folder() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"@sveltejs/kit":"2","svelte":"5"}}"#,
            ),
            (
                "svelte.config.js",
                r#"export default { kit: { files: { routes: 'app/pages' } } };"#,
            ),
            (
                "app/pages/a/+server.ts",
                r#"export const GET=()=>new Response('');"#,
            ),
        ],
        &["GET /a"],
    );
}

#[test]
fn svelte_names_with_two_parameters() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"@sveltejs/kit":"2","svelte":"5"}}"#,
            ),
            ("svelte.config.js", r#"export default { kit: {  } };"#),
            (
                "src/routes/api/[x]-[y].json/+server.ts",
                r#"export const GET=()=>new Response('');"#,
            ),
            (
                "src/routes/api/[x+2e]well-known/+server.ts",
                r#"export const GET=()=>new Response('');"#,
            ),
            (
                "src/routes/@h/+server.ts",
                r#"export async function GET(){ throw redirect(302,'/'); }"#,
            ),
        ],
        &["GET /@h", "GET /api/.well-known", "GET /api/{x}-{y}.json"],
    );
}

#[test]
fn svelte_handlers_taken_from_an_object() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"@sveltejs/kit":"2","svelte":"5"}}"#,
            ),
            ("svelte.config.js", r#"export default { kit: {  } };"#),
            (
                "src/routes/api/trpc/[...t]/+server.ts",
                r#"import { fetchRequestHandler } from '@trpc/server/adapters/fetch'; const h = ({request}) => fetchRequestHandler({req:request}); export { h as GET, h as POST };"#,
            ),
            (
                "src/routes/auth/+server.ts",
                r#"export const { GET, POST } = handlers;"#,
            ),
            (
                "src/routes/m/+server.ts",
                r#"const mk=()=>({GET:()=>new Response(''),POST:()=>new Response('')}); export const { GET, POST } = mk();"#,
            ),
        ],
        &[
            "GET /api/trpc/{t}",
            "GET /auth",
            "GET /m",
            "POST /api/trpc/{t}",
            "POST /auth",
            "POST /m",
        ],
    );
}

#[test]
fn svelte_app_in_a_workspace() {
    check(
        &[
            ("package.json", r#"{"workspaces":["apps/*"]}"#),
            (
                "apps/web/package.json",
                r#"{"dependencies":{"@sveltejs/kit":"2"}}"#,
            ),
            (
                "apps/web/svelte.config.js",
                r#"import adapter from '@sveltejs/adapter-auto'; const config={kit:{adapter:adapter(),alias:{$x:'src/x'}}}; export default config;"#,
            ),
            (
                "apps/web/src/routes/api/a/+server.ts",
                r#"import { json, type RequestHandler } from '@sveltejs/kit'; import {q} from '$x/q'; export const GET = (async()=>json(await q())) satisfies RequestHandler; export async function PATCH({request}){ return json({}); }"#,
            ),
        ],
        &["GET /api/a", "PATCH /api/a"],
    );
}

#[test]
fn remix_action_checks_its_method() {
    check(
        &[
            (
                "package.json",
                r#"{"name":"x","dependencies":{"@remix-run/node":"2","@remix-run/react":"2"}}"#,
            ),
            (
                "app/routes/api.a.ts",
                r#"import { json } from '@remix-run/node'; export async function action({request}){ if(request.method!=='POST'){ return json({m:'no'},{status:405}); } return json({}); }"#,
            ),
            (
                "app/routes/api.b.ts",
                r#"import { json } from '@remix-run/node'; import { allow } from '~/lib/m'; export const action=async({request}: ActionFunctionArgs)=>{ allow(request,['PUT','DELETE']); return json({}); }"#,
            ),
            (
                "app/lib/m.ts",
                r#"import { json } from '@remix-run/node'; export function allow(request: Request, methods: string[]){ if(!methods.includes(request.method)) throw new Response('x',{status:405}); } export const actionHandler=(handlers)=>async(args)=>{ const h=handlers[args.request.method]; if(!h) throw json({}, {status:405}); return h(args); };"#,
            ),
            (
                "app/routes/api.c.ts",
                r#"import { json } from '@remix-run/node'; export async function action({request}){ switch(request.method){ case 'PATCH': return json({}); case 'DELETE': { return json({}); } default: throw new Response('no',{status:405}); } } export const loader=()=>json([]);"#,
            ),
            (
                "app/routes/api.e.ts",
                r#"import { json } from '@remix-run/node'; export async function action({request}){ const method=request.method.toUpperCase(); if(method==='DELETE'){ return json({}); } if(method==='POST'){ return json({}); } return new Response(null,{status:405}); }"#,
            ),
            (
                "app/routes/api.f.ts",
                r#"import { json } from '@remix-run/node'; import invariant from 'tiny-invariant'; export async function action({request}){ invariant(request.method==='POST','x'); return json({}); }"#,
            ),
            (
                "app/routes/api.g.ts",
                r#"import { json } from '@remix-run/node'; export async function action({request}){ if(request.method.toLowerCase()!=='delete') throw new Response('x',{status:405}); return null; }"#,
            ),
            (
                "app/routes/api.h.ts",
                r#"import { json } from '@remix-run/node'; import { methodNotAllowed } from '~/lib/r'; export async function action({request, params}){ if(request.method==='PUT'){ return json({}); } throw methodNotAllowed(); }"#,
            ),
            (
                "app/lib/r.ts",
                r#"import { json } from '@remix-run/node'; export const methodNotAllowed=()=>json({e:1},{status:405});"#,
            ),
            (
                "tsconfig.json",
                r#"{"compilerOptions":{"baseUrl":".","paths":{"~/*":["./app/*"]}}}"#,
            ),
            (
                "app/routes/api.dd.ts",
                r#"import { json } from '@remix-run/node'; import { actionHandler } from '~/lib/m'; export const action=actionHandler({ POST: async()=>json({}), PUT: async()=>json({}) });"#,
            ),
        ],
        &[
            "DELETE /api/b",
            "DELETE /api/c",
            "DELETE /api/e",
            "DELETE /api/g",
            "GET /api/c",
            "PATCH /api/c",
            "POST /api/a",
            "POST /api/dd",
            "POST /api/e",
            "POST /api/f",
            "PUT /api/b",
            "PUT /api/dd",
            "PUT /api/h",
        ],
    );
}

#[test]
fn remix_action_in_a_function_that_logs() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"@remix-run/node":"2","@remix-run/server-runtime":"2","@remix-run/react":"2","remix-utils":"7"}}"#,
            ),
            (
                "app/lib.server.ts",
                r#"import { json } from "@remix-run/server-runtime"; import { cors } from "remix-utils/cors";
export async function apiCors(request, response, options={maxAge:5}){ if (hasCors(response)) return response; return cors(request, response, options); }
export async function apiCorsB(request, response, options={maxAge:5}){ return cors(request, response, options); }
function hasCors(response){ return response.headers.has("access-control-allow-origin"); }
export async function wrapResponse(request, response, useCors){ return useCors ? await apiCors(request, response, {exposedHeaders:['x']}) : response; }
export function audited(handler){ return async (args) => { const start = Date.now(); try { const r = await handler(args); log(start, r); return r; } catch (e) { log(start, e); throw e; } }; }
function log(a,b){}"#,
            ),
            (
                "app/routes/api.x.ts",
                r#"import { json } from "@remix-run/server-runtime"; import { audited } from "~/lib.server";
async function h({request}){ if (request.method !== "POST") return json({e:1},{status:405}); return json({ok:true}); }
export const action = audited(h);"#,
            ),
        ],
        &["POST /api/x"],
    );
}

#[test]
fn remix_refusal_with_more_headers() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"@remix-run/node":"2","@remix-run/server-runtime":"2","@remix-run/react":"2","remix-utils":"7"}}"#,
            ),
            (
                "app/lib.server.ts",
                r#"import { json } from "@remix-run/server-runtime"; import { cors } from "remix-utils/cors";
export async function apiCors(request, response, options={maxAge:5}){ if (hasCors(response)) return response; return cors(request, response, options); }
export async function apiCorsB(request, response, options={maxAge:5}){ return cors(request, response, options); }
function hasCors(response){ return response.headers.has("access-control-allow-origin"); }
export async function wrapResponse(request, response, useCors){ return useCors ? await apiCors(request, response, {exposedHeaders:['x']}) : response; }
export function audited(handler){ return async (args) => { const start = Date.now(); try { const r = await handler(args); log(start, r); return r; } catch (e) { log(start, e); throw e; } }; }
function log(a,b){}"#,
            ),
            (
                "app/routes/api.x.ts",
                r#"import { json } from "@remix-run/server-runtime"; import { wrapResponse } from "../lib.server";
export async function action({request}){ if (request.method.toUpperCase() !== "POST") return await wrapResponse(request, json({e:1},{status:405}), true); return json({ok:true}); }"#,
            ),
        ],
        &["POST /api/x"],
    );
}

#[test]
fn remix_action_that_runs_in_a_store() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"@remix-run/node":"2","@remix-run/server-runtime":"2","@remix-run/react":"2","remix-utils":"7"}}"#,
            ),
            (
                "app/lib.server.ts",
                r#"import { json } from "@remix-run/server-runtime"; import { cors } from "remix-utils/cors";
export async function apiCors(request, response, options={maxAge:5}){ if (hasCors(response)) return response; return cors(request, response, options); }
export async function apiCorsB(request, response, options={maxAge:5}){ return cors(request, response, options); }
function hasCors(response){ return response.headers.has("access-control-allow-origin"); }
export async function wrapResponse(request, response, useCors){ return useCors ? await apiCors(request, response, {exposedHeaders:['x']}) : response; }
export function audited(handler){ return async (args) => { const start = Date.now(); try { const r = await handler(args); log(start, r); return r; } catch (e) { log(start, e); throw e; } }; }
function log(a,b){}"#,
            ),
            (
                "app/routes/api.x.ts",
                r#"import { json } from "@remix-run/server-runtime"; import { AsyncLocalStorage } from "node:async_hooks"; const st = new AsyncLocalStorage();
function run(s, fn){ return st.run(s, fn); }
export async function action({request}){ return run({}, async () => { if (request.method !== "PUT") return json({e:1},{status:405}); return json({ok:true}); }); }"#,
            ),
        ],
        &["PUT /api/x"],
    );
}

#[test]
fn remix_action_in_a_function_of_the_settings() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"@remix-run/node":"2","@remix-run/server-runtime":"2","@remix-run/react":"2","remix-utils":"7"}}"#,
            ),
            (
                "app/lib.server.ts",
                r#"import { env } from "./env"; export function withApi(handler){ if(!env.ON) return handler; return async (args)=>{ let status=500; try { const result = await handler(args); status = result instanceof Response ? result.status : 200; return result; } catch(thrown){ status = thrown instanceof Response ? thrown.status : 500; throw thrown; } finally { void rec({status}); } }; } async function rec(p){} export async function need(r){}"#,
            ),
            (
                "app/routes/api.x.ts",
                r#"import { json } from "@remix-run/server-runtime"; import { withApi, need } from "~/lib.server";
async function handleAction({request}){ await need(request); if (request.method !== "POST") return json({e:1},{status:405}); return json({ok:true}); }
export const action = withApi(handleAction);"#,
            ),
        ],
        &["POST /api/x"],
    );
}

#[test]
fn remix_action_made_from_a_list_of_methods() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"@remix-run/node":"2","@remix-run/server-runtime":"2","@remix-run/react":"2","remix-utils":"7"}}"#,
            ),
            (
                "app/lib.server.ts",
                r#"import { json } from "@remix-run/server-runtime"; export function withApi(o, h){ const {method}=o; async function action({request}){ const allowed = method ? (Array.isArray(method) ? method : [method]) : undefined; if(allowed && !(allowed as string[]).includes(request.method.toUpperCase())){ return json({e:1},{status:405, headers:{Allow: allowed.join(", ")}}); } return await h({request}); } return {action}; }"#,
            ),
            (
                "app/routes/api.x.ts",
                r#"import { withApi } from "~/lib.server"; import { json } from "@remix-run/server-runtime"; export const { action } = withApi({method:"POST"}, async()=>json({}));"#,
            ),
        ],
        &["POST /api/x"],
    );
}

#[test]
fn settings_of_a_schema_can_be_either_way() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"@remix-run/node":"2","@remix-run/server-runtime":"2","@remix-run/react":"2","remix-utils":"7"}}"#,
            ),
            (
                "app/lib.server.ts",
                r#"import { env } from "./env.server"; export function withApi(handler){ const audited=withAudit(handler); return async (args)=>{ if(!env.ON){ throw new Response("no",{status:404}); } return audited(args); }; } function withAudit(handler){ return handler; } export async function need(request){ const result = await auth(request); if (!result.ok) throw new Response("x",{status: result.status}); return result.user; }
async function auth(request){ const t=request.headers.get("Authorization"); if(!t) return {ok:false,status:401}; return {ok:true,user:{id:1}}; }"#,
            ),
            (
                "app/routes/api.x.ts",
                r#"import { json } from "@remix-run/server-runtime"; import { withApi, need } from "~/lib.server";
async function handleAction({request}){ await need(request); if (request.method !== "POST") return json({e:1},{status:405}); return json({ok:true}); }
export const action = withApi(handleAction);"#,
            ),
            (
                "app/env.server.ts",
                r#"import { z } from "zod"; import { BoolEnv } from "./bool"; const EnvironmentSchema = z.object({ ON: BoolEnv.default(false), AUDIT: BoolEnv.default(false) }); export type Environment = z.infer<typeof EnvironmentSchema>; export const env = EnvironmentSchema.parse(process.env);"#,
            ),
            (
                "app/bool.ts",
                r#"import { z } from "zod"; export const BoolEnv = z.preprocess((val) => { if (typeof val !== "string") return val; return ["true","1"].includes(val.toLowerCase().trim()); }, z.boolean());"#,
            ),
        ],
        &["POST /api/x"],
    );
}

#[test]
fn settings_of_a_schema_put_together() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"@remix-run/node":"2","@remix-run/server-runtime":"2","@remix-run/react":"2","remix-utils":"7"}}"#,
            ),
            (
                "app/lib.server.ts",
                r#"import { env } from "./env.server"; export function withApi(handler){ const audited=withAudit(handler); return async (args)=>{ if(!env.ON){ throw new Response("no",{status:404}); } return audited(args); }; } function withAudit(handler){ return handler; } export async function need(request){ const result = await auth(request); if (!result.ok) throw new Response("x",{status: result.status}); return result.user; }
async function auth(request){ const t=request.headers.get("Authorization"); if(!t) return {ok:false,status:401}; return {ok:true,user:{id:1}}; }"#,
            ),
            (
                "app/routes/api.x.ts",
                r#"import { json } from "@remix-run/server-runtime"; import { withApi, need } from "~/lib.server";
async function handleAction({request}){ await need(request); if (request.method !== "POST") return json({e:1},{status:405}); return json({ok:true}); }
export const action = withApi(handleAction);"#,
            ),
            (
                "app/bool.ts",
                r#"import { z } from "zod"; export const BoolEnv = z.preprocess((val) => { if (typeof val !== "string") return val; return ["true","1"].includes(val.toLowerCase().trim()); }, z.boolean());"#,
            ),
            (
                "app/env.server.ts",
                r#"import { z } from "zod"; import { BoolEnv } from "./bool"; const Hub = z.preprocess((v)=>v, z.discriminatedUnion("HUB",[z.object({HUB:z.literal("1"),HUB_ID:z.string()}),z.object({HUB:z.literal("0")})])); const EnvironmentSchema = z.object({ ON: BoolEnv.default(true) }).and(Hub).superRefine((e,c)=>{}); const environment = EnvironmentSchema.parse(process.env); export const env = {...environment, X: 1};"#,
            ),
        ],
        &["POST /api/x"],
    );
}

#[test]
fn remix_switch_without_a_default() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"@remix-run/node":"2","@remix-run/server-runtime":"2","@remix-run/react":"2","remix-utils":"7"}}"#,
            ),
            ("app/lib.server.ts", r#""#),
            (
                "app/routes/api.x.ts",
                r#"import { json } from "@remix-run/server-runtime"; export async function action({request}){ const auth = await login(request); if(!auth) return json({e:1},{status:401}); const method=request.method.toUpperCase(); switch(method){ case "DELETE": { return json({ok:1}); } case "PUT": { try { return json({id:1}); } catch(e){ return json({e:2},{status:500}); } } } }"#,
            ),
        ],
        &["DELETE /api/x", "PUT /api/x"],
    );
}

#[test]
fn remix_helper_that_allows_methods() {
    check(
        &[
            (
                "package.json",
                r#"{"name":"x","dependencies":{"@remix-run/node":"2","@remix-run/react":"2"}}"#,
            ),
            (
                "app/m.ts",
                r#"export function allow(request: Request, methods){ if(!methods.includes(request.method)) throw new Response('x',{status:405}); }"#,
            ),
            (
                "app/routes/api.b.ts",
                r#"import { allow } from '../m'; export const action=async({request})=>{ allow(request,['PUT','DELETE']); return new Response('x'); }"#,
            ),
        ],
        &["DELETE /api/b", "PUT /api/b"],
    );
}

#[test]
fn adonis_preloaded_files() {
    check(
        &[
            (
                "package.json",
                r#"{"name":"x","dependencies":{"@adonisjs/core":"6"}}"#,
            ),
            (
                "adonisrc.ts",
                r#"import { defineConfig } from '@adonisjs/core/app'
export default defineConfig({ preloads: [() => import('#start/routes'), () => import('#start/kernel')] })
"#,
            ),
            (
                "start/kernel.ts",
                r#"import router from '@adonisjs/core/services/router'
export const middleware = router.named({ auth: () => import('#middleware/auth') })
"#,
            ),
            (
                "start/routes.ts",
                r#"import router from '@adonisjs/core/services/router'
import { middleware } from './kernel.js'
import './routes/more.js'
import { admin } from './routes/admin.js'
const UsersController = () => import('#controllers/users_controller')
router.get('/', async () => 'x')
router.resource('users', UsersController).apiOnly().except(['destroy'])
router.resource('users.posts', UsersController).only(['index', 'show'])
router.shallowResource('a.b', UsersController).only(['index', 'show'])
router.group(() => {
  router.get('me', [UsersController, 'me'])
  router.group(() => { router.post('deep/:id?', [UsersController, 'me']) }).prefix('v1')
  admin()
}).prefix('/api').use(middleware.auth())
router.any('/any', () => 1)
router.route('/rt', ['GET', 'PUT'], () => 1)
router.on('/on').render('x')
router.on('/red').redirect('/')
router.get('/w/*', () => 1)
router.get('/m/:id', () => 1).where('id', router.matchers.number())
"#,
            ),
            (
                "start/routes/more.ts",
                r#"import router from '@adonisjs/core/services/router'
for (const n of ['x', 'y']) router.get(`/more/${n}`, () => 1)
"#,
            ),
            (
                "start/routes/admin.ts",
                r#"import router from '@adonisjs/core/services/router'
export function admin() { router.delete('/admin', () => 1) }
"#,
            ),
            (
                "app/controllers/users_controller.ts",
                r#"export default class UsersController { async index() { return [] } async show() { return {} } async store() { return {} } async update() { return {} } async destroy() {} async me() { return {} } }
"#,
            ),
        ],
        &[
            "DELETE /any",
            "DELETE /api/admin",
            "GET /",
            "GET /a/{a_id}/b",
            "GET /any",
            "GET /api/me",
            "GET /b/{id}",
            "GET /m/{id}",
            "GET /more/x",
            "GET /more/y",
            "GET /on",
            "GET /red",
            "GET /rt",
            "GET /users",
            "GET /users/{id}",
            "GET /users/{user_id}/posts",
            "GET /users/{user_id}/posts/{id}",
            "GET /w/{wildcard}",
            "PATCH /any",
            "PATCH /users/{id}",
            "POST /any",
            "POST /api/v1/deep",
            "POST /api/v1/deep/{id}",
            "POST /users",
            "PUT /any",
            "PUT /rt",
            "PUT /users/{id}",
        ],
    );
}

#[test]
fn fastify_plugins_that_add_routes() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"fastify":"5","@fastify/oauth2":"8","@fastify/under-pressure":"9","fastify-metrics":"12","mercurius":"16"}}"#,
            ),
            (
                "app.js",
                r#"import Fastify from 'fastify'; import oauth from '@fastify/oauth2'; import up from '@fastify/under-pressure'; import mx from 'fastify-metrics'; import mercurius from 'mercurius';
const app = Fastify(); app.register(oauth, { name:'hub', startRedirectPath: '/login/hub', callbackUri: 'http://x/login/hub/callback' }); app.register(up, { exposeStatusRoute: true }); app.register(mx, { endpoint: '/numbers' }); app.register(mercurius, { schema, resolvers }); app.get('/login/hub/callback', async()=>({ok:true})); app.listen({port:1});"#,
            ),
        ],
        &[
            "GET /graphql",
            "GET /login/hub",
            "GET /login/hub/callback",
            "GET /numbers",
            "GET /status",
            "POST /graphql",
        ],
    );
}

#[test]
fn apollo_below_a_path() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"express":"4","@apollo/server":"4"}}"#,
            ),
            (
                "app.js",
                r#"const express=require('express'); const {expressMiddleware}=require('@apollo/server/express4'); const app=express(); app.use('/graphql', express.json(), expressMiddleware(server)); app.listen(1);"#,
            ),
        ],
        &["GET /graphql", "POST /graphql"],
    );
}

#[test]
fn apollo_put_on_the_application() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"express":"4","apollo-server-express":"4"}}"#,
            ),
            (
                "app.js",
                r#"const express=require('express'); const {ApolloServer}=require('apollo-server-express'); const app=express(); const s=new ApolloServer({typeDefs,resolvers}); s.applyMiddleware({app}); app.listen(1);"#,
            ),
        ],
        &["GET /graphql", "POST /graphql"],
    );
}

#[test]
fn express_pages_with_numbers() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"express":"4","express-prom-bundle":"4","express-status-monitor":"4"}}"#,
            ),
            (
                "app.js",
                r#"const express=require('express'); const pb=require('express-prom-bundle'); const app=express(); app.use(pb({includeMethod:true})); app.use(require('express-status-monitor')()); app.get('/a',(q,s)=>s.json({})); app.listen(1);"#,
            ),
        ],
        &["GET /a", "GET /metrics", "GET /status"],
    );
}

#[test]
fn graphql_libraries_for_express() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"express":"4","graphql-yoga":"4","express-graphql":"4"}}"#,
            ),
            (
                "app.js",
                r#"const express=require('express'); const {createYoga}=require('graphql-yoga'); const {graphqlHTTP}=require('express-graphql'); const app=express(); const yoga=createYoga({schema}); app.use(yoga.graphqlEndpoint, yoga); app.use('/v1', graphqlHTTP({schema, graphiql:true})); app.listen(1);"#,
            ),
        ],
        &["GET /graphql", "GET /v1", "POST /graphql", "POST /v1"],
    );
}

#[test]
fn strapi_core_and_own_routes() {
    check(
        &[
            ("package.json", r#"{"dependencies":{"@strapi/strapi":"4"}}"#),
            (
                "src/api/ship/routes/ship.js",
                r#"const { createCoreRouter } = require('@strapi/strapi').factories; module.exports = createCoreRouter('api::ship.ship');"#,
            ),
            (
                "src/api/ship/content-types/ship/schema.json",
                r#"{"kind":"collectionType","info":{"singularName":"ship","pluralName":"ships"},"attributes":{"name":{"type":"string"}}}"#,
            ),
            (
                "src/api/ship/routes/custom.js",
                r#"module.exports = { routes: [ { method: 'GET', path: '/ships/lost', handler: 'ship.lost' } ] };"#,
            ),
        ],
        &[
            "DELETE /api/ships/{id}",
            "GET /api/ships",
            "GET /api/ships/lost",
            "GET /api/ships/{id}",
            "POST /api/ships",
            "PUT /api/ships/{id}",
        ],
    );
}

#[test]
fn feathers_service_class() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"@feathersjs/feathers":"5","@feathersjs/express":"5"}}"#,
            ),
            (
                "app.js",
                r#"const {feathers}=require('@feathersjs/feathers'); const express=require('@feathersjs/express'); const app=express(feathers()); class M{ async find(){return []} async get(id){return {id}} async create(d){return d} } app.use('/messages', new M()); app.listen(3);"#,
            ),
        ],
        &["GET /messages", "GET /messages/{id}", "POST /messages"],
    );
}

#[test]
fn feathers_service_with_listed_methods() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"@feathersjs/feathers":"5","@feathersjs/koa":"5","@feathersjs/knex":"5"}}"#,
            ),
            (
                "src/app.ts",
                r#"import { feathers } from '@feathersjs/feathers'; import { koa, rest, bodyParser, errorHandler } from '@feathersjs/koa'; import { services } from './services/index'; const app = koa(feathers()); app.use(errorHandler()); app.use(bodyParser()); app.configure(rest()); app.configure(services); export { app };"#,
            ),
            (
                "src/services/index.ts",
                r#"import { messages } from './messages/messages'; export const services = (app) => { app.configure(messages); };"#,
            ),
            (
                "src/services/messages/messages.ts",
                r#"import { MessageService, getOptions } from './messages.class'; import { messagePath, messageMethods } from './messages.shared'; export const messages = (app) => { app.use(messagePath, new MessageService(getOptions(app)), { methods: messageMethods, events: [] }); app.service(messagePath).hooks({}); };"#,
            ),
            (
                "src/services/messages/messages.shared.ts",
                r#"export const messagePath = 'messages'; export const messageMethods = ['find','get','create','remove'] as const;"#,
            ),
            (
                "src/services/messages/messages.class.ts",
                r#"import { KnexService } from '@feathersjs/knex'; export class MessageService extends KnexService {} export const getOptions = (app) => ({ name:'messages' });"#,
            ),
        ],
        &[
            "DELETE /messages/{id}",
            "GET /messages",
            "GET /messages/{id}",
            "POST /messages",
        ],
    );
}

#[test]
fn loopback_controllers() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"@loopback/rest":"14","@loopback/core":"6"}}"#,
            ),
            (
                "src/controllers/ping.controller.ts",
                r#"import {get, post, param, requestBody} from '@loopback/rest'; export class PingController { @get('/ping/{id}') ping(@param.path.number('id') id: number): object { return {}; } @post('/ping') make(@requestBody() b: object) { return b; } }"#,
            ),
        ],
        &["GET /ping/{id}", "POST /ping"],
    );
}

#[test]
fn sails_table_of_routes() {
    check(
        &[
            ("package.json", r#"{"dependencies":{"sails":"1"}}"#),
            (
                "config/routes.js",
                r#"module.exports.routes = { 'GET /api/v1/ships': { action: 'ship/list' }, 'POST /api/v1/ships': 'ShipController.create', '/home': { view: 'x' } };"#,
            ),
            (
                "api/controllers/ShipController.js",
                r#"module.exports = { create: async (req,res)=> res.json({}) };"#,
            ),
            (
                "api/controllers/ship/list.js",
                r#"module.exports = { inputs: {q:{type:'string'}}, fn: async function(){ return []; } };"#,
            ),
        ],
        &[
            "DELETE /home",
            "GET /api/v1/ships",
            "GET /home",
            "PATCH /home",
            "POST /api/v1/ships",
            "POST /home",
            "PUT /home",
        ],
    );
}

#[test]
fn tsoa_controllers() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"tsoa":"6","express":"4"}}"#,
            ),
            (
                "src/ship.ts",
                r#"import {Controller,Get,Route,Path,Post,Body} from 'tsoa'; @Route('ships') export class Ships extends Controller { @Get('{id}') public async one(@Path() id: number): Promise<{id:number}> { return {id}; } @Post() public async add(@Body() b: {n:string}): Promise<void> {} }"#,
            ),
            (
                "tsoa.json",
                r#"{"routes":{"basePath":"/v1"},"spec":{"basePath":"/v1"}}"#,
            ),
        ],
        &["GET /v1/ships/{id}", "POST /v1/ships"],
    );
}

#[test]
fn routing_controllers_with_a_prefix() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"routing-controllers":"0.10","express":"4"}}"#,
            ),
            (
                "src/ship.ts",
                r#"import {JsonController,Get,Param,createExpressServer} from 'routing-controllers'; @JsonController('/ships') export class Ships { @Get('/:id') one(@Param('id') id: number) { return {id}; } } createExpressServer({controllers:[Ships], routePrefix:'/api'}).listen(1);"#,
            ),
        ],
        &["GET /api/ships/{id}"],
    );
}

#[test]
fn moleculer_aliases() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"moleculer-web":"0.10","moleculer":"0.14"}}"#,
            ),
            (
                "services/api.service.js",
                r#"const ApiGw=require('moleculer-web'); module.exports={name:'api',mixins:[ApiGw],settings:{port:1,routes:[{path:'/api',aliases:{'GET ships':'ship.list','REST boats':'boat','POST login':'auth.login'}}]}};"#,
            ),
        ],
        &[
            "DELETE /api/boats/{id}",
            "GET /api/boats",
            "GET /api/boats/{id}",
            "GET /api/ships",
            "PATCH /api/boats/{id}",
            "POST /api/boats",
            "POST /api/login",
            "PUT /api/boats/{id}",
        ],
    );
}

#[test]
fn bun_routes() {
    check(
        &[
            ("package.json", r#"{"dependencies":{"typescript":"5"}}"#),
            (
                "server.ts",
                r#"Bun.serve({ routes: { '/a': { GET: ()=>Response.json([]), POST: async(req)=>Response.json(await req.json()) }, '/b/:id': (req)=>new Response(req.params.id) }, fetch(req){ return new Response('x',{status:404}); } });"#,
            ),
        ],
        &[
            "DELETE /b/{id}",
            "GET /a",
            "GET /b/{id}",
            "PATCH /b/{id}",
            "POST /a",
            "POST /b/{id}",
            "PUT /b/{id}",
        ],
    );
}

#[test]
fn bun_serve_imported() {
    check(
        &[
            ("package.json", r#"{"dependencies":{"typescript":"5"}}"#),
            (
                "server.ts",
                r#"import {serve} from 'bun'; const s = serve({ port: 3, routes: { '/a': Response.json({v:1}), '/b/:id': { async PUT(req){ return Response.json({}); } } } });"#,
            ),
        ],
        &["GET /a", "PUT /b/{id}"],
    );
}

#[test]
fn bun_function_that_compares_paths() {
    check(
        &[
            ("package.json", r#"{}"#),
            (
                "server.ts",
                r#"Bun.serve({ async fetch(req){ const url = new URL(req.url); if (url.pathname === '/a' && req.method === 'GET') return Response.json([]); if (url.pathname === '/b') return new Response('b'); return new Response('no',{status:404}); } });"#,
            ),
        ],
        &[
            "DELETE /b",
            "GET /a",
            "GET /b",
            "PATCH /b",
            "POST /b",
            "PUT /b",
        ],
    );
}

#[test]
fn deno_function_that_switches_on_the_path() {
    check(
        &[
            ("deno.json", r#"{}"#),
            (
                "main.ts",
                r#"Deno.serve({port:1}, async (req)=>{ const {pathname} = new URL(req.url); switch(pathname){ case '/a': return Response.json([]); case '/b': if (req.method==='POST') return Response.json({}); } return new Response('no',{status:404}); });"#,
            ),
        ],
        &[
            "DELETE /a",
            "GET /a",
            "PATCH /a",
            "POST /a",
            "POST /b",
            "PUT /a",
        ],
    );
}

#[test]
fn itty_router_with_a_base() {
    check(
        &[
            ("package.json", r#"{"dependencies":{"itty-router":"5"}}"#),
            (
                "src/index.ts",
                r#"import {AutoRouter} from 'itty-router'; const router=AutoRouter({base:'/api'}); router.get('/x/:id', ({params})=>({id:params.id})).post('/x', async r=>r.json()); export default router;"#,
            ),
        ],
        &["GET /api/x/{id}", "POST /api/x"],
    );
}

#[test]
fn oak_router_with_a_prefix() {
    check(
        &[
            ("deno.json", r#"{"imports":{"@oak/oak":"jsr:@oak/oak@17"}}"#),
            (
                "main.ts",
                r#"import { Application, Router } from "@oak/oak"; const router = new Router({prefix:'/v1'}); router.get("/a/:id", (ctx) => { ctx.response.body = {id: ctx.params.id}; }); const app = new Application(); app.use(router.routes()); app.use(router.allowedMethods()); await app.listen({ port: 1 });"#,
            ),
        ],
        &["GET /v1/a/{id}"],
    );
}

#[test]
fn node_server_that_compares_the_address() {
    check(
        &[
            ("package.json", r#"{}"#),
            (
                "server.js",
                r#"const http=require('http'); const server=http.createServer((req,res)=>{ if(req.url==='/health' && req.method==='GET'){ res.writeHead(200,{'Content-Type':'application/json'}); return res.end(JSON.stringify({ok:true})); } if(req.method==='POST' && req.url==='/save'){ let b=''; req.on('data',c=>b+=c); req.on('end',()=>{ res.end('ok'); }); return; } res.writeHead(404); res.end(); }); server.listen(1);"#,
            ),
        ],
        &["GET /health", "POST /save"],
    );
}

#[test]
fn node_server_that_parses_the_address() {
    check(
        &[
            ("package.json", r#"{}"#),
            (
                "server.js",
                r#"import {createServer} from 'node:http'; import {parse} from 'url'; createServer(async (req,res)=>{ const {pathname, query} = parse(req.url, true); switch(pathname){ case '/a': res.end('a'); break; case '/b': res.end('b'); break; default: res.statusCode=404; res.end(); } }).listen(1);"#,
            ),
        ],
        &[
            "DELETE /a",
            "DELETE /b",
            "GET /a",
            "GET /b",
            "PATCH /a",
            "PATCH /b",
            "POST /a",
            "POST /b",
            "PUT /a",
            "PUT /b",
        ],
    );
}

#[test]
fn node_server_with_regular_expressions() {
    check(
        &[
            ("package.json", r#"{}"#),
            (
                "server.js",
                r#"const http=require('http'); http.createServer((req,res)=>{ const url = new URL(req.url, 'http://x'); const p = url.pathname; let m; if ((m = p.match(/^\/ships\/(\d+)$/)) && req.method === 'GET') { res.setHeader('Content-Type','application/json'); return res.end(JSON.stringify({id:m[1]})); } if (/^\/boats\/([^/]+)\/crew$/.test(p) && req.method==='DELETE') { res.statusCode=204; return res.end(); } if (p.startsWith('/files/') && req.method === 'GET') return res.end('x'); res.statusCode=404; res.end('no'); }).listen(1);"#,
            ),
        ],
        &[
            "DELETE /boats/{p0}/crew",
            "GET /files/{path}",
            "GET /ships/{p0}",
        ],
    );
}

#[test]
fn worker_that_compares_paths() {
    check(
        &[
            ("package.json", r#"{"devDependencies":{"wrangler":"3"}}"#),
            (
                "src/index.ts",
                r#"export default { async fetch(request, env, ctx): Promise<Response> { const url = new URL(request.url); if (url.pathname === '/api/ships' && request.method === 'POST') { const b = await request.json(); return Response.json(b, {status:201}); } if (url.pathname.startsWith('/api/ship/') && request.method === 'GET') { return new Response('x'); } return new Response('nope', {status:404}); } };"#,
            ),
        ],
        &["GET /api/ship/{path}", "POST /api/ships"],
    );
}

#[test]
fn nest_prefix_from_settings() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"@nestjs/common":"10","@nestjs/core":"10"}}"#,
            ),
            (
                "src/main.ts",
                r#"import { NestFactory } from '@nestjs/core';
import { VersioningType, RequestMethod } from '@nestjs/common';
import { ConfigService } from '@nestjs/config';
import { AppModule } from './app.module';
async function bootstrap() {
 const app = await NestFactory.create(AppModule);
 const c = app.get(ConfigService); app.setGlobalPrefix(c.get<string>('app.apiPrefix'));
 await app.listen(3000);
}
bootstrap();"#,
            ),
            (
                "src/app.module.ts",
                r#"import { Module, Controller, Get } from '@nestjs/common';
import { ConfigModule } from '@nestjs/config';
import cfg from './config';
@Controller('c') export class C { @Get('g') g(){return 1;} }
@Module({ imports: [ConfigModule.forRoot({ isGlobal: true, load: [cfg] })], controllers: [C] })
export class AppModule {}"#,
            ),
            (
                "src/config.ts",
                r#"import { registerAs } from '@nestjs/config';
export default registerAs('app', () => ({ port: 3, apiPrefix: process.env.API_PREFIX || 'api', name: process.env.N, nest: { prefix: 'deep' } }));"#,
            ),
        ],
        &["GET /api/c/g"],
    );
}

#[test]
fn nest_prefix_from_nested_settings_with_a_version() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"@nestjs/common":"10","@nestjs/core":"10"}}"#,
            ),
            (
                "src/main.ts",
                r#"import { NestFactory } from '@nestjs/core';
import { VersioningType, RequestMethod } from '@nestjs/common';
import { ConfigService } from '@nestjs/config';
import { AppModule } from './app.module';
async function bootstrap() {
 const app = await NestFactory.create(AppModule);
 const c = app.get(ConfigService); app.setGlobalPrefix(c.get('app.nest.prefix', { infer: true }), { exclude: ['/'] }); app.enableVersioning({ type: VersioningType.URI, defaultVersion: '1' });
 await app.listen(3000);
}
bootstrap();"#,
            ),
            (
                "src/app.module.ts",
                r#"import { Module, Controller, Get } from '@nestjs/common';
import { ConfigModule } from '@nestjs/config';
import cfg from './config';
@Controller('c') export class C { @Get('g') g(){return 1;} }
@Module({ imports: [ConfigModule.forRoot({ isGlobal: true, load: [cfg] })], controllers: [C] })
export class AppModule {}"#,
            ),
            (
                "src/config.ts",
                r#"import { registerAs } from '@nestjs/config';
export default registerAs('app', () => ({ port: 3, apiPrefix: process.env.API_PREFIX || 'api', name: process.env.N, nest: { prefix: 'deep' } }));"#,
            ),
        ],
        &["GET /deep/v1/c/g"],
    );
}

#[test]
fn nest_two_default_versions() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"@nestjs/common":"10","@nestjs/core":"10"}}"#,
            ),
            (
                "src/main.ts",
                r#"import { NestFactory } from '@nestjs/core';
import { VersioningType, RequestMethod } from '@nestjs/common';
import { ConfigService } from '@nestjs/config';
import { AppModule } from './app.module';
async function bootstrap() {
 const app = await NestFactory.create(AppModule);
 app.setGlobalPrefix(process.env.PREFIX ?? 'x'); app.enableVersioning({ type: VersioningType.URI, prefix: 'ver', defaultVersion: ['1','2'] });
 await app.listen(3000);
}
bootstrap();"#,
            ),
            (
                "src/app.module.ts",
                r#"import { Module, Controller, Get } from '@nestjs/common';
import { ConfigModule } from '@nestjs/config';
import cfg from './config';
@Controller('c') export class C { @Get('g') g(){return 1;} }
@Module({ imports: [ConfigModule.forRoot({ isGlobal: true, load: [cfg] })], controllers: [C] })
export class AppModule {}"#,
            ),
            (
                "src/config.ts",
                r#"import { registerAs } from '@nestjs/config';
export default registerAs('app', () => ({ port: 3, apiPrefix: process.env.API_PREFIX || 'api', name: process.env.N, nest: { prefix: 'deep' } }));"#,
            ),
        ],
        &["GET /x/ver1/c/g", "GET /x/ver2/c/g"],
    );
}

#[test]
fn nest_prefix_only_if_a_setting_is_there() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"@nestjs/common":"10","@nestjs/core":"10"}}"#,
            ),
            (
                "src/main.ts",
                r#"import { NestFactory } from '@nestjs/core';
import { VersioningType, RequestMethod } from '@nestjs/common';
import { ConfigService } from '@nestjs/config';
import { AppModule } from './app.module';
async function bootstrap() {
 const app = await NestFactory.create(AppModule);
 const c = app.get(ConfigService); const p = c.get('PREFIX'); if (p) app.setGlobalPrefix(p);
 await app.listen(3000);
}
bootstrap();"#,
            ),
            (
                "src/app.module.ts",
                r#"import { Module, Controller, Get } from '@nestjs/common';
import { ConfigModule } from '@nestjs/config';
import cfg from './config';
@Controller('c') export class C { @Get('g') g(){return 1;} }
@Module({ imports: [ConfigModule.forRoot({ isGlobal: true, load: [cfg] })], controllers: [C] })
export class AppModule {}"#,
            ),
            (
                "src/config.ts",
                r#"import { registerAs } from '@nestjs/config';
export default registerAs('app', () => ({ port: 3, apiPrefix: process.env.API_PREFIX || 'api', name: process.env.N, nest: { prefix: 'deep' } }));"#,
            ),
        ],
        &["GET /c/g"],
    );
}

#[test]
fn nest_prefix_put_together_from_settings() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"@nestjs/common":"10","@nestjs/core":"10"}}"#,
            ),
            (
                "src/main.ts",
                r#"import { NestFactory } from '@nestjs/core';
import { VersioningType, RequestMethod } from '@nestjs/common';
import { ConfigService } from '@nestjs/config';
import { AppModule } from './app.module';
async function bootstrap() {
 const app = await NestFactory.create(AppModule);
 const { apiPrefix } = app.get(ConfigService).get('app'); app.setGlobalPrefix(`${apiPrefix}/v1`);
 await app.listen(3000);
}
bootstrap();"#,
            ),
            (
                "src/app.module.ts",
                r#"import { Module, Controller, Get } from '@nestjs/common';
import { ConfigModule } from '@nestjs/config';
import cfg from './config';
@Controller('c') export class C { @Get('g') g(){return 1;} }
@Module({ imports: [ConfigModule.forRoot({ isGlobal: true, load: [cfg] })], controllers: [C] })
export class AppModule {}"#,
            ),
            (
                "src/config.ts",
                r#"import { registerAs } from '@nestjs/config';
export default registerAs('app', () => ({ port: 3, apiPrefix: process.env.API_PREFIX || 'api', name: process.env.N, nest: { prefix: 'deep' } }));"#,
            ),
        ],
        &["GET /api/v1/c/g"],
    );
}

#[test]
fn nest_own_controller_decorator() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"@nestjs/common":"10","@nestjs/core":"10"}}"#,
            ),
            (
                "src/main.ts",
                r#"import { NestFactory } from '@nestjs/core';
import { VersioningType, RequestMethod } from '@nestjs/common';
import { ConfigService } from '@nestjs/config';
import { AppModule } from './app.module';
async function bootstrap() {
 const app = await NestFactory.create(AppModule);
 
 await app.listen(3000);
}
bootstrap();"#,
            ),
            (
                "src/app.module.ts",
                r#"import { Module, Controller, Get } from '@nestjs/common';
import { ConfigModule } from '@nestjs/config';
import cfg from './config';
const V = 'v3'; export const Ctl = (p: string) => Controller({ path: `api/${V}/${p}` });
@Ctl('c') export class C { @Get('g') g(){return 1;} }
@Module({ imports: [ConfigModule.forRoot({ isGlobal: true, load: [cfg] })], controllers: [C] })
export class AppModule {}"#,
            ),
            (
                "src/config.ts",
                r#"import { registerAs } from '@nestjs/config';
export default registerAs('app', () => ({ port: 3, apiPrefix: process.env.API_PREFIX || 'api', name: process.env.N, nest: { prefix: 'deep' } }));"#,
            ),
        ],
        &["GET /api/v3/c/g"],
    );
}

#[test]
fn nest_application_made_in_another_file() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"@nestjs/common":"10","@nestjs/core":"10"}}"#,
            ),
            (
                "src/main.ts",
                r#"import { NestFactory } from '@nestjs/core';
import { VersioningType, RequestMethod } from '@nestjs/common';
import { ConfigService } from '@nestjs/config';
import { AppModule } from './app.module';
import { createApp } from './create';
(async () => { const app = await createApp(); await app.listen(1); })();"#,
            ),
            (
                "src/app.module.ts",
                r#"import { Module, Controller, Get } from '@nestjs/common';
import { ConfigModule } from '@nestjs/config';
import cfg from './config';
@Controller('c') export class C { @Get('g') g(){return 1;} }
@Module({ imports: [ConfigModule.forRoot({ isGlobal: true, load: [cfg] })], controllers: [C] })
export class AppModule {}"#,
            ),
            (
                "src/config.ts",
                r#"import { registerAs } from '@nestjs/config';
export default registerAs('app', () => ({ port: 3, apiPrefix: process.env.API_PREFIX || 'api', name: process.env.N, nest: { prefix: 'deep' } }));"#,
            ),
            (
                "src/create.ts",
                r#"import { NestFactory } from '@nestjs/core'; import { AppModule } from './app.module'; import { conf } from './env'; export async function createApp() { const app = await NestFactory.create(AppModule, { cors: true }); app.setGlobalPrefix(conf.API); return app; }"#,
            ),
            (
                "src/env.ts",
                r#"import * as Joi from 'joi'; const schema = Joi.object({ API: Joi.string().default('/base') }); const { value } = schema.validate(process.env); export const conf = value;"#,
            ),
        ],
        &["GET /base/c/g"],
    );
}

#[test]
fn nest_application_in_a_class() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"@nestjs/common":"10","@nestjs/core":"10"}}"#,
            ),
            (
                "src/main.ts",
                r#"import { NestFactory } from '@nestjs/core';
import { VersioningType, RequestMethod } from '@nestjs/common';
import { ConfigService } from '@nestjs/config';
import { AppModule } from './app.module';
export class Server { constructor(private app?) {} async init() { this.app = await NestFactory.create(AppModule); this.setup(); return this; } private setup() { this.app.setGlobalPrefix('s'); } async run() { await this.app.listen(1); } }
new Server().init().then((s) => s.run());"#,
            ),
            (
                "src/app.module.ts",
                r#"import { Module, Controller, Get } from '@nestjs/common';
import { ConfigModule } from '@nestjs/config';
import cfg from './config';
@Controller('c') export class C { @Get('g') g(){return 1;} }
@Module({ imports: [ConfigModule.forRoot({ isGlobal: true, load: [cfg] })], controllers: [C] })
export class AppModule {}"#,
            ),
            (
                "src/config.ts",
                r#"import { registerAs } from '@nestjs/config';
export default registerAs('app', () => ({ port: 3, apiPrefix: process.env.API_PREFIX || 'api', name: process.env.N, nest: { prefix: 'deep' } }));"#,
            ),
        ],
        &["GET /s/c/g"],
    );
}

#[test]
fn nest_prefix_from_a_service_around_the_settings() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"@nestjs/common":"10","@nestjs/core":"10"}}"#,
            ),
            (
                "src/main.ts",
                r#"import { NestFactory } from '@nestjs/core';
import { VersioningType, RequestMethod } from '@nestjs/common';
import { ConfigService } from '@nestjs/config';
import { AppModule } from './app.module';
import { SettingsService } from "./settings.service";
async function bootstrap() {
 const app = await NestFactory.create(AppModule);
 app.setGlobalPrefix(app.get(SettingsService).prefix);
 await app.listen(3000);
}
bootstrap();"#,
            ),
            (
                "src/app.module.ts",
                r#"import { Module, Controller, Get } from '@nestjs/common';
import { ConfigModule } from '@nestjs/config';
import { SettingsService } from './settings.service';
import cfg from './config';
@Controller('c') export class C { @Get('g') g(){return 1;} }
@Module({ imports: [ConfigModule.forRoot({ isGlobal: true, load: [cfg] })], controllers: [C], providers: [SettingsService] })
export class AppModule {}"#,
            ),
            (
                "src/config.ts",
                r#"import { registerAs } from '@nestjs/config';
export default registerAs('app', () => ({ port: 3, apiPrefix: process.env.API_PREFIX || 'api', name: process.env.N, nest: { prefix: 'deep' } }));"#,
            ),
            (
                "src/settings.service.ts",
                r#"import { Injectable } from '@nestjs/common';
import { ConfigService } from '@nestjs/config';
@Injectable()
export class SettingsService {
 constructor(private readonly config: ConfigService) {}
 get prefix(): string { return this.config.get('app.apiPrefix'); }
}"#,
            ),
        ],
        &["GET /api/c/g"],
    );
}

#[test]
fn nest_prefix_from_a_service_that_checks_settings() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"@nestjs/common":"10","@nestjs/core":"10"}}"#,
            ),
            (
                "src/main.ts",
                r#"import { NestFactory } from '@nestjs/core';
import { VersioningType, RequestMethod } from '@nestjs/common';
import { ConfigService } from '@nestjs/config';
import { AppModule } from './app.module';
import { SettingsService } from "./settings.service";
async function bootstrap() {
 const app = await NestFactory.create(AppModule);
 const s = app.select(AppModule).get(SettingsService); app.setGlobalPrefix(s.appConfig.prefix);
 await app.listen(3000);
}
bootstrap();"#,
            ),
            (
                "src/app.module.ts",
                r#"import { Module, Controller, Get } from '@nestjs/common';
import { ConfigModule } from '@nestjs/config';
import { SettingsService } from './settings.service';
import cfg from './config';
@Controller('c') export class C { @Get('g') g(){return 1;} }
@Module({ imports: [ConfigModule.forRoot({ isGlobal: true, load: [cfg] })], controllers: [C], providers: [SettingsService] })
export class AppModule {}"#,
            ),
            (
                "src/config.ts",
                r#"import { registerAs } from '@nestjs/config';
export default registerAs('app', () => ({ port: 3, apiPrefix: process.env.API_PREFIX || 'api', name: process.env.N, nest: { prefix: 'deep' } }));"#,
            ),
            (
                "src/settings.service.ts",
                r#"import { Injectable } from '@nestjs/common';
import { ConfigService } from '@nestjs/config';
@Injectable()
export class SettingsService {
 constructor(private readonly config: ConfigService) {}
 private get(key: string): string { const v = this.config.get<string>(key); if (v == null) { throw new Error(key + ' is not set'); } return v; }
 private getString(key: string) { const v = this.get(key); return v.replaceAll('x', 'x'); }
 get appConfig() { return { prefix: this.getString('app.apiPrefix'), port: this.getString('PORT') }; }
}"#,
            ),
        ],
        &["GET /api/c/g"],
    );
}

#[test]
fn nest_method_that_hides_a_route_of_its_base() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"@nestjs/common":"10","@nestjs/core":"10"}}"#,
            ),
            (
                "src/main.ts",
                r#"import { NestFactory } from '@nestjs/core';
import { VersioningType, RequestMethod } from '@nestjs/common';
import { ConfigService } from '@nestjs/config';
import { AppModule } from './app.module';
async function bootstrap() {
 const app = await NestFactory.create(AppModule);
 app.setGlobalPrefix('api');
 await app.listen(3000);
}
bootstrap();"#,
            ),
            (
                "src/app.module.ts",
                r#"import { Module, Controller, Get, Post } from '@nestjs/common';
export abstract class Crud<T> { @Get() list(){ return []; } @Post() make(){ return 1; } }
@Controller('c') export class C extends Crud<any> { list(){ return [1]; } }
const list = [C];
@Module({ controllers: [...list] }) export class Sub {}
@Module({ imports: [Sub, Sub].filter(Boolean) }) export class AppModule {}"#,
            ),
            (
                "src/config.ts",
                r#"import { registerAs } from '@nestjs/config';
export default registerAs('app', () => ({ port: 3, apiPrefix: process.env.API_PREFIX || 'api', name: process.env.N, nest: { prefix: 'deep' } }));"#,
            ),
        ],
        &["POST /api/c"],
    );
}

#[test]
fn nest_table_of_paths_with_children() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"@nestjs/common":"10","@nestjs/core":"10"}}"#,
            ),
            (
                "src/main.ts",
                r#"import { NestFactory } from '@nestjs/core';
import { VersioningType, RequestMethod } from '@nestjs/common';
import { ConfigService } from '@nestjs/config';
import { AppModule } from './app.module';
async function bootstrap() {
 const app = await NestFactory.create(AppModule);
 app.setGlobalPrefix('api');
 await app.listen(3000);
}
bootstrap();"#,
            ),
            (
                "src/app.module.ts",
                r#"import { Module, Controller, Get } from '@nestjs/common';
import { RouterModule } from '@nestjs/core';
@Controller('u') export class U { @Get() l(){return 1;} }
@Module({ controllers: [U] }) export class Users {}
@Module({ imports: [Users] }) export class Admin {}
const routes = [{ path: 'admin', module: Admin, children: [{ path: 'users', module: Users }] }];
@Module({ imports: [Admin, RouterModule.register(routes)] }) export class AppModule {}"#,
            ),
            (
                "src/config.ts",
                r#"import { registerAs } from '@nestjs/config';
export default registerAs('app', () => ({ port: 3, apiPrefix: process.env.API_PREFIX || 'api', name: process.env.N, nest: { prefix: 'deep' } }));"#,
            ),
        ],
        &["GET /api/admin/users/u"],
    );
}

#[test]
fn nest_modules_of_another_package() {
    check(
        &[
            ("package.json", r#"{"workspaces":["packages/*","apps/*"]}"#),
            (
                "apps/api/package.json",
                r#"{"name":"@x/api","dependencies":{"@nestjs/common":"10","@nestjs/core":"10"}}"#,
            ),
            (
                "apps/api/src/main.ts",
                r#"import { NestFactory } from '@nestjs/core'; import { AppModule } from './app.module';
import { setup } from '@x/common';
async function b(){ const app = await NestFactory.create(AppModule); setup(app); await app.listen(1); } b();"#,
            ),
            (
                "apps/api/src/app.module.ts",
                r#"import { Module } from '@nestjs/common'; import { HealthModule } from '@x/common/health'; @Module({ imports: [HealthModule] }) export class AppModule {}"#,
            ),
            (
                "packages/common/package.json",
                r#"{"name":"@x/common","main":"dist/index.js","exports":{".":"./dist/index.js","./health":"./dist/health.js"}}"#,
            ),
            (
                "packages/common/src/index.ts",
                r#"export const setup = (app) => { app.setGlobalPrefix('p'); };"#,
            ),
            (
                "packages/common/src/health.ts",
                r#"import { Module, Controller, Get } from '@nestjs/common'; @Controller('health') class H { @Get() g(){return 1;} } @Module({ controllers: [H] }) export class HealthModule {}"#,
            ),
        ],
        &["GET /p/health"],
    );
}

#[test]
fn nest_root_module_made_later() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"@nestjs/common":"10","@nestjs/core":"10"}}"#,
            ),
            (
                "src/main.ts",
                r#"import { NestFactory } from '@nestjs/core';
import { VersioningType, RequestMethod } from '@nestjs/common';
import { ConfigService } from '@nestjs/config';
import { AppModule } from './app.module';
async function bootstrap() {
 const app = await NestFactory.create(await AppModule.register());
 app.setGlobalPrefix('api');
 await app.listen(3000);
}
bootstrap();"#,
            ),
            (
                "src/app.module.ts",
                r#"import { Module, Controller, Get, DynamicModule } from '@nestjs/common';
@Controller('p') class P { @Get() g(){return 1;} }
@Controller('q') class Q { @Get() g(){return 1;} }
@Module({}) export class AppModule { static async register(): Promise<DynamicModule> { const c: any[] = [P]; if (process.env.Q) { c.push(Q); } return { module: AppModule, controllers: c }; } }"#,
            ),
            (
                "src/config.ts",
                r#"import { registerAs } from '@nestjs/config';
export default registerAs('app', () => ({ port: 3, apiPrefix: process.env.API_PREFIX || 'api', name: process.env.N, nest: { prefix: 'deep' } }));"#,
            ),
        ],
        &["GET /api/p", "GET /api/q"],
    );
}

#[test]
fn express_application_and_routes_that_import_each_other() {
    check(
        &[
            ("package.json", r#"{"dependencies":{"express":"4"}}"#),
            (
                "server.js",
                r#"const express=require('express'); const app=express(); module.exports=app; const users=require('./a/users'); app.use('/u', users); app.listen(1);"#,
            ),
            (
                "a/users.js",
                r#"const {Router}=require('express'); const app=require('../server'); const r=Router(); r.get('/x',(q,s)=>s.json({n:app.get('n')})); module.exports=r;"#,
            ),
        ],
        &["GET /u/x"],
    );
}

#[test]
fn types_routers_and_functions_that_go_round_in_circles() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"fastify":"4","express":"4","typescript":"5"}}"#,
            ),
            (
                "src/i.ts",
                r#"import express from 'express'; import {f} from './b'; type J = string | number | J[] | { [k: string]: J }; interface N { j: J; kids: N[]; up?: M } interface M { n: N; j: J; other: Record<string, M | N> } const app = express(); export const h = (n: number): J => f(n); app.post('/n', (req: express.Request<{}, M, N>, res: express.Response<M | N>) => { const b: N = req.body; res.json({ n: b, j: b.j, other: {} }); }); app.use('/b', b2); app.listen(1); import b2 from './b';"#,
            ),
            (
                "src/b.ts",
                r#"import {Router} from 'express'; import {h} from './i'; const a = Router(), c = Router(); a.use('/c', c); c.use('/a', a); c.get('/x', (q, s) => s.json(f(1))); export const f = (n: number): any => h(n); export default a;"#,
            ),
        ],
        &["GET /b/c/x", "POST /n"],
    );
}

#[test]
fn express_routers_from_an_index_file() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"express":"4","typescript":"5"}}"#,
            ),
            (
                "src/server.ts",
                r#"import app from './app'; import { connect } from './db'; connect().then(() => { app.listen(process.env.PORT); });"#,
            ),
            ("src/db.ts", r#"export const connect = async () => {};"#),
            (
                "src/app.ts",
                r#"import express, { Application } from 'express'; import * as routes from './routes'; const app: Application = express(); Object.entries(routes).forEach(([name, r]) => app.use(`/api/${name}`, r)); export default app;"#,
            ),
            (
                "src/routes/index.ts",
                r#"export { default as cats } from './cats'; export { default as dogs } from './dogs';"#,
            ),
            (
                "src/routes/cats.ts",
                r#"import express from 'express'; const router = express.Router(); router.route('/').get((q, s) => { s.json([]); }); router.route('/:id([0-9]+)').delete((q, s) => { s.sendStatus(204); }); export default router;"#,
            ),
            (
                "src/routes/dogs.ts",
                r#"import { Router } from 'express'; export default Router().get('/', (q, s) => { s.json([]); });"#,
            ),
        ],
        &["DELETE /api/cats/{id}", "GET /api/cats", "GET /api/dogs"],
    );
}

#[test]
fn express_start_function_with_nested_routers() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"express":"4","typescript":"5"}}"#,
            ),
            (
                "index.js",
                r#"const express = require('express'); const app = express(); require('./startup/routes')(app); const server = app.listen(1); module.exports = server;"#,
            ),
            (
                "startup/routes.js",
                r#"const cats = require('../routes/cats'); const auth = require('../mw'); module.exports = function (app) { app.use('/api/cats', auth, cats); app.use(require('../mw').err); };"#,
            ),
            (
                "mw.js",
                r#"module.exports = (q, s, n) => n(); module.exports.err = (e, q, s, n) => s.status(500).end();"#,
            ),
            (
                "routes/cats.js",
                r#"const express = require('express'); const router = express.Router(); const c = require('../ctl/cats'); router.get('/', c.list).post('/', [c.check, c.make]); router.use('/:catId/toys', require('./toys')); module.exports = router;"#,
            ),
            (
                "routes/toys.js",
                r#"const r = require('express').Router({ mergeParams: true }); r.put('/:t', (q, s) => s.json({})); module.exports = r;"#,
            ),
            (
                "ctl/cats.js",
                r#"exports.list = async (q, s) => s.json([]); exports.check = (q, s, n) => n(); exports.make = async (q, s) => s.status(201).json({});"#,
            ),
        ],
        &[
            "GET /api/cats",
            "POST /api/cats",
            "PUT /api/cats/{catId}/toys/{t}",
        ],
    );
}

#[test]
fn express_server_class_with_a_table() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"express":"4","typescript":"5"}}"#,
            ),
            (
                "src/index.ts",
                r#"import { Server } from './server'; new Server({ port: 1 }).start();"#,
            ),
            (
                "src/server.ts",
                r#"import express from 'express'; import { registerRoutes } from './reg'; export class Server { private app = express(); private router = express.Router(); constructor(private o: { port: number }) { this.config(); this.routes(); } private config() { this.app.use(express.json()); } private routes() { registerRoutes(this.router); this.app.use('/v1', this.router); } start() { this.app.listen(this.o.port); } }"#,
            ),
            (
                "src/reg.ts",
                r#"import { Router } from 'express'; import { glob } from 'glob'; import { x } from './x'; const defs = [{ method: 'get', path: '/a', handler: x }, { method: 'post', path: '/b', handler: x }] as const; export function registerRoutes(router: Router) { for (const { method, path, handler } of defs) router[method](path, handler); defs.map((d) => router[d.method as 'get'](d.path + '/more', d.handler)); }"#,
            ),
            (
                "src/x.ts",
                r#"import { Request, Response } from 'express'; export const x = (q: Request, s: Response) => { s.send('x'); };"#,
            ),
        ],
        &[
            "GET /v1/a",
            "GET /v1/a/more",
            "POST /v1/b",
            "POST /v1/b/more",
        ],
    );
}

#[test]
fn express_folders_of_route_files() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"express":"4","typescript":"5"}}"#,
            ),
            (
                "app.js",
                r#"const express = require('express'); const path = require('path'); const fs = require('fs'); const app = express(); const load = (dir, base = '') => { for (const f of fs.readdirSync(dir, { withFileTypes: true })) { const full = path.join(dir, f.name); if (f.isDirectory()) load(full, base + '/' + f.name); else if (f.name.endsWith('.js')) { const n = path.parse(f.name).name; app.use(base + (n === 'index' ? '' : '/' + n), require(full)); } } }; load(path.join(__dirname, 'api')); app.listen(1);"#,
            ),
            (
                "api/index.js",
                r#"const r = require('express').Router(); r.get('/', (q, s) => s.end()); module.exports = r;"#,
            ),
            (
                "api/v1/cats.js",
                r#"const r = require('express').Router(); r.get('/', (q, s) => s.end()); module.exports = r;"#,
            ),
        ],
        &["GET /", "GET /v1/cats"],
    );
}

#[test]
fn express_routers_at_several_paths_and_a_404_for_the_rest() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"express":"4","typescript":"5"}}"#,
            ),
            (
                "app.js",
                r#"import express from 'express'; import { createServer } from 'http'; import { Router } from 'express'; const app = express(); const api = Router(); const h = (q, s) => s.json({}); api.get('/x', h); app.use('/api', cors(), limiter, api); app.use(['/p', '/q'], api); const admin = express(); admin.get('/s', h); app.use('/admin', admin); app.get('/health', (_, s) => s.send('ok')); app.all('*', (q, s) => s.status(404).end()); createServer(app).listen(1);"#,
            ),
        ],
        &[
            "GET /admin/s",
            "GET /api/x",
            "GET /health",
            "GET /p/x",
            "GET /q/x",
        ],
    );
}

#[test]
fn express_page_for_every_other_address() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"express":"4","typescript":"5"}}"#,
            ),
            (
                "a.js",
                r#"const app=require('express')(); app.get('*',(q,s)=>s.sendFile('index.html')); app.get('/z/:id',(q,s)=>{ if(q.params.id==='1') return s.json({}); s.status(404).end(); }); app.listen(1);"#,
            ),
        ],
        &["GET /z/{id}", "GET /{wildcard}"],
    );
}

#[test]
fn koa_routers_of_a_folder_in_a_loop() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"koa":"2","@koa/router":"12"}}"#,
            ),
            (
                "app.js",
                r#"const Koa=require('koa'); const app=new Koa(); const routes=require('./routes'); for (const r of routes) { app.use(r.routes()).use(r.allowedMethods()); } app.use(async (ctx)=>{ ctx.status=404; }); app.listen(1);"#,
            ),
            (
                "routes/index.js",
                r#"const fs=require('fs'); const path=require('path'); module.exports = fs.readdirSync(__dirname).filter(f=>f!=='index.js').map(f=>require(path.join(__dirname,f)));"#,
            ),
            (
                "routes/a.js",
                r#"const Router=require('@koa/router'); const router=new Router({prefix:'/a'}); router.get('/', async ctx=>{ctx.body=[];}).del('/:id', async ctx=>{ctx.status=204;}); module.exports=router;"#,
            ),
        ],
        &["DELETE /a/{id}", "GET /a"],
    );
}

#[test]
fn fastify_plugins_loaded_in_several_ways() {
    check(
        &[
            ("package.json", r#"{"dependencies":{"fastify":"4"}}"#),
            (
                "src/server.ts",
                r#"import { build } from './app'; const start = async () => { const app = await build({ logger: true }); await app.listen({ port: 1 }); }; start();"#,
            ),
            (
                "src/app.ts",
                r#"import Fastify from 'fastify'; import { userRoutes } from './user'; export async function build(opts = {}) { const app = Fastify(opts); app.register(import('./dyn')); await app.register(userRoutes, { prefix: '/api/users' }); app.register(async (i) => { i.get('/in', async () => 1); i.setNotFoundHandler(() => {}); }, { prefix: '/n' }); app.route({ method: ['PUT', 'PATCH'], url: '/m', handler: async () => 1 }); return app; }"#,
            ),
            (
                "src/user.ts",
                r#"import { FastifyInstance, FastifyPluginAsync } from 'fastify'; export const userRoutes: FastifyPluginAsync = async (f: FastifyInstance) => { f.get('/', async () => []); f.withTypeProvider<any>().post('/:id', { schema: {} }, async () => 1); };"#,
            ),
            (
                "src/dyn.ts",
                r#"export default async (f) => { f.get('/dyn', async () => 1); };"#,
            ),
        ],
        &[
            "GET /api/users",
            "GET /dyn",
            "GET /n/in",
            "PATCH /m",
            "POST /api/users/{id}",
            "PUT /m",
        ],
    );
}

#[test]
fn hapi_plugins_with_a_prefix_and_lists() {
    check(
        &[
            ("package.json", r#"{"dependencies":{"@hapi/hapi":"21"}}"#),
            (
                "server.js",
                r#"const Hapi=require('@hapi/hapi'); const init=async()=>{ const server=Hapi.server({port:1}); await server.register([{plugin:require('./p'),routes:{prefix:'/p'}},{plugin:{name:'q',register:(s)=>{ s.route({method:'GET',path:'/q',handler:()=>1}); }}}]); server.route(require('./r')); server.route([].concat(...['x','y'].map(n=>[{method:'GET',path:'/'+n,handler:()=>1}]))); await server.start(); }; init();"#,
            ),
            (
                "p.js",
                r#"exports.plugin={name:'p',register:async function(server,o){ server.route({method:['GET','POST'],path:'/',handler:()=>1}); }};"#,
            ),
            (
                "r.js",
                r#"module.exports=[{method:'DELETE',path:'/r/{id?}',options:{handler:()=>1}},{method:'*',path:'/{any*}',handler:(r,h)=>h.response('no').code(404)}];"#,
            ),
        ],
        &[
            "DELETE /r",
            "DELETE /r/{id}",
            "GET /p",
            "GET /q",
            "GET /x",
            "GET /y",
            "POST /p",
        ],
    );
}

#[test]
fn elysia_plugins_groups_and_guards() {
    check(
        &[
            ("package.json", r#"{"dependencies":{"elysia":"1"}}"#),
            (
                "src/index.ts",
                r#"import { Elysia, t } from 'elysia'; import { users } from './users'; const app = new Elysia({ prefix: '/api' }).use(users).group('/g', (a) => a.get('/x', () => 1).guard({ body: t.Object({}) }, (b) => b.post('/y', () => 1))).ws('/ws', {}).listen(1); export type App = typeof app;"#,
            ),
            (
                "src/users/index.ts",
                r#"import { Elysia } from 'elysia'; const base = new Elysia({ name: 'b' }).derive(() => ({})); export const users = new Elysia({ prefix: '/users' }).use(base).get('/', () => []).put('/:id', () => 1).resolve(() => ({})).delete('/:id', () => 1);"#,
            ),
        ],
        &[
            "DELETE /api/users/{id}",
            "GET /api/g/x",
            "GET /api/users/",
            "POST /api/g/y",
            "PUT /api/users/{id}",
        ],
    );
}

#[test]
fn hono_routers_at_paths_for_a_worker() {
    check(
        &[
            ("package.json", r#"{"dependencies":{"hono":"4"}}"#),
            (
                "src/index.ts",
                r#"import { Hono } from 'hono'; import { cors } from 'hono/cors'; import api from './api'; type E = { Bindings: { K: string } }; const app = new Hono<E>(); app.use('/api/*', cors()); app.route('/api', api); app.notFound((c) => c.text('x', 404)); app.get('*', serveStatic({})); export default { port: 1, fetch: app.fetch };"#,
            ),
            (
                "src/api/index.ts",
                r#"import { Hono } from 'hono'; import a from './a'; const routes = new Hono().route('/a', a).get('/ping', (c) => c.text('')); export type R = typeof routes; export default routes;"#,
            ),
            (
                "src/api/a.ts",
                r#"import { Hono } from 'hono'; import { zValidator } from '@hono/zod-validator'; const f = new Hono(); f.post('/:id', zValidator('json', s), async (c) => c.json({})); f.on(['GET', 'HEAD'], '/', (c) => c.text('')); export default f;"#,
            ),
        ],
        &[
            "GET /api/a",
            "GET /api/ping",
            "GET /{wildcard}",
            "HEAD /api/a",
            "POST /api/a/{id}",
        ],
    );
}

#[test]
fn express_routers_found_with_glob() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"express":"4","typescript":"5"}}"#,
            ),
            (
                "app.js",
                r#"const express=require('express'); const path=require('path'); const fs=require('fs'); const app=express();
const glob=require('glob'); glob.sync('./routes/**/*.js').forEach(f=>app.use(require(path.resolve(f))));
app.listen(1);"#,
            ),
            (
                "routes/a.js",
                r#"const r=require('express').Router(); r.get('/a',(q,s)=>s.end()); module.exports=r;"#,
            ),
            (
                "routes/sub/b.js",
                r#"const r=require('express').Router(); r.get('/b',(q,s)=>s.end()); module.exports=r;"#,
            ),
        ],
        &["GET /a", "GET /b"],
    );
}

#[test]
fn express_routers_loaded_with_require_all() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"express":"4","typescript":"5"}}"#,
            ),
            (
                "app.js",
                r#"const express=require('express'); const path=require('path'); const fs=require('fs'); const app=express();
const all=require('require-all')(__dirname+'/routes'); app.use(all.a); app.use(all.sub.b);
app.listen(1);"#,
            ),
            (
                "routes/a.js",
                r#"const r=require('express').Router(); r.get('/a',(q,s)=>s.end()); module.exports=r;"#,
            ),
            (
                "routes/sub/b.js",
                r#"const r=require('express').Router(); r.get('/b',(q,s)=>s.end()); module.exports=r;"#,
            ),
        ],
        &["GET /a", "GET /b"],
    );
}

#[test]
fn express_routers_loaded_with_require_directory() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"express":"4","typescript":"5"}}"#,
            ),
            (
                "app.js",
                r#"const express=require('express'); const path=require('path'); const fs=require('fs'); const app=express();
const dir=require('require-directory')(module, './routes'); Object.keys(dir).forEach(k=>{ if(typeof dir[k]==='function') app.use(dir[k]); else Object.values(dir[k]).forEach(r=>app.use(r)); });
app.listen(1);"#,
            ),
            (
                "routes/a.js",
                r#"const r=require('express').Router(); r.get('/a',(q,s)=>s.end()); module.exports=r;"#,
            ),
            (
                "routes/sub/b.js",
                r#"const r=require('express').Router(); r.get('/b',(q,s)=>s.end()); module.exports=r;"#,
            ),
        ],
        &["GET /a", "GET /b"],
    );
}

#[test]
fn express_routers_found_by_a_walk() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"express":"4","typescript":"5"}}"#,
            ),
            (
                "app.js",
                r#"const express=require('express'); const path=require('path'); const fs=require('fs'); const app=express();
const walk=(d)=>fs.readdirSync(d).flatMap(f=>{ const p=path.join(d,f); return fs.statSync(p).isDirectory()?walk(p):[p]; }); for (const f of walk(path.resolve('./routes'))) { if (path.extname(f)==='.js') app.use(require(f)); }
app.listen(1);"#,
            ),
            (
                "routes/a.js",
                r#"const r=require('express').Router(); r.get('/a',(q,s)=>s.end()); module.exports=r;"#,
            ),
            (
                "routes/sub/b.js",
                r#"const r=require('express').Router(); r.get('/b',(q,s)=>s.end()); module.exports=r;"#,
            ),
        ],
        &["GET /a", "GET /b"],
    );
}

#[test]
fn express_routers_imported_later() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"express":"4","typescript":"5"}}"#,
            ),
            (
                "app.js",
                r#"const express=require('express'); const path=require('path'); const fs=require('fs'); const app=express();
(async()=>{ const files=await fs.promises.readdir(path.join(__dirname,'routes'),{recursive:true}); for (const f of files.filter(x=>x.endsWith('.js'))) { const m=await import(`./routes/${f}`); app.use(m.default); } })();
app.listen(1);"#,
            ),
            (
                "routes/a.js",
                r#"const r=require('express').Router(); r.get('/a',(q,s)=>s.end()); module.exports=r;"#,
            ),
            (
                "routes/sub/b.js",
                r#"const r=require('express').Router(); r.get('/b',(q,s)=>s.end()); module.exports=r;"#,
            ),
        ],
        &["GET /a", "GET /b"],
    );
}

#[test]
fn svelte_handlers_made_by_a_function() {
    check(
        &[
            (
                "package.json",
                r#"{"dependencies":{"@sveltejs/kit":"2","svelte":"5"}}"#,
            ),
            ("svelte.config.js", r#"export default { kit: {  } };"#),
            (
                "src/routes/api/x/+server.ts",
                r#"import { handler } from '$lib/server/h'; export const GET = handler(async () => ({})); export const POST = handler(async ({ request }) => ({}), { auth: true });"#,
            ),
            (
                "src/lib/server/h.ts",
                r#"import { json } from '@sveltejs/kit'; export const handler = (fn, o = {}) => async (event) => { try { return json(await fn(event)); } catch (e) { return json({ e: 1 }, { status: 500 }); } };"#,
            ),
            (
                "src/routes/api/y/+server.ts",
                r#"import { json } from '@sveltejs/kit'; async function get() { return json({}); } export { get as GET, get as HEAD };"#,
            ),
            (
                "src/routes/feed.xml/+server.js",
                r#"export async function GET() { return new Response(''); }"#,
            ),
            (
                "src/routes/api/p/[...path]/+server.ts",
                r#"const proxy = ({ request }) => fetch(request); export const GET = proxy, POST = proxy; export const prerender = false;"#,
            ),
        ],
        &[
            "GET /api/p/{path}",
            "GET /api/x",
            "GET /api/y",
            "GET /feed.xml",
            "HEAD /api/y",
            "POST /api/p/{path}",
            "POST /api/x",
        ],
    );
}
