using Microsoft.AspNetCore.Mvc;

namespace Orchard.Controllers;

public static class Paths
{
    public const string Root = "care";
    public const string Pruning = Root + "/pruning";
}

[Route("[controller]/[action]")]
[Route(Paths.Root)]
public class TreeCareController : Controller
{
    [HttpGet]
    public IActionResult NextVisit() => Json(new { inDays = 3 });

    [HttpPost(Paths.Pruning)]
    public IActionResult Prune() => Accepted();
}
