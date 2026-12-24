using Microsoft.AspNetCore.Http.HttpResults;
using Microsoft.AspNetCore.Mvc;

namespace Greenhouse.Endpoints;

public static class PlantEndpoints
{
    public static RouteGroupBuilder MapPlants(this RouteGroupBuilder group)
    {
        group.MapGet("/", List);
        group.MapGet("/{id:int}", Get).WithName("GetPlant").WithSummary("One plant");
        group.MapPost("/", Create).RequireAuthorization().ProducesValidationProblem();
        group.MapPut("/{id:int}", (int id, PlantInput input, PlantStore store) => store.Find(id) is { } p ? Results.Ok(p) : Results.NotFound())
            .Produces<Plant>()
            .Produces(StatusCodes.Status404NotFound);
        group.MapPatch("/{id:int}/pot", async Task<Results<Ok<Pot>, BadRequest<string>>> (int id, [FromBody] Pot pot) =>
        {
            await Task.Yield();
            return pot.Litres > 0 ? TypedResults.Ok(pot) : TypedResults.BadRequest("litres");
        });
        group.MapDelete("/{id:int}", (int id) => TypedResults.NoContent()).RequireAuthorization();
        group.MapPost("/{id:int}/photo", (int id, IFormFile photo, [FromForm] string caption) => TypedResults.Created($"/photos/{photo.Name}", caption)).DisableAntiforgery();
        return group;
    }

    private static Ok<Plant[]> List([AsParameters] ListQuery query, [FromHeader(Name = "X-Trace-Id")] string? trace) => TypedResults.Ok(Array.Empty<Plant>());

    private static Results<Ok<Plant>, NotFound> Get(int id, PlantStore store) =>
        store.Find(id) is { } plant ? TypedResults.Ok(plant) : TypedResults.NotFound();

    private static Created<Plant> Create(PlantInput input) =>
        TypedResults.Created("/api/v1/plants/1", new Plant(1, input.Name, input.Light, [], input.Pot));
}

public record struct ListQuery(int? Page, [FromQuery(Name = "per-page")] int? PerPage, Light[]? Light);
