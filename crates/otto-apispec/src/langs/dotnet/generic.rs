//! Routes of C# and F# frameworks without a reader of their own.

use super::http::{add_constrained, declared, describe, login, overlay, template};
use crate::langs::oo::eval::Vm;
use crate::langs::oo::generic::{self, Habits};
use crate::langs::oo::ir::Anno;
use crate::langs::oo::program::Scope;
use crate::langs::oo::routes::{Origin, Route, Web};

/// Frameworks that are read elsewhere. What they leave out is not a route.
const KNOWN: &[&str] = &[
    "Carter",
    "Falco",
    "FastEndpoints",
    "Giraffe",
    "Microsoft.AspNetCore",
    "Nancy",
    "Saturn",
    "ServiceStack",
    "Suave",
    "System.Web.Http",
    "System.Web.Mvc",
];

/// Libraries that send requests, or test the code that answers them.
const CLIENTS: &[&str] = &[
    "Flurl",
    "Microsoft.AspNetCore.Mvc.Testing",
    "Microsoft.VisualStudio.TestTools",
    "Moq",
    "NSubstitute",
    "NUnit",
    "Refit",
    "RestEase",
    "RestSharp",
    "WireMock",
    "Xunit",
];

const TAKEN: &[&str] = &[
    "Action",
    "Endpoint",
    "HttpDelete",
    "HttpGet",
    "HttpHead",
    "HttpOptions",
    "HttpPatch",
    "HttpPost",
    "HttpPut",
    "Route",
    "RoutePrefix",
    "Url",
];

const HABITS: Habits = Habits {
    known: KNOWN,
    clients: CLIENTS,
    taken: TAKEN,
    path: template,
    typed: add_constrained,
    state,
    extra: |_, _, _, _| false,
};

pub(crate) fn read(w: &mut Web<'_>, vm: &Vm<'_>) {
    let node = w.node("generic", Origin::Made);
    generic::read(w, vm, node, &HABITS);
}

/// What attributes of the platform say, whatever the framework is.
fn state(
    w: &Web<'_>,
    vm: &Vm<'_>,
    scope: &Scope,
    (own, class): (&[Anno], &[Anno]),
    route: &mut Route,
) {
    describe(vm, &mut route.op, own, class, scope);
    let stated = declared(w, vm, own, class, scope);
    if !stated.is_empty() {
        route.reading.replies.retain(|r| r.status.is_some());
        overlay(&mut route.reading.replies, stated);
    }
    if let Some(login) = login(vm, own, class, scope) {
        route.login = Some(login);
    }
}

#[cfg(test)]
mod tests {
    use crate::langs::oo::testing::*;

    #[test]
    fn attributes_and_calls_of_unlisted_frameworks() {
        let api = dotnet(&[(
            "Server.cs",
            r#"
using System;
using Harbor.Web;

namespace Pier;

public class Buoy { public int Id { get; set; } }

public class BuoyController : HarborController
{
    [Route(HttpVerbs.Get, "/buoys/{id:int}")]
    public Buoy One(int id) => new Buoy { Id = id };

    [Route(HttpVerbs.Post, "/buoys")]
    public Buoy Add([JsonBody] Buoy buoy) => buoy;
}

public static class Program
{
    public static void Main()
    {
        var server = new HarborServer()
            .WithWebApi("/api", m => m.WithController<BuoyController>())
            .WithAction("/health", HttpVerbs.Get, ctx => ctx.SendAsync("ok"));
        server.Routes.Add(HttpMethod.PUT, "/tide", SetTide);
        server.OnDelete("/tide", ctx => { });
        server.Get($"/moor/{Environment.MachineName}", ctx => { });
    }

    static void SetTide(IContext ctx) { }
}
"#,
        )]);
        assert_eq!(
            api.lines(),
            [
                "DELETE /tide",
                "GET /api/buoys/{id}",
                "GET /health",
                "POST /api/buoys",
                "PUT /tide",
            ]
        );
        let one = api.op("GET /api/buoys/{id}");
        assert_eq!(one.framework, "generic");
        assert_eq!(params(one), ["path id integer!"]);
        assert_eq!(statuses(one), ["200 application/json Buoy"]);
        assert_eq!(body(api.op("POST /api/buoys")), "application/json Buoy!");
        assert_eq!(api.needs().len(), 1);
    }

    #[test]
    fn functions_in_the_cloud() {
        let api = dotnet(&[(
            "Orders.cs",
            r#"
using Microsoft.AspNetCore.Http;
using Microsoft.AspNetCore.Mvc;
using Microsoft.Azure.WebJobs;

public class Order { public int Id { get; set; } }

public static class Orders
{
    [FunctionName("GetOrder")]
    public static IActionResult Get(
        [HttpTrigger(AuthorizationLevel.Anonymous, "get", Route = "orders/{id:int}")] HttpRequest req,
        int id)
    {
        return new OkObjectResult(new Order { Id = id });
    }

    [FunctionName("Ping")]
    public static IActionResult Ping(
        [HttpTrigger(AuthorizationLevel.Function, "post", Route = null)] HttpRequest req)
    {
        return new NoContentResult();
    }
}
"#,
        )]);
        assert_eq!(api.lines(), ["GET /api/orders/{id}", "POST /api/Ping"]);
        let get = api.op("GET /api/orders/{id}");
        assert_eq!(params(get), ["path id integer!"]);
        assert_eq!(statuses(get), ["200 application/json Order"]);
        assert_eq!(auth(get), "none");
        assert_eq!(auth(api.op("POST /api/Ping")), "header x-functions-key");
    }

    #[test]
    fn an_interface_of_a_client_is_not_a_route() {
        let api = dotnet(&[(
            "IGithub.cs",
            r#"
using Refit;
public interface IGithub { [Get("/users/{id}")] Task<string> User(string id); }
"#,
        )]);
        assert!(api.lines().is_empty());
    }
}
