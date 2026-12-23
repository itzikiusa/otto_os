using System.Text.Json.Serialization;

namespace Trails;

public record Trail(int Id, string Name, [property: JsonPropertyName("stop_no")] int Stops, List<Leg> Legs, string? Note = null);

public record Leg(string To, double Km);
