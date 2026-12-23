using System.Collections.Generic;
using Newtonsoft.Json;

namespace Archive.Models;

public class Record
{
    public int Id { get; set; }
    public string Name { get; set; } = "";
    [JsonProperty("shelf_no")] public int Shelf { get; set; }
    public List<Tag> Tags { get; set; } = new();
}

public class Tag
{
    public string Label { get; set; } = "";
    public double Weight { get; set; }
}
