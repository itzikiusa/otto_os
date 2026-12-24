using Carter;

namespace Trails.Features;

/// <summary>Only the interface, without a base class.</summary>
public class MiscModule : ICarterModule
{
    public void AddRoutes(IEndpointRouteBuilder app)
    {
        app.MapGet("/maps/{**file}", (string file) => file);
        app.MapMethods("/probe", ["HEAD", "OPTIONS"], () => Results.NoContent());
        app.Map("/any", () => Results.NoContent());
        foreach (var season in new[] { "summer", "winter" })
        {
            app.MapGet($"/seasons/{season}", () => season);
        }
        app.MapPost(Environment.GetEnvironmentVariable("APP_HOOK_PATH")!, () => Results.NoContent());
    }
}
