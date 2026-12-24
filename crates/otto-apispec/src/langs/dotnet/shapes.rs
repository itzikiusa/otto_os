//! Small programs with the shapes that public projects gave their routes.

use crate::langs::oo::testing::*;

#[test]
fn endpoints_added_by_every_class_with_a_method_of_a_name() {
    let api = dotnet(&[
        (
            "Program.cs",
            r#"
var app = WebApplication.CreateBuilder(args).Build();
app.UseAll();
app.Run();
"#,
        ),
        (
            "Setup.cs",
            r#"
namespace Kiln;
public static class Setup
{
    public static Type[] Parts { get; } = Assembly
        .GetExecutingAssembly()
        .GetTypes()
        .Where(t => t.IsClass && t.GetMethods(BindingFlags.Public | BindingFlags.Static).Any(m => m.Name == nameof(UseEndpoints)))
        .ToArray();

    public static void UseAll(this WebApplication app)
    {
        app.UseEndpoints();
    }

    private static void UseEndpoints(this WebApplication app)
    {
        foreach (var part in Parts)
        {
            foreach (var method in part.GetMethods(BindingFlags.Public | BindingFlags.Static).Where(m => m.Name == nameof(UseEndpoints)))
            {
                var p = method.GetParameters();
                if (p.Length == 1 && p[0].ParameterType == typeof(WebApplication))
                {
                    method.Invoke(null, new object?[] { app });
                }
            }
        }
    }
}
public class Glazes
{
    public const string Url = "/api/glazes";
    public static void UseEndpoints(WebApplication app)
    {
        app.MapGet(Url, () => "x");
    }
}
public class Clays
{
    public static void UseEndpoints(WebApplication app) => app.MapPost("/api/clays", (Clay clay) => clay);
}
public record Clay(string Name);
"#,
        ),
    ]);
    assert_eq!(api.lines(), ["GET /api/glazes", "POST /api/clays"]);
    assert!(api.needs().is_empty());
}

#[test]
fn the_template_of_a_generated_page() {
    let api = dotnet(&[
        (
            "Program.cs",
            r#"
var builder = WebApplication.CreateBuilder(args);
builder.Services.AddRazorPages();
var app = builder.Build();
app.MapRazorPages();
app.Run();
"#,
        ),
        (
            "Pages/Urls.cs",
            r#"
namespace Kiln.Pages;
public static class Urls { public const string Firing = "/firing/today"; }
"#,
        ),
        (
            "Pages/Today.cshtml",
            "@page\n@using Kiln.Pages\n@attribute [RazorCompiledItemMetadata(\"RouteTemplate\", Urls.Firing)]\n<p>x</p>\n",
        ),
        ("Pages/About.cshtml", "@page\n<p>x</p>\n"),
    ]);
    assert_eq!(api.lines(), ["GET /About", "GET /firing/today"]);
}

#[test]
fn a_base_path_from_the_settings() {
    let api = dotnet(&[
        (
            "Program.cs",
            r#"
var builder = WebApplication.CreateBuilder(args);
var app = builder.Build();
var group = app.MapGroup(builder.Configuration.GetValue<string>("Paths:Base"));
group.MapGet("/tiles", () => "x");
app.Run();
"#,
        ),
        ("appsettings.json", r#"{"Paths": {"Base": "/v3"}}"#),
    ]);
    assert_eq!(api.lines(), ["GET /v3/tiles"]);
}

#[test]
fn routes_kept_in_a_list_first() {
    let api = dotnet(&[(
        "Program.cs",
        r#"
var app = WebApplication.CreateBuilder(args).Build();
var routes = new List<(string, Delegate)>();
routes.Add(("/kilns", () => "x"));
routes.Add(("/pots", () => "y"));
foreach (var (path, handler) in routes)
{
    app.MapGet(path, handler);
}
var posts = new Dictionary<string, Delegate> { ["/bowls"] = () => "z" };
posts["/cups"] = () => "z";
foreach (var pair in posts)
{
    app.MapPost(pair.Key, pair.Value);
}
app.Run();
"#,
    )]);
    assert_eq!(
        api.lines(),
        ["GET /kilns", "GET /pots", "POST /bowls", "POST /cups"]
    );
}

#[test]
fn only_the_case_that_fits_is_taken() {
    let api = dotnet(&[(
        "Program.cs",
        r#"
var app = WebApplication.CreateBuilder(args).Build();
string Prefix(int version) => version switch { 1 => "/v1", 2 => "/v2", _ => "/next" };
app.MapGet(Prefix(2) + "/pots", () => "x");
app.MapGet(Prefix(9) + "/pots", () => "x");
app.Run();
"#,
    )]);
    assert_eq!(api.lines(), ["GET /next/pots", "GET /v2/pots"]);
}

#[test]
fn a_module_with_the_name_of_a_method() {
    let api = dotnet(&[
        (
            "Boats/Boats.csproj",
            r##"<Project Sdk="Microsoft.NET.Sdk.Web"><ItemGroup><PackageReference Include="Carter" Version="8.0.0" /></ItemGroup></Project>"##,
        ),
        (
            "Boats/Program.cs",
            r##"var builder = WebApplication.CreateBuilder(args);
builder.Services.AddCarter();
var app = builder.Build();
app.MapCarter();
app.Run();
"##,
        ),
        (
            "Boats/ListBoats.cs",
            r##"using Carter;
public class ListBoats : ICarterModule {
    public void AddRoutes(IEndpointRouteBuilder app) { app.MapGet("/boats", () => Results.Ok()); }
}
"##,
        ),
        (
            "Shop/Page.cs",
            r##"public interface IBoats { Task<string> ListBoats(); }
public class Page { private readonly IBoats boats;
    public async Task Load() { var x = await boats.ListBoats(); } }
"##,
        ),
    ]);
    assert_eq!(api.lines(), ["GET /boats",]);
}

#[test]
fn constructors_that_name_another() {
    let api = dotnet(&[(
        "src/A.cs",
        r##"
using Nancy;
public abstract class Base : NancyModule {
  protected Base() : this("/plain") { }
  protected Base(string at) : this(at, "v2") { }
  protected Base(string at, string version = "v1") : base("/" + version + at) { }
}
public class Boats : Base { public Boats() { Get("/a", x => "a"); } }
public class Kites : Base { public Kites() : base("/kites") { Get("/b", x => "b"); } }
public class Round : NancyModule { public Round() : this(1) { Get("/c", x => "c"); } public Round(int i) : this() { } }
"##,
    )]);
    assert_eq!(
        api.lines(),
        ["GET /c", "GET /v2/kites/b", "GET /v2/plain/a",]
    );
}

#[test]
fn a_module_path_from_its_type_parameter() {
    let api = dotnet(&[(
        "src/A.cs",
        r##"
using Nancy;
namespace Shop.Api.V1.Boats {
  public abstract class RestResource { public int Id { get; set; } public virtual string ResourceName => GetType().Name.ToLowerInvariant().Replace("resource", ""); }
  public class BoatResource : RestResource { public string Name { get; set; } }
  public abstract class ShopModule<TResource> : NancyModule where TResource : RestResource, new() {
    private static string BaseUrl() { var is1 = typeof(TResource).Namespace.Contains(".V1."); if (is1) { return "/api/v1/"; } return "/api/"; }
    protected ShopModule(string resource) : base(BaseUrl() + resource.Trim('/').ToLower()) { }
  }
  public class BoatLookupModule : ShopModule<BoatResource> {
    public BoatLookupModule() : base("/boat/lookup") { Get("/", x => "a"); Get("/all", x => "b"); }
  }
}
"##,
    )]);
    assert_eq!(
        api.lines(),
        ["GET /api/v1/boat/lookup", "GET /api/v1/boat/lookup/all",]
    );
}

#[test]
fn a_module_path_from_the_name_of_its_resource() {
    let api = dotnet(&[(
        "src/A.cs",
        r##"
using Nancy;
namespace Shop.Api.V1.Boats {
  public abstract class RestResource { public int Id { get; set; } public virtual string ResourceName => GetType().Name.ToLowerInvariant().Replace("resource", ""); }
  public class BoatResource : RestResource { public string Name { get; set; } }
  public abstract class ShopModule<TResource> : NancyModule where TResource : RestResource, new() {
    private static string Named() { return new TResource().ResourceName.Trim('/').ToLower(); }
 protected ShopModule() : this(Named()) { }
    protected ShopModule(string resource) : base("/api/" + resource.Trim('/')) { }
  }
  public class BoatLookupModule : ShopModule<BoatResource> {
    public BoatLookupModule() { Get("/", x => "a"); Get("/all", x => "b"); }
  }
}
"##,
    )]);
    assert_eq!(api.lines(), ["GET /api/boat", "GET /api/boat/all",]);
}

/// Without the path in front, a route is not listed at all.
#[test]
fn a_module_path_from_the_environment() {
    let api = dotnet(&[(
        "src/A.cs",
        r##"
using Nancy;
namespace Shop.Api.V1.Boats {
  public abstract class RestResource { public int Id { get; set; } public virtual string ResourceName => GetType().Name.ToLowerInvariant().Replace("resource", ""); }
  public class BoatResource : RestResource { public string Name { get; set; } }
  public abstract class ShopModule<TResource> : NancyModule where TResource : RestResource, new() {
    
    protected ShopModule(string resource) : base(System.Environment.GetEnvironmentVariable("X") + resource) { }
  }
  public class BoatLookupModule : ShopModule<BoatResource> {
    public BoatLookupModule() : base("/boat/lookup") { Get("/", x => "a"); Get("/all", x => "b"); }
  }
}
"##,
    )]);
    assert_eq!(api.lines(), Vec::<String>::new());
    assert!(!api.needs().is_empty());
}

/// A framework in use without any route found is said, never left out.
#[test]
fn a_framework_that_gives_nothing() {
    let programs: [&[(&str, &str)]; 6] = [
        &[(
            "src/A.cs",
            r##"using Microsoft.AspNetCore.Builder;
var b = WebApplication.CreateBuilder(args);
var app = b.Build();
app.MapOtherThings();
app.Run();"##,
        )],
        &[(
            "src/A.cs",
            r##"using Microsoft.AspNetCore.Builder;
var b = WebApplication.CreateBuilder(args);
b.Services.AddControllers();
var app = b.Build();
app.MapControllers();
app.Run();"##,
        )],
        &[(
            "src/A.cs",
            r##"using Nancy;
public class A : NancyModule { public A() { Other.Add(this); } }"##,
        )],
        &[(
            "src/A.cs",
            r##"using Carter;
using Microsoft.AspNetCore.Builder;
var b = WebApplication.CreateBuilder(args);
b.Services.AddCarter();
var app = b.Build();
app.MapCarter();
app.Run();"##,
        )],
        &[(
            "src/A.fs",
            r##"module A
open Microsoft.AspNetCore.Builder
open Giraffe
[<EntryPoint>]
let main args =
    let app = WebApplication.CreateBuilder(args).Build()
    app.UseGiraffe(Other.webApp)
    app.Run()
    0
"##,
        )],
        &[(
            "src/A.cs",
            r##"using FastEndpoints;
var b = WebApplication.CreateBuilder();
b.Services.AddFastEndpoints();
var app = b.Build();
app.UseFastEndpoints();
app.Run();"##,
        )],
    ];
    for program in programs {
        let api = dotnet(program);
        assert_eq!(
            (api.lines().len(), api.needs().len()),
            (0, 1),
            "{program:?}"
        );
    }
}

/// One found route is enough for the host, and a comment is no use of it.
#[test]
fn a_framework_that_gives_something() {
    let source = "using Microsoft.AspNetCore.Builder;\nvar app = WebApplication.CreateBuilder(args).Build();\napp.MapGet(\"/a\", () => 1);\n// app.UseFastEndpoints();\napp.Run();\n";
    let api = dotnet(&[("src/A.cs", source)]);
    assert_eq!(api.lines(), ["GET /a"]);
    assert_eq!(api.needs(), Vec::<String>::new());
}

/// The path before a group is not known: its routes are looked at by a person.
#[test]
fn a_group_below_a_path_that_is_not_known() {
    let programs: [&[(&str, &str)]; 2] = [
        &[(
            "src/A.cs",
            r##"using Carter;
public class M : CarterModule { public M(IConfiguration c) : base(c["P"]) { } public override void AddRoutes(IEndpointRouteBuilder app) { app.MapGet("/a", () => 1); } }
"##,
        )],
        &[(
            "src/A.cs",
            r##"using Microsoft.AspNetCore.Builder;
var app = WebApplication.CreateBuilder(args).Build();
app.MapGroup(app.Configuration["P"]).MapGet("/a", () => 1);
app.Run();
"##,
        )],
    ];
    for program in programs {
        let api = dotnet(program);
        assert_eq!(api.lines(), Vec::<String>::new(), "{program:?}");
        assert!(!api.needs().is_empty(), "{program:?}");
    }
}

/// The path before a whole application is part of the server's address.
#[test]
fn an_application_below_a_path_that_is_not_known() {
    let programs: [&[(&str, &str)]; 1] = [&[(
        "src/A.cs",
        r##"using FastEndpoints;
var b = WebApplication.CreateBuilder(args);
b.Services.AddFastEndpoints();
var app = b.Build();
app.UseFastEndpoints(c => c.Endpoints.RoutePrefix = app.Configuration["P"]);
app.Run();
public class E : EndpointWithoutRequest { public override void Configure() { Get("/a"); } }
"##,
    )]];
    for program in programs {
        let api = dotnet(program);
        assert_eq!(
            (api.lines().len(), api.needs().len()),
            (1, 1),
            "{program:?}"
        );
        assert!(!api.lines()[0].contains('$'), "{program:?}");
    }
}

/// An extension from a library may add routes; one of the program is followed.
#[test]
fn endpoints_added_by_a_library() {
    let library = dotnet(&[(
        "src/A.cs",
        r##"using Microsoft.AspNetCore.Builder;
var app = WebApplication.CreateBuilder(args).Build();
app.MapGet("/a", () => 1);
app.MapOtherThings();
app.Run();
"##,
    )]);
    assert_eq!(library.lines(), ["GET /a"]);
    assert_eq!(library.needs(), ["src/A.cs:4"]);
    let own = dotnet(&[(
        "src/A.cs",
        r##"using Microsoft.AspNetCore.Builder;
var app = WebApplication.CreateBuilder(args).Build();
app.MapGet("/a", () => 1);
app.MapOwn();
app.Run();
public static class Own { public static void MapOwn(this WebApplication app) { app.MapGet("/b", () => 1); } }
"##,
    )]);
    assert_eq!(own.lines(), ["GET /a", "GET /b"]);
    assert_eq!(own.needs(), Vec::<String>::new());
}
