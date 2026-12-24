using Microsoft.AspNetCore.Mvc;
using Microsoft.AspNetCore.Mvc.RazorPages;

namespace Theatre.Pages;

public class AboutModel : PageModel
{
    public string? Topic { get; private set; }

    public void OnGet(string? topic) => Topic = topic;
}
