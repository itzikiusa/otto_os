//! Small programs, each with one habit that was once read wrongly. The lines
//! below them say everything that must be found.

use crate::langs::oo::testing::*;

/// Names in the prefix of a group are parameters of the path.
#[test]
fn values_in_the_path_of_a_group() {
    let api = dotnet(&[(
        "Program.cs",
        r#"using Microsoft.AspNetCore.Mvc;
var app = WebApplication.CreateBuilder(args).Build();
var plots = app.MapGroup("/farms/{farmId}");
plots.MapGet("/plots/{no:int}", (int farmId, int no) => Results.Ok(no));
app.MapMethods("/cache", new[] { "PURGE" }, () => Results.NoContent());
app.MapGet("/maps/{id:int}.{format?}", (int id) => Results.Ok(id));
app.MapGet("/moved", () => Results.Redirect("/new", permanent: true, preserveMethod: true));
app.MapGet("/left", () => Results.Redirect("/new"));
app.MapPost("/import", async (HttpRequest request) =>
{
    if (request.Headers["X-Mode"] is string mode && mode == "dry") return Results.Accepted();
    var form = await request.ReadFormAsync();
    var sheet = form.Files.GetFile("sheet");
    return sheet is null ? Results.BadRequest() : Results.NoContent();
});
app.Run();
"#,
    )]);
    assert_eq!(api.told(), ["GET /farms/{farmId}/plots/{no} (path farmId integer!, path no integer!) > 200 application/json integer", "GET /left () > 302", "GET /maps/{id} (path id integer!) > 200 application/json integer", "GET /maps/{id}.{format} (path id integer!) > 200 application/json integer", "GET /moved () > 308", "POST /import (header X-Mode string) < multipart/form-data object! > 202, 204, 400", "PURGE /cache () > 204"]);
}

/// Each of several conventional routes counts until an earlier one takes the path.
#[test]
fn several_conventional_routes() {
    let api = dotnet(&[
        (
            "Program.cs",
            r#"var app = WebApplication.CreateBuilder(args).Build();
app.MapControllerRoute("short", "go/{action}", new { controller = "Trips" });
app.MapControllerRoute("default", "{controller}/{action}/{id?}");
"#,
        ),
        (
            "TripsController.cs",
            r#"using Microsoft.AspNetCore.Mvc;
public class TripsController : Controller
{
    public IActionResult Plan(int? id) => Content("x");
}
"#,
        ),
    ]);
    assert_eq!(
        api.told(),
        [
            "ANY /Trips/Plan (query id integer) > 200 text/plain string",
            "ANY /Trips/Plan/{id} (path id integer!) > 200 text/plain string",
            "ANY /go/Plan (query id integer) > 200 text/plain string"
        ]
    );
}

/// Forms are optional field by field; a stated media type holds for errors as well.
#[test]
fn overloads_and_forms_of_a_controller() {
    let api = dotnet(&[(
        "BinsController.cs",
        r#"using Microsoft.AspNetCore.Mvc;
namespace Yard;
public record Bin(int Id, string Colour);

[ApiController]
[Route("bins")]
[Produces("application/xml")]
public class BinsController : ControllerBase
{
    [HttpGet("{id}")]
    [ProducesResponseType(StatusCodes.Status404NotFound)]
    public ActionResult<Bin> One(int id) => id == 0 ? NotFound() : new Bin(id, "red");

    [HttpPost("{id}/scan")]
    public IActionResult Scan(int id, IFormFile picture, [FromForm] string? remark) => NoContent();

    [HttpPatch("{id}/colour")]
    [Consumes("application/x-www-form-urlencoded")]
    public IActionResult Paint(int id, [FromForm, BindRequired] string colour) => NoContent();
}
"#,
    )]);
    assert_eq!(api.told(), ["GET /bins/{id} (path id integer!) > 200 application/xml Bin, 404 application/xml object", "PATCH /bins/{id}/colour (path id integer!) < application/x-www-form-urlencoded object! > 204", "POST /bins/{id}/scan (path id integer!) < multipart/form-data object! > 204"]);
}

/// The version is asked for where the settings say, unless the path has it.
#[test]
fn versions_of_a_controller() {
    let api = dotnet(&[
        (
            "Program.cs",
            r#"var builder = WebApplication.CreateBuilder(args);
builder.Services.AddControllers();
builder.Services.AddApiVersioning(o =>
{
    o.ReportApiVersions = true;
    o.ApiVersionReader = new HeaderApiVersionReader("X-Version");
}).AddMvc();
var app = builder.Build();
app.MapControllers();
"#,
        ),
        (
            "Controllers.cs",
            r#"using Asp.Versioning;
using Microsoft.AspNetCore.Mvc;
[ApiController, ApiVersion("1.0"), Route("tides")]
public class TidesController : ControllerBase
{
    [HttpDelete] public IActionResult Drop() => NoContent();
}
[ApiController, ApiVersion("2.0"), Route("v{version:apiVersion}/moons")]
public class MoonsController : ControllerBase
{
    [HttpDelete] public IActionResult Drop() => NoContent();
}
[ApiController, ApiVersionNeutral, Route("alive")]
public class AliveController : ControllerBase
{
    [HttpGet] public IActionResult Get() => NoContent();
}
"#,
        ),
    ]);
    assert_eq!(
        api.told(),
        [
            "DELETE /tides (header X-Version string!) > 204",
            "DELETE /v{version}/moons () > 204",
            "GET /alive () > 204"
        ]
    );
}

/// `is { ... }` compares like `==`, and casts give types.
#[test]
fn patterns_name_the_login() {
    let api = dotnet(&[(
        "KeyAttribute.cs",
        r#"using System.Net;
using System.Net.Http;
using System.Web.Http;
using System.Web.Http.Controllers;
public class BadgeAttribute : AuthorizeAttribute
{
    protected override bool IsAuthorized(HttpActionContext context) =>
        context.Request.Headers.Authorization is { Scheme: "Basic", Parameter: not null };
}
public class GateController : ApiController
{
    [Badge, HttpPost, Route("gate/open")]
    public IHttpActionResult Open() => StatusCode(HttpStatusCode.NoContent);

    [HttpPost, Route("gate/log")]
    public async Task<IHttpActionResult> Log()
    {
        var parts = await Request.Content.ReadAsMultipartAsync();
        var log = parts.Contents.First(p => p.Headers.ContentDisposition.Name.Trim('"') == "log");
        return Ok();
    }
}
"#,
    )]);
    assert_eq!(
        api.told(),
        [
            "POST /gate/log () < multipart/form-data object > 200",
            "POST /gate/open () > 204, 401 [basic]"
        ]
    );
}

/// A module asks for a login in its constructor.
#[test]
fn a_carter_module_that_needs_a_login() {
    let api = dotnet(&[
        (
            "Module.cs",
            r#"using Carter;
public class KitesModule : CarterModule
{
    public KitesModule() : base("/kites") { RequireAuthorization(); }
    public override void AddRoutes(IEndpointRouteBuilder app)
    {
        app.MapDelete("/{id:int}", (int id) => Results.NoContent());
    }
}
"#,
        ),
        (
            "Program.cs",
            r#"var builder = WebApplication.CreateBuilder(args);
builder.Services.AddAuthentication().AddJwtBearer();
builder.Services.AddCarter();
var app = builder.Build();
app.MapCarter();
"#,
        ),
    ]);
    assert_eq!(
        api.told(),
        ["DELETE /kites/{id} (path id integer!) > 204 [bearer]"]
    );
}

/// Names follow the JSON settings; a path made at run time is reported at its line.
#[test]
fn fast_endpoints_name_their_fields() {
    let api = dotnet(&[(
        "Rides.cs",
        r#"using FastEndpoints;
public class FindRide { public string Town { get; set; } = ""; public int Page { get; set; } }
public class Ride { public int Id { get; set; } }
public class FindRides : Endpoint<FindRide, Ride>
{
    public override void Configure() { Get("/rides"); AllowAnonymous(); }
    public override Task HandleAsync(FindRide r, CancellationToken c) => Send.OkAsync(new Ride(), c);
}
public class RateRide { public int Stars { get; set; } }
public class RateRides : Endpoint<RateRide>
{
    public override void Configure()
    {
        Post("/rides/rate");
        AllowFormData(urlEncoded: true);
        AllowAnonymous();
    }
    public override Task HandleAsync(RateRide r, CancellationToken c) => Send.NoContentAsync(c);
}
public class HookRides : EndpointWithoutRequest
{
    public override void Configure()
    {
        AllowAnonymous();
        Post(Environment.GetEnvironmentVariable("RIDE_HOOK")!);
    }
    public override Task HandleAsync(CancellationToken c) => Send.NoContentAsync(c);
}
"#,
    )]);
    assert_eq!(
        api.told(),
        [
            "GET /rides (query page integer, query town string) > 200 application/json Ride",
            "POST /rides/rate () < application/x-www-form-urlencoded object! > 204",
            "look Rides.cs:25"
        ]
    );
}

/// Text is plain, files come by the name of their field, and a bare 404 gets a page.
#[test]
fn nancy_text_files_and_pages() {
    let api = dotnet(&[(
        "Mod.cs",
        r#"using Nancy;
public class ShelfModule : NancyModule
{
    public ShelfModule() : base("/shelf")
    {
        Get("/{name}", p => (string)p.name);
        Get("/count", _ => { int from = (int)Request.Query.from; return HttpStatusCode.NotFound; });
        Post("/label", _ =>
        {
            var file = Request.Files.FirstOrDefault(f => f.Key == "label");
            return file is null ? HttpStatusCode.BadRequest : HttpStatusCode.Created;
        });
    }
}
"#,
    )]);
    assert_eq!(api.told(), ["GET /shelf/count (query from integer) > 404 text/html string, 404 application/json object", "GET /shelf/{name} (path name string!) > 200 text/plain string", "POST /shelf/label () < multipart/form-data object > 201, 400"]);
}

/// Handlers written in the page, and fields of a bound object.
#[test]
fn code_inside_razor_pages() {
    let api = dotnet(&[
        (
            "Pages/Ask.cshtml",
            r#"@page "/ask/{topic}"
@using Microsoft.AspNetCore.Mvc
@functions {
    public class Question { public string Text { get; set; } = ""; public int Stars { get; set; } }

    [BindProperty]
    public Question Asked { get; set; } = new();

    public void OnGet(string topic) { }
    public IActionResult OnPost(string topic) => new NoContentResult();
}
<p>Ask</p>
"#,
        ),
        (
            "Program.cs",
            r#"var app = WebApplication.CreateBuilder(args).Build();
app.MapRazorPages();
"#,
        ),
    ]);
    assert_eq!(api.told(), ["GET /ask/{topic} (path topic string!) > 200 text/html string", "POST /ask/{topic} (path topic string!) < application/x-www-form-urlencoded object > 204"]);
}

/// An endpoint without a method has a single one; filters of the program are logins.
#[test]
fn service_stack_endpoints_and_filters() {
    let api = dotnet(&[
        (
            "Services.cs",
            r#"using ServiceStack;
using ServiceStack.Web;
public class PassAttribute : RequestFilterAttribute
{
    public override void Execute(IRequest req, IResponse res, object dto)
    {
        if (req.GetHeader("Authorization") == "Bearer x") return;
        res.StatusCode = 401;
        res.EndRequest();
    }
}
[Route("/pots")]
public class FindPots : IReturn<Pot> { public int MaxSize { get; set; } }
[Route("/pots/{Id}", "DELETE")]
public class DropPot : IReturnVoid { public int Id { get; set; } }
[Route("/pots/{Id}/photo", "POST")]
public class PotPhoto : IReturnVoid { public int Id { get; set; } }
public class PotHook : IReturnVoid { }
public class Pot { public int Size { get; set; } }
public class PotService : Service
{
    public object Get(FindPots request) => new Pot();
    public object Post(FindPots request) => new Pot();
    [Pass] public void Delete(DropPot request) { }
    public void Post(PotPhoto request) { var f = Request.Files.FirstOrDefault(x => x.Name == "photo"); }
    public void Post(PotHook request) { }
}
public class AppHost : AppHostBase
{
    public AppHost() : base("pots", typeof(PotService).Assembly) { }
    public override void Configure() { Routes.Add<PotHook>(Environment.GetEnvironmentVariable("POT_HOOK"), "POST"); }
}
"#,
        ),
        (
            "Program.cs",
            r#"var app = WebApplication.CreateBuilder(args).Build();
app.UseServiceStack(new AppHost(), options => { options.MapEndpoints(); });
app.Run();
"#,
        ),
    ]);
    assert_eq!(
        api.told(),
        [
            "DELETE /pots/{Id} (path Id integer!) > 204, 401 [bearer]",
            "GET /pots (query maxSize integer) > 200 application/json Pot",
            "POST /pots/{Id}/photo (path Id integer!) < multipart/form-data object > 204",
            "look Services.cs:31"
        ]
    );
}

/// A handler that answers in two ways, a login by a test, and uploads.
#[test]
fn giraffe_and_falco_values() {
    let api = dotnet(&[(
        "Program.fs",
        r#"module Program
open Microsoft.AspNetCore.Http
open Microsoft.AspNetCore.Builder
open Giraffe

let isKnown (ctx: HttpContext) = ctx.Request.Headers["X-Pass"].ToString() = "y"
let turnAway : HttpHandler = setStatusCode 401 >=> text "no"
let find (id: int) : HttpHandler =
    if id = 0 then RequestErrors.NOT_FOUND "none" else text "one"

let app : HttpHandler =
    choose [
        GET >=> routef "/hens/%i" find
        DELETE >=> route "/hens" >=> authorizeRequest isKnown turnAway >=> setStatusCode 204
    ]

let configure (builder: IApplicationBuilder) = builder.UseGiraffe app

[<EntryPoint>]
let main _ =
    Host.CreateDefaultBuilder()
        .ConfigureWebHostDefaults(fun web -> web.Configure(Action<IApplicationBuilder> configure) |> ignore)
        .Build()
        .Run()
    0
"#,
    )]);
    assert_eq!(api.told(), ["DELETE /hens (header X-Pass string) > 204, 401 text/plain string [unknown]", "GET /hens/{id} (path id integer!) > 200 text/plain string, 404 application/json string"]);
}

/// A form of Falco gives files by their name.
#[test]
fn falco_uploads() {
    let api = dotnet(&[(
        "Program.fs",
        r#"module Program
open Falco
open Falco.Routing
open Microsoft.AspNetCore.Builder

let save : HttpHandler = fun ctx ->
    task {
        let! form = Request.getForm ctx
        match form.TryGetFile "scan" with
        | Some _ -> return! Response.withStatusCode 201 >> Response.ofPlainText "ok" <| ctx
        | None -> return! Response.withStatusCode 400 >> Response.ofEmpty <| ctx
    }

let wapp = WebApplication.Create()
wapp.UseFalco([ post "/scans" save ]) |> ignore
wapp.Run()
"#,
    )]);
    assert_eq!(
        api.told(),
        ["POST /scans () < multipart/form-data object! > 201 text/plain string, 400"]
    );
}

/// Web API 2 finds an action only when every argument without a default is there.
#[test]
fn web_api_2_needs_its_arguments() {
    let api = dotnet(&[
        (
            "App_Start/WebApiConfig.cs",
            r#"using System.Web.Http;
public static class WebApiConfig
{
    public static void Register(HttpConfiguration config)
    {
        config.MapHttpAttributeRoutes();
        config.Routes.MapHttpRoute("Calls", "call/{controller}/{action}");
    }
}
"#,
        ),
        (
            "Controllers/KilnsController.cs",
            r#"using System.Web.Http;
public class KilnsController : ApiController
{
    [HttpDelete]
    public void Cool(int kiln, string reason = null) { }

    [HttpGet, Route("kilns/hot")]
    public int Hot(int? above, [FromUri] string glaze) => 1;
}
"#,
        ),
    ]);
    assert_eq!(api.told(), ["DELETE /call/Kilns/Cool (query kiln integer!, query reason string) > 204", "GET /kilns/hot (query above integer!, query glaze string!) > 200 application/json integer"]);
}

/// Without `[ApiController]`, simple arguments of a POST are looked for in the form.
#[test]
fn a_plain_controller_reads_forms() {
    let api = dotnet(&[
        (
            "Program.cs",
            r#"var app = WebApplication.CreateBuilder(args).Build();
app.MapControllerRoute("default", "{controller=Home}/{action=Index}");
"#,
        ),
        (
            "Controllers/GuildController.cs",
            r#"using Microsoft.AspNetCore.Mvc;
public class GuildController : Controller
{
    [HttpPost]
    public IActionResult Join(string mail, int age) => Redirect("/");

    [HttpGet]
    public IActionResult Find(string mail) => NoContent();
}
[ApiController, Route("desks")]
public class DesksController : ControllerBase
{
    [HttpPost]
    public IActionResult Book(int seat) => ValidationProblem();
}
"#,
        ),
    ]);
    assert_eq!(
        api.told(),
        [
            "GET /Guild/Find (query mail string) > 204",
            "POST /Guild/Join () < application/x-www-form-urlencoded object > 302",
            "POST /desks (query seat integer) > 400 application/problem+json object"
        ]
    );
}
