using Asp.Versioning;
using Microsoft.AspNetCore.Authorization;
using Microsoft.AspNetCore.Mvc;

namespace Orchard.Controllers;

public abstract class ReadController<T> : ControllerBase
{
    [HttpGet]
    public IEnumerable<T> All() => [];

    [HttpGet("{id:long}")]
    public ActionResult<T> One(long id) => NotFound();
}

public record Order(long Id, string Customer);

[ApiController]
[ApiVersion("1.0")]
[ApiVersion("2.0")]
[Route("api/v{version:apiVersion}/orders")]
[Authorize]
public class OrdersController : ReadController<Order>
{
    [HttpGet("open"), AllowAnonymous]
    public IEnumerable<Order> Open() => [];

    [HttpPost, MapToApiVersion("2.0")]
    public Order Place(Order order) => order;
}
