using System.Runtime.Serialization;
using ServiceStack;

namespace Vineyard;

[Route("/wines", "GET")]
[Route("/wines/named/{Name}", "GET")]
public class FindWines : IGet, IReturn<List<Wine>>
{
    public string? Name { get; set; }
    public int? Page { get; set; }
}

[Route("/wines/{Id}", "GET")]
public class GetWine : IGet, IReturn<Wine>
{
    public int Id { get; set; }
}

[Route("/wines", "POST")]
public class CreateWine : IPost, IReturn<Wine>
{
    public int Id { get; set; }
    public string Name { get; set; } = "";
    public int Barrels { get; set; }
    public List<Vine> Vines { get; set; } = [];
}

[Route("/wines/{Id}", "PUT PATCH")]
public class ChangeWine : IReturn<Wine>
{
    public int Id { get; set; }
    public string? Name { get; set; }
    public int Barrels { get; set; }
}

[Route("/wines/{Id}", "DELETE")]
public class DeleteWine : IDelete, IReturnVoid
{
    public int Id { get; set; }
}

[Route("/wines/{Id}/label", "POST")]
public class UploadLabel : IPost, IReturn<Label>
{
    public int Id { get; set; }
}

[Route("/cellar/{Path*}")]
public class Cellar : IReturn<string>
{
    public string? Path { get; set; }
}

public class Harvest : IReturn<Vine>
{
    public int Year { get; set; }
}

public class Hook : IReturnVoid;

[DataContract]
public class Wine
{
    [DataMember(Name = "id")] public int Id { get; set; }
    [DataMember(Name = "name")] public string Name { get; set; } = "";
    [DataMember(Name = "barrel_count")] public int Barrels { get; set; }
    [DataMember(Name = "vines")] public List<Vine> Vines { get; set; } = [];
}

public class Vine
{
    public string Kind { get; set; } = "";
    public double Litres { get; set; }
}

public class Label
{
    public long Size { get; set; }
}
