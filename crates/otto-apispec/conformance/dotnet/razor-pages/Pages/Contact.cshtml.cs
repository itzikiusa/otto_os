using Microsoft.AspNetCore.Mvc;
using Microsoft.AspNetCore.Mvc.RazorPages;

namespace Theatre.Pages;

public class ContactModel : PageModel
{
    [BindProperty]
    public Letter Message { get; set; } = new();

    public void OnGet()
    {
    }

    public IActionResult OnPost() => ModelState.IsValid ? RedirectToPage("/Index") : BadRequest();

    public class Letter
    {
        public string Name { get; set; } = "";
        public int Seats { get; set; }
    }
}
