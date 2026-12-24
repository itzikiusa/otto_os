using System.Net;
using ServiceStack;

namespace Vineyard;

public class WineService : Service
{
    public object Get(FindWines request) =>
        new List<Wine> { Sample(request.Page ?? 1, (request.Name ?? "any") + Request!.GetHeader("X-Trace-Id")) };

    public object Get(GetWine request)
    {
        if (request.Id == 0) throw HttpError.NotFound("no such wine");
        return Sample(request.Id, "red");
    }

    [Token]
    public object Post(CreateWine request)
    {
        var wine = new Wine { Id = request.Id, Name = request.Name, Barrels = request.Barrels, Vines = request.Vines };
        return new HttpResult(wine, HttpStatusCode.Created);
    }

    public Wine Any(ChangeWine request) => new() { Id = request.Id, Name = request.Name ?? "", Barrels = request.Barrels, Vines = [new Vine { Kind = "x", Litres = 1.5 }] };

    [Token]
    public void Delete(DeleteWine request)
    {
    }

    private static Wine Sample(int id, string name) => new() { Id = id, Name = name, Barrels = 6, Vines = [new Vine { Kind = "merlot", Litres = 225.5 }] };

    public async Task<object> Post(UploadLabel request)
    {
        await Task.Yield();
        var file = Request!.Files.FirstOrDefault(f => f.Name == "label") ?? throw HttpError.BadRequest("label missing");
        return new Label { Size = file.ContentLength };
    }
}

public class CellarService : Service
{
    /// <summary>Its route has no verbs: the methods of the service decide.</summary>
    public object Get(Cellar request) => new { path = request.Path };

    public object Post(Cellar request) => new { path = request.Path };

    public Vine Any(Harvest request) => new() { Kind = "late", Litres = 9.5 };

    public void Any(Hook request)
    {
    }
}
