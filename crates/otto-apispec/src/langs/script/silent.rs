//! An empty result has to be explained: a project that uses a framework for
//! servers and gives no route at all gets a line that says so.

use std::collections::BTreeMap;

use super::dir_of;
use crate::NeedsLook;

/// How a file shows that it uses a framework: its name for people, and the
/// packages it imports then.
pub(crate) type Marks = &'static [(&'static str, &'static [&'static str])];

pub(crate) const JAVASCRIPT: Marks = &[
    ("Express", &["express"]),
    ("Fastify", &["fastify"]),
    ("Koa", &["koa", "@koa/router", "koa-router"]),
    ("Hono", &["hono", "@hono/zod-openapi"]),
    ("Hapi", &["@hapi/hapi", "hapi"]),
    ("Restify", &["restify"]),
    ("Elysia", &["elysia"]),
    ("NestJS", &["@nestjs/core"]),
    (
        "AdonisJS",
        &["@adonisjs/core/services/router", "@ioc:Adonis/Core/Route"],
    ),
    (
        "Feathers",
        &[
            "@feathersjs/feathers",
            "@feathersjs/express",
            "@feathersjs/koa",
        ],
    ),
    ("LoopBack", &["@loopback/rest", "loopback"]),
    ("Sails", &["sails"]),
    ("moleculer-web", &["moleculer-web"]),
    ("Strapi", &["@strapi/strapi"]),
    ("Polka", &["polka"]),
    ("itty-router", &["itty-router"]),
    ("tinyhttp", &["@tinyhttp/app"]),
    ("Ts.ED", &["@tsed/common", "@tsed/platform-http"]),
    ("Midway", &["@midwayjs/core", "@midwayjs/decorator"]),
    ("FoalTS", &["@foal/core"]),
    ("Marble.js", &["@marblejs/http", "@marblejs/core"]),
    ("hyper-express", &["hyper-express"]),
    ("uWebSockets.js", &["uWebSockets.js"]),
    ("Restana", &["restana"]),
    ("Egg", &["egg"]),
    ("h3", &["h3"]),
    ("tRPC", &["@trpc/server"]),
    (
        "TanStack Start",
        &[
            "@tanstack/react-start",
            "@tanstack/react-start/api",
            "@tanstack/react-start/server",
            "@tanstack/solid-start",
            "@tanstack/start/api",
        ],
    ),
    ("SolidStart", &["@solidjs/start/server"]),
    ("Astro", &["astro/config"]),
    ("Meteor", &["meteor/webapp"]),
];

pub(crate) const PYTHON: Marks = &[
    ("FastAPI", &["fastapi"]),
    ("Flask", &["flask"]),
    (
        "Starlette",
        &["starlette.applications", "starlette.routing"],
    ),
    ("aiohttp", &["aiohttp.web"]),
    ("Tornado", &["tornado.web"]),
    ("Sanic", &["sanic"]),
    ("Falcon", &["falcon"]),
    ("Bottle", &["bottle"]),
    ("Litestar", &["litestar", "starlite"]),
    ("Quart", &["quart"]),
    (
        "Django",
        &["django.urls", "django.conf.urls", "django.core.management"],
    ),
    ("Django REST framework", &["rest_framework.routers"]),
    ("Pyramid", &["pyramid.config"]),
    ("CherryPy", &["cherrypy"]),
    ("BlackSheep", &["blacksheep"]),
    ("Robyn", &["robyn"]),
    ("Masonite", &["masonite.routes"]),
    ("Hug", &["hug"]),
    ("web.py", &["web"]),
    ("Molten", &["molten"]),
    ("Emmett", &["emmett"]),
    ("Esmerald", &["esmerald"]),
    ("Nameko", &["nameko.web.handlers"]),
    ("http.server", &["http.server"]),
    ("Twisted", &["twisted.web"]),
    ("Klein", &["klein"]),
    ("webapp2", &["webapp2"]),
    ("Connexion", &["connexion"]),
    ("Eve", &["eve"]),
    ("APIFlask", &["apiflask"]),
];

/// Files that say where a project of its own starts.
const HOMES: &[&str] = &[
    "package.json",
    "deno.json",
    "pyproject.toml",
    "setup.py",
    "setup.cfg",
    "requirements.txt",
    "Pipfile",
    "manage.py",
];

/// The nearest folder above a file that is a project of its own.
fn home_of<'a>(paths: &std::collections::BTreeSet<String>, rel: &'a str) -> &'a str {
    let mut dir = dir_of(rel);
    loop {
        let start = if dir.is_empty() {
            String::new()
        } else {
            format!("{dir}/")
        };
        if dir.is_empty() || HOMES.iter().any(|h| paths.contains(&format!("{start}{h}"))) {
            return dir;
        }
        dir = dir_of(dir);
    }
}

fn is_test(rel: &str) -> bool {
    let rel = format!("/{}", rel.to_lowercase());
    [
        "/test",
        "test.",
        "spec.",
        "/example",
        "/docs/",
        "/doc/",
        "mock",
        "/fixture",
        "/benchmark",
    ]
    .iter()
    .any(|w| rel.contains(w))
}

/// The line on which a file imports one of the packages.
pub(crate) fn imported(text: &str, packages: &[&str], python: bool) -> Option<(u32, String)> {
    let position = text.lines().position(|line| {
        let line = line.trim();
        packages.iter().any(|package| {
            if python {
                let (parent, last) = package.rsplit_once('.').unwrap_or(("", package));
                let end = |rest: &str| !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_');
                line.strip_prefix("from ")
                    .and_then(|l| l.strip_prefix(package))
                    .is_some_and(end)
                    || line
                        .strip_prefix("import ")
                        .and_then(|l| l.strip_prefix(package))
                        .is_some_and(end)
                    || !parent.is_empty()
                        && line.starts_with(&format!("from {parent} import"))
                        && line.contains(last)
            } else {
                let named = line.contains(&format!("'{package}'"))
                    || line.contains(&format!("\"{package}\""));
                named
                    && !line.starts_with("import type")
                    && (line.contains("from")
                        || line.contains("require(")
                        || line.starts_with("import"))
            }
        })
    })?;
    let line = text
        .lines()
        .nth(position)
        .unwrap_or_default()
        .trim()
        .to_owned();
    Some((u32::try_from(position + 1).unwrap_or(1), line))
}

/// One line for every project and framework that gave nothing. `told` says
/// where routes and reasons were found.
pub(crate) fn silent(
    sources: &super::Sources,
    marks: Marks,
    python: bool,
    told: &[&str],
) -> Vec<NeedsLook> {
    let mut heard: Vec<&str> = told
        .iter()
        .map(|rel| home_of(&sources.paths, rel))
        .collect();
    heard.sort_unstable();
    heard.dedup();
    let mut found: BTreeMap<(&str, &str), NeedsLook> = BTreeMap::new();
    for (rel, text) in &sources.texts {
        let code = if python {
            rel.ends_with(".py")
        } else {
            ![".json", ".d.ts", ".yml", ".yaml"]
                .iter()
                .any(|end| rel.ends_with(end))
        };
        if !code || is_test(rel) {
            continue;
        }
        let home = home_of(&sources.paths, rel);
        if heard.binary_search(&home).is_ok() {
            continue;
        }
        for (name, packages) in marks {
            if found.contains_key(&(home, *name)) {
                continue;
            }
            if let Some((line, text)) = imported(text, packages, python) {
                let look = NeedsLook {
                    file: rel.clone(),
                    line,
                    text: text.chars().take(200).collect(),
                    reason: match home {
                        "" => format!("{name} is used here, but no route was found."),
                        _ => format!("{name} is used here, but no route was found in {home}."),
                    },
                };
                found.insert((home, name), look);
            }
        }
    }
    found.into_values().collect()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    fn told(files: &[(&str, &str)], python: bool, heard: &[&str]) -> Vec<String> {
        let texts: BTreeMap<String, String> = files
            .iter()
            .map(|(rel, text)| ((*rel).to_owned(), (*text).to_owned()))
            .collect();
        let paths: BTreeSet<String> = texts.keys().cloned().collect();
        let marks = if python { PYTHON } else { JAVASCRIPT };
        silent(
            &super::super::Sources { texts, paths },
            marks,
            python,
            heard,
        )
        .iter()
        .map(|n| format!("{}:{} {}", n.file, n.line, n.reason))
        .collect()
    }

    #[test]
    fn a_project_without_a_route_says_so() {
        let files = [
            ("shop/package.json", "{}"),
            ("shop/a.js", "// start\nconst express = require('express');"),
            ("yard/package.json", "{}"),
            ("yard/b.ts", "import Fastify from \"fastify\";"),
            ("yard/c.ts", "import type { Request } from 'express';"),
        ];
        assert_eq!(
            told(&files, false, &["yard/other.ts"]),
            ["shop/a.js:2 Express is used here, but no route was found in shop."]
        );
        assert_eq!(
            told(&files, false, &["shop/a.js"]),
            ["yard/b.ts:1 Fastify is used here, but no route was found in yard."]
        );
        let files = [
            (
                "app.py",
                "import os\nfrom aiohttp import web\nimport flask_login\n",
            ),
            ("tests/test_app.py", "import flask\n"),
        ];
        assert_eq!(
            told(&files, true, &[]),
            ["app.py:2 aiohttp is used here, but no route was found."]
        );
        assert!(told(&files, true, &["app.py"]).is_empty());
        let files = [("main.py", "from http.server import HTTPServer\n")];
        assert_eq!(
            told(&files, true, &[]),
            ["main.py:1 http.server is used here, but no route was found."]
        );
    }
}
