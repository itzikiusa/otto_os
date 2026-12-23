using System.ComponentModel;
using System.ComponentModel.DataAnnotations;

namespace Greenhouse;

public enum Light { Shade, Half, Sun }

public record Plant(int Id, string Name, Light Light, string[] Tags, Pot? Pot);

public record Pot(double Litres, string? Colour);

public class PlantInput
{
    [Required, MaxLength(80), Description("Common name")]
    public required string Name { get; init; }
    public Light Light { get; init; } = Light.Half;
    public Pot? Pot { get; init; }
}

public sealed class PlantStore
{
    public Plant? Find(int id) => id == 0 ? null : new Plant(id, "fern", Light.Shade, [], null);
}
