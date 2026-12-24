using System.Text.Json.Serialization;
using FastEndpoints;

namespace Cruise.Ships;

public record Ship(int Id, string Name, [property: JsonPropertyName("decksCount")] int Decks, List<Cabin> Cabins, string? Note = null);

public record Cabin(string No, double Price);

public class ListShipsRequest
{
    [QueryParam] public int Page { get; set; } = 1;
    [QueryParam] public string? Name { get; set; }
    [FromHeader("X-Trace-Id", IsRequired = false)] public string? Trace { get; set; }
}

public class ReplaceShipRequest
{
    public int Id { get; set; } // from the route
    public string Name { get; set; } = "";
    public int Decks { get; set; }
}

public class RenameRequest
{
    public int Id { get; set; }
    public string Name { get; set; } = "";
}

public class PhotoRequest
{
    public int Id { get; set; }
    public IFormFile Photo { get; set; } = null!;
}
