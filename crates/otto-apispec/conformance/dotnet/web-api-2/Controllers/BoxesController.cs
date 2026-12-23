using System.Collections.Generic;
using System.Web.Http;

namespace Archive.Controllers;

/// <summary>Only the conventional route: the method names give the verbs.</summary>
public class BoxesController : ApiController
{
    public IEnumerable<string> Get() => new[] { "a", "b" };

    public string Get(int id) => "box";

    public void Post([FromBody] string label)
    {
    }

    public void PutBox(int id, [FromBody] string label)
    {
    }

    public void Delete(int id)
    {
    }

    [NonAction]
    public string GetNothing() => "";
}
