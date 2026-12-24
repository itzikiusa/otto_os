using Microsoft.AspNetCore.Mvc;
using Microsoft.AspNetCore.Mvc.RazorPages;

namespace Theatre.Pages.Plays;

public class IndexModel : PageModel
{
    [BindProperty(SupportsGet = true)]
    public string? Title { get; set; }

    public new int Page { get; private set; }

    public void OnGet(int page = 1) => Page = page;
}
