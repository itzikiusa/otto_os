using Microsoft.AspNetCore.Authorization;
using Microsoft.AspNetCore.Mvc.RazorPages;

namespace Theatre.Areas.Shop.Pages;

[Authorize]
public class TicketsModel : PageModel
{
    public string? Seat { get; private set; }

    public void OnGet(string? seat) => Seat = seat;
}
