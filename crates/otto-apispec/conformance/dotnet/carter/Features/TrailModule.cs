using Carter;
using Microsoft.AspNetCore.Http.HttpResults;
using Microsoft.AspNetCore.Mvc;

namespace Trails.Features;

public class TrailModule() : CarterModule("/trails")
{
    private const string One = "/{id:int}";

    public override void AddRoutes(IEndpointRouteBuilder app)
    {
        app.MapGet("/", (int? page, string? name, [FromHeader(Name = "X-Trace-Id")] string? trace) => new[] { Sample(page ?? 1, name + trace) });
        app.MapPost("/", (Trail trail) => Results.Created($"/api/trails/{trail.Id}", trail)).RequireAuthorization();
        app.MapGet(One, Show);
        app.MapPut(One, (int id, Trail trail) => TypedResults.Ok(trail));
        app.MapPatch(One + "/name", ([FromForm] string name) => new { name }).DisableAntiforgery();
        app.MapDelete(One, (int id) => Results.NoContent()).RequireAuthorization();
        app.MapPost(One + "/photo", (IFormFile photo) => new { size = photo.Length }).DisableAntiforgery();
    }

    private static Results<Ok<Trail>, NotFound> Show(int id) => id == 0 ? TypedResults.NotFound() : TypedResults.Ok(Sample(id, "ridge"));

    private static Trail Sample(int id, string name) => new(id, name, 3, [new Leg("hut", 4.5)], "steep");
}
