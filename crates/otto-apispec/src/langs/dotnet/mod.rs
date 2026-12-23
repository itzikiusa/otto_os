//! C# and F#.
//!
//! Both are read into one program: an F# service may answer with C# types, and
//! ASP.NET Core serves the routes of either.

#[cfg(test)]
mod cases;
mod controllers;
mod falco;
mod fastendpoints;
mod fsharp;
mod generic;
mod giraffe;
mod http;
mod minimal;
mod naming;
mod nancy;
mod razor;
mod saturn;
mod servicestack;
mod suave;

use std::rc::Rc;

use crate::langs::oo::eval::Vm;
use crate::langs::oo::program::{texts, with_room, Input, Program};
use crate::langs::oo::routes::{run_setup, Dialect, Web};
use crate::langs::oo::values::Values;
use crate::langs::{Found, LanguageReader, RepoFiles};

const EXTENSIONS: &[&str] = &["cs", "fs"];

pub(crate) struct DotnetReader;

impl LanguageReader for DotnetReader {
    fn name(&self) -> &'static str {
        "C#, F#"
    }

    fn applies(&self, repo: &RepoFiles) -> bool {
        !repo.sources(&["cs", "fs", "cshtml"]).is_empty()
    }

    fn read(&self, repo: &RepoFiles) -> Found {
        let mut input = Input::gather(repo, EXTENSIONS);
        let pages = texts(repo, &["cshtml"]);
        input.sources.extend(razor::inline_code(&pages));
        with_room(|| read(input, &pages)).unwrap_or_else(|| Found {
            truncated: true,
            notes: vec!["The code could not be followed to its end.".to_owned()],
            ..Found::default()
        })
    }
}

fn read(input: Input, pages: &[(String, String)]) -> Found {
    let prog = Program::load(input.sources, input.config);
    let services = Rc::new(http::services(&prog));
    let vm = Vm::new(&prog);
    // The F# frameworks come before the plain endpoints they build on.
    let dialects: Vec<Rc<dyn Dialect>> = vec![
        Rc::new(Values),
        Rc::new(http::Http),
        Rc::new(fastendpoints::Fast),
        Rc::new(nancy::Nancy),
        Rc::new(saturn::Saturn),
        Rc::new(giraffe::Giraffe),
        Rc::new(falco::Falco),
        Rc::new(suave::Suave),
        Rc::new(minimal::Minimal {
            services: Rc::clone(&services),
        }),
    ];
    let mut web = Web::new(&prog, dialects);
    web.schemas.names.set(Some(naming::naming(&prog)));
    let w = &mut web;
    run_setup(w, &vm);
    minimal::place_modules(w);
    controllers::read(w, &vm, &services);
    razor::read(w, &vm, pages, &services);
    fastendpoints::read(w, &vm);
    servicestack::read(w, &vm);
    fsharp::leftovers(w);
    generic::read(w, &vm);
    if vm.exhausted() {
        w.found.truncated = true;
    }
    web.finish()
}

#[cfg(test)]
mod tests {
    use crate::langs::oo::testing::*;

    #[test]
    fn fsharp_controllers_and_shared_types() {
        let api = dotnet(&[
            (
                "Shared/Boat.cs",
                "namespace Shared;\npublic class Boat { public int Id { get; set; } }\n",
            ),
            (
                "Web/BoatsController.fs",
                r#"namespace Web.Controllers

open Microsoft.AspNetCore.Mvc
open Shared

[<ApiController>]
[<Route("api/[controller]")>]
type BoatsController () =
    inherit ControllerBase()

    [<HttpGet("{id:int}")>]
    member this.One(id: int) : ActionResult<Boat> =
        if id = 0 then this.NotFound() :> _
        else ActionResult<Boat>(Boat(Id = id))

    [<HttpPost>]
    member _.Add([<FromBody>] boat: Boat) = boat
"#,
            ),
        ]);
        assert_eq!(api.lines(), ["GET /api/Boats/{id}", "POST /api/Boats"]);
        let one = api.op("GET /api/Boats/{id}");
        assert_eq!(params(one), ["path id integer!"]);
        assert_eq!(
            statuses(one),
            [
                "200 application/json Boat",
                "200 text/plain Boat",
                "200 text/json Boat",
                "404 application/problem+json object"
            ]
        );
        assert_eq!(
            body(api.op("POST /api/Boats")),
            "application/json Boat | text/json Boat | application/*+json Boat!"
        );
    }
}
