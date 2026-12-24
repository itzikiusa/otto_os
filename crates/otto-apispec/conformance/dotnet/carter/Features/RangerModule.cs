using Carter;

namespace Trails.Features;

/// <summary>The whole module needs a login.</summary>
public class RangerModule : CarterModule
{
    public RangerModule() : base("rangers")
    {
        RequireAuthorization();
    }

    public override void AddRoutes(IEndpointRouteBuilder app)
    {
        app.MapGet("rota", () => new[] { "Ann" });
        var huts = app.MapGroup("/huts/{hut}");
        huts.MapGet("/keys/{no?}", (string hut, int? no) => new { hut, no = no ?? 1 });
    }
}
