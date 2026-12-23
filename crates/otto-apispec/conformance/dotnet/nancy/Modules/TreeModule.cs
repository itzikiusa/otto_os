using Nancy;
using Nancy.ModelBinding;

namespace Orchard.Modules;

public class TreeModule : NancyModule
{
    public TreeModule() : base("/trees")
    {
        Get("/", _ =>
        {
            string name = Request.Query["name"];
            int page = Request.Query.page.HasValue ? (int)Request.Query.page : 1;
            var trace = Request.Headers["X-Trace-Id"].FirstOrDefault();
            return Response.AsJson(new[] { Sample(page, name + trace) });
        });
        Get("/{id:int}", p => (int)p.id == 0 ? (object)HttpStatusCode.NotFound : Response.AsJson(Sample((int)p.id, "plum")));
        Post("/", _ =>
        {
            var tree = this.Bind<Tree>();
            return Response.AsJson(tree, HttpStatusCode.Created);
        });
        Put("/{id:int}", async (p, ct) =>
        {
            await Task.Yield();
            return Response.AsJson(this.Bind<Tree>());
        });
        Patch("/{id}/name", _ => Response.AsJson(new { name = (string)Request.Form.name }));
        Delete("/{id}", _ => HttpStatusCode.NoContent);
        Post("/{id}/photo", _ =>
        {
            var photo = Request.Files.FirstOrDefault(f => f.Key == "photo");
            return photo is null ? HttpStatusCode.BadRequest : Response.AsText(photo.Name);
        });
    }

    private static Tree Sample(int id, string name) => new() { Id = id, Name = name, RowNo = 3, Crops = [new Crop { Kind = "plum", Kilos = 12.5 }] };
}
