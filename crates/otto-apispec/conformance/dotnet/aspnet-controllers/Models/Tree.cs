using System.ComponentModel.DataAnnotations;
using System.Text.Json.Serialization;

namespace Orchard.Models;

[JsonConverter(typeof(JsonStringEnumConverter<Fruit>))]
public enum Fruit
{
    Apple,
    Pear,
    Plum,
}

/// <summary>A tree in the orchard.</summary>
public class Tree
{
    public Guid Id { get; set; }

    [Required, StringLength(60)]
    public string Name { get; set; } = "";

    public Fruit Fruit { get; set; }

    [Range(0, 400)]
    public double? HeightCm { get; set; }

    public DateOnly PlantedOn { get; set; }

    [JsonPropertyName("row_no")]
    public int Row { get; set; }

    public List<Harvest> Harvests { get; set; } = [];

    [JsonIgnore]
    public string? Secret { get; set; }
}

public record Harvest(DateTime At, decimal Kilos);

public record TreeDraft([Required] string Name, Fruit Fruit, int Row = 1);

public record Paged<T>(IReadOnlyList<T> Items, int Total);
