using FastEndpoints;
using Microsoft.AspNetCore.Authorization;

namespace Cruise.Harbour;

public sealed class HarbourGroup : Group
{
    public HarbourGroup() => Configure("harbour", ep => ep.AllowAnonymous());
}

public sealed class DocksGroup : SubGroup<HarbourGroup>
{
    public DocksGroup() => Configure("docks", ep => { });
}

public class GetHarbour : EndpointWithoutRequest<string[]>
{
    public override void Configure()
    {
        Get("");
        Group<HarbourGroup>();
    }

    public override async Task HandleAsync(CancellationToken ct) => await Send.OkAsync(["north", "south"], ct);
}

public class GetDock : EndpointWithoutRequest
{
    public override void Configure()
    {
        Get("/{dock}/{side?}");
        Group<DocksGroup>();
    }

    public override async Task HandleAsync(CancellationToken ct) => await Send.OkAsync(new { dock = Route<string>("dock") }, ct);
}

/// <summary>Several verbs and several routes.</summary>
public class Beacon : EndpointWithoutRequest
{
    public override void Configure()
    {
        Verbs(Http.GET, Http.POST);
        Routes("/beacon", "/light");
        AllowAnonymous();
    }

    public override async Task HandleAsync(CancellationToken ct) => await Send.NoContentAsync(ct);
}

public class Probe : EndpointWithoutRequest
{
    public override void Configure()
    {
        Head("/probe");
        RoutePrefixOverride("");
        AllowAnonymous();
    }

    public override async Task HandleAsync(CancellationToken ct) => await Send.NoContentAsync(ct);
}

/// <summary>Attributes instead of Configure().</summary>
[HttpGet("/tides/{**day}"), AllowAnonymous]
public class Tides : EndpointWithoutRequest<string>
{
    public override async Task HandleAsync(CancellationToken ct) => await Send.StringAsync(Route<string>("day")!, cancellation: ct);
}

[HttpDelete("/tides/{day}")]
public class ClearTides : EndpointWithoutRequest
{
    public override async Task HandleAsync(CancellationToken ct) => await Send.NoContentAsync(ct);
}

public class Hook : EndpointWithoutRequest
{
    public override void Configure()
    {
        Post(Environment.GetEnvironmentVariable("APP_HOOK_PATH")!);
        AllowAnonymous();
    }

    public override async Task HandleAsync(CancellationToken ct) => await Send.NoContentAsync(ct);
}
