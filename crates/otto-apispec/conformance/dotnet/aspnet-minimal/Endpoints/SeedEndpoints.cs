namespace Greenhouse.Endpoints;

internal static class SeedEndpoints
{
    private const string Seeds = "/seeds";

    internal static IEndpointRouteBuilder MapSeedEndpoints(this IEndpointRouteBuilder routes)
    {
        routes.MapGet(Seeds, () => new List<string>());
        routes.MapGet($"{Seeds}/{{code}}", (string code) => code);
        routes.MapPost(Seeds + "/{code}/sow", (string code, int? count) => Results.Accepted()).WithMetadata(new TagsAttribute("seeds"));
        return routes;
    }
}
