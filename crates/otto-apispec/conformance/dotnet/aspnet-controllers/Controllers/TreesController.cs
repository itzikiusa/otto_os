using Microsoft.AspNetCore.Authorization;
using Microsoft.AspNetCore.Mvc;
using Orchard.Models;

namespace Orchard.Controllers;

[ApiController]
[Route("api/[controller]")]
[Produces("application/json")]
public class TreesController : ControllerBase
{
    [HttpGet]
    public ActionResult<Paged<Tree>> List([FromQuery] Fruit? fruit, [FromQuery(Name = "per-page")] int perPage = 20, [FromHeader(Name = "X-Trace-Id")] string? trace = null)
        => new Paged<Tree>([], 0);

    [HttpGet("{id:guid}", Name = "GetTree")]
    [ProducesResponseType<Tree>(StatusCodes.Status200OK)]
    [ProducesResponseType(StatusCodes.Status404NotFound)]
    public ActionResult<Tree> Get(Guid id) => NotFound();

    [HttpPost]
    [Authorize]
    [ProducesResponseType<Tree>(201)]
    [ProducesResponseType<ValidationProblemDetails>(400)]
    public IActionResult Create([FromBody] TreeDraft draft)
        => CreatedAtRoute("GetTree", new { id = Guid.Empty }, new Tree { Name = draft.Name });

    [HttpPut("{id}")]
    public async Task<IActionResult> Replace(Guid id, Tree tree)
    {
        await Task.CompletedTask;
        return Ok(tree);
    }

    [HttpDelete("{id}"), Authorize(Policy = "growers")]
    public IActionResult Delete(Guid id) => NoContent();

    [HttpPatch("{id}/row")]
    public IActionResult Move(Guid id, [FromForm] int row) => Accepted();

    [HttpPost("{id}/photo")]
    [Consumes("multipart/form-data")]
    public IActionResult Photo(Guid id, IFormFile photo, [FromForm] string? caption) => StatusCode(201);

    [HttpGet("search"), HttpGet("find")]
    public IEnumerable<Tree> Search([FromQuery] TreeFilter filter) => [];

    [HttpHead("{id}")]
    public IActionResult Exists(Guid id) => Ok();

    [HttpOptions]
    public IActionResult Allowed() => NoContent();

    [AcceptVerbs("GET", "POST", Route = "count/{fruit?}")]
    public int Count(string? fruit) => 0;

    [HttpGet("files/{**path}")]
    public string Files(string path) => path;

    [HttpGet("~/tree-of-the-day")]
    public Tree Daily() => new();

    [HttpGet("/status/{code:int:min(100)}")]
    public IActionResult Status(int code) => StatusCode(200);

    [NonAction]
    public void Helper()
    {
    }
}

public class TreeFilter
{
    public string? Text { get; set; }
    public int? MinRow { get; set; }
}
