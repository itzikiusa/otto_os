using System.Collections.Generic;
using System.Linq;
using System.Net;
using System.Net.Http;
using System.Threading.Tasks;
using System.Web.Http;
using System.Web.Http.Description;
using Archive.Models;

namespace Archive.Controllers;

/// <summary>Attribute routes below a prefix.</summary>
[RoutePrefix("v2/records")]
public class RecordsController : ApiController
{
    [HttpGet, Route("")]
    public IEnumerable<Record> List(int page = 1, [FromUri(Name = "q")] string text = null!) => new[] { Sample(page, text) };

    [HttpGet, Route("{id:int}", Name = "record")]
    [ResponseType(typeof(Record))]
    public IHttpActionResult Show(int id)
    {
        if (id == 0) return NotFound();
        return Ok(Sample(id, "ledger"));
    }

    [Token]
    [HttpPost, Route("")]
    public HttpResponseMessage Add([FromBody] Record record) => Request.CreateResponse(HttpStatusCode.Created, record);

    [Route("{id:int}")]
    public Record Put(int id, Record record) => record;

    [HttpPatch]
    [Route("{id}/name")]
    [Route("~/v2/rename/{id}")]
    public IHttpActionResult Rename(string id, [FromBody] Label label) => Ok(new { name = label.Name });

    [Token]
    [HttpDelete, Route("{id:int}")]
    public void Remove(int id)
    {
    }

    [HttpPost, Route("{id:int}/scan")]
    public async Task<IHttpActionResult> Scan(int id)
    {
        if (!Request.Content.IsMimeMultipartContent()) return StatusCode(HttpStatusCode.UnsupportedMediaType);
        var parts = await Request.Content.ReadAsMultipartAsync();
        var scan = parts.Contents.FirstOrDefault(p => p.Headers.ContentDisposition?.Name?.Trim('"') == "scan");
        if (scan == null) return BadRequest("scan missing");
        return Ok(new { size = (await scan.ReadAsByteArrayAsync()).Length });
    }

    [HttpGet, Route("{id}/pages/{*path}")]
    public string Page(string id, string path) => path;

    [HttpGet, Route("years/{year:int:min(1900)}/{month:range(1,12)?}")]
    public object Year(int year, int? month = null) => new { year };

    private static Record Sample(int id, string name) => new() { Id = id, Name = name ?? "any", Shelf = 4, Tags = new List<Tag> { new() { Label = "old", Weight = 1.5 } } };
}

public class Label
{
    public string Name { get; set; } = "";
}
