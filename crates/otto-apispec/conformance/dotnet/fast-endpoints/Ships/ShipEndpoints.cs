using FastEndpoints;

namespace Cruise.Ships;

public class ListShips : Endpoint<ListShipsRequest, List<Ship>>
{
    public override void Configure()
    {
        Get("/ships");
        AllowAnonymous();
    }

    public override async Task HandleAsync(ListShipsRequest r, CancellationToken ct) => await Send.OkAsync([Fleet.Sample(r.Page, r.Name + r.Trace)], ct);
}

public class GetShip : EndpointWithoutRequest<Ship>
{
    public override void Configure()
    {
        Get("/ships/{id:int}");
        AllowAnonymous();
    }

    public override async Task HandleAsync(CancellationToken ct)
    {
        var id = Route<int>("id");
        if (id == 0) await Send.NotFoundAsync(ct);
        else await Send.OkAsync(Fleet.Sample(id, "Freya"), ct);
    }
}

public class AddShip : Endpoint<Ship, Ship>
{
    public override void Configure() => Post("ships");

    public override async Task HandleAsync(Ship ship, CancellationToken ct) => await Send.ResponseAsync(ship, 201, ct);
}

public class ReplaceShip : Endpoint<ReplaceShipRequest, ReplaceShipRequest>
{
    public override void Configure()
    {
        Put("/ships/{Id}");
        AllowAnonymous();
    }

    public override Task HandleAsync(ReplaceShipRequest r, CancellationToken ct)
    {
        Response = r;
        return Task.CompletedTask;
    }
}

public class RenameShip : Endpoint<RenameRequest>
{
    public override void Configure()
    {
        Patch("/ships/{id}/name");
        AllowFormData(urlEncoded: true);
        AllowAnonymous();
    }

    public override async Task HandleAsync(RenameRequest r, CancellationToken ct) => await Send.OkAsync(new { name = r.Name }, ct);
}

public class DeleteShip : EndpointWithoutRequest
{
    public override void Configure()
    {
        Delete("/ships/{id}");
        Version(2);
    }

    public override async Task HandleAsync(CancellationToken ct) => await Send.NoContentAsync(ct);
}

public class PhotoShip : Endpoint<PhotoRequest>
{
    public override void Configure()
    {
        Post("/ships/{id}/photo");
        AllowFileUploads();
        AllowAnonymous();
    }

    public override async Task HandleAsync(PhotoRequest r, CancellationToken ct) => await Send.OkAsync(new { size = r.Photo.Length }, ct);
}

static class Fleet
{
    public static Ship Sample(int id, string? name) => new(id, name ?? "", 9, [new Cabin("a1", 99.5)], "calm");
}
