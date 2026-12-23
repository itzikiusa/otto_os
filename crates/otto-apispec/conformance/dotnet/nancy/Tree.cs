namespace Orchard;

public class Tree
{
    public int Id { get; set; }
    public string Name { get; set; } = "";
    public int RowNo { get; set; }
    public List<Crop> Crops { get; set; } = [];
}

public class Crop
{
    public string Kind { get; set; } = "";
    public double Kilos { get; set; }
}
