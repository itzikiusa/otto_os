using System.Security.Claims;
using System.Text.Encodings.Web;
using Greenhouse;
using Greenhouse.Endpoints;
using Microsoft.AspNetCore.Authentication;
using Microsoft.AspNetCore.Http.HttpResults;
using Microsoft.AspNetCore.Mvc;
using Microsoft.Extensions.Options;

var builder = WebApplication.CreateBuilder(args);
builder.Services.AddOpenApi();
builder.Services.AddAntiforgery();
builder.Services.AddAuthentication("Token").AddScheme<AuthenticationSchemeOptions, TokenHandler>("Token", null);
builder.Services.AddAuthorization();
builder.Services.AddSingleton<PlantStore>();

var app = builder.Build();
app.UseAuthentication();
app.UseAuthorization();
app.UseAntiforgery();
app.UseStaticFiles();

app.MapOpenApi();
app.MapGet("/", () => "greenhouse");
app.MapGet("/health", () => Results.Ok(new { status = "up" })).ExcludeFromDescription();
app.Map("/echo", (HttpRequest request) => request.Method);
app.MapMethods("/probe", ["HEAD", "OPTIONS"], () => Results.NoContent());
app.MapMethods("/cache", new[] { "PURGE" }, () => Results.NoContent());
app.MapGet("/files/{**path}", (string path) => path);
app.MapGet("/calendar/{year:int}/{month:int?}", (int year, int? month) => $"{year} {month}");
app.MapGet("/charts/{name}.{format?}", (string name, string? format) => $"{name} {format}");
app.MapGet("/old", () => Results.Redirect("/", permanent: true));

var api = app.MapGroup(Routes.Api);
api.MapGroup("/plants").MapPlants().WithTags("plants");
api.MapSeedEndpoints();

var admin = app.MapGroup("/admin").RequireAuthorization();
admin.MapPost("/reindex", () => TypedResults.Accepted("/admin/jobs/1"));
var jobs = admin.MapGroup("/jobs/{jobId:guid}");
jobs.MapGet("/", (Guid jobId) => jobId);
jobs.MapDelete("", (Guid jobId) => Results.NoContent());
admin.MapGet("/ping", () => "pong").AllowAnonymous();

foreach (var sensor in new[] { "heat", "light" })
{
    app.MapGet($"/sensors/{sensor}", () => sensor);
}

app.MapGet(builder.Configuration["FEED_PATH"] ?? "/feed.xml", () => Results.Content("<x/>", "application/xml"));
app.MapPost(Environment.GetEnvironmentVariable("APP_HOOK_PATH")!, () => Results.NoContent());
app.MapFallback(() => Results.NotFound());

app.Run();

public static class Routes
{
    public const string Api = "/api/v1";
}

sealed class TokenHandler(IOptionsMonitor<AuthenticationSchemeOptions> options, ILoggerFactory logger, UrlEncoder encoder)
    : AuthenticationHandler<AuthenticationSchemeOptions>(options, logger, encoder)
{
    protected override Task<AuthenticateResult> HandleAuthenticateAsync() =>
        Task.FromResult(Request.Headers.Authorization == "Bearer letmein"
            ? AuthenticateResult.Success(new AuthenticationTicket(new ClaimsPrincipal(new ClaimsIdentity([], Scheme.Name)), Scheme.Name))
            : AuthenticateResult.NoResult());
}
