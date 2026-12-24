using Microsoft.AspNetCore.Mvc;

namespace Orchard.Controllers;

/// <summary>Reached through the conventional route only.</summary>
public class HomeController : Controller
{
    public IActionResult Index() => Content("orchard");

    [HttpPost]
    public IActionResult Subscribe(string email) => RedirectToAction(nameof(Index));

    [ActionName("about-us")]
    public IActionResult About() => Content("about");
}
