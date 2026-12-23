using Microsoft.AspNetCore.Mvc;

namespace Orchard.Areas.Shop.Controllers;

[Area("Shop")]
public class BoardController : Controller
{
    public IActionResult Index(int? id) => Content($"board {id}");
}
