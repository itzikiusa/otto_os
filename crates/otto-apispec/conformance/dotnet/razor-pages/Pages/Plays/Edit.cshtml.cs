using Microsoft.AspNetCore.Mvc;
using Microsoft.AspNetCore.Mvc.RazorPages;

namespace Theatre.Pages.Plays;

public record Play(int Id, string Title);

public class EditModel : PageModel
{
    public int Id { get; private set; }

    public async Task<IActionResult> OnGetAsync(int id)
    {
        await Task.Yield();
        if (id == 0) return NotFound();
        Id = id;
        return Page();
    }

    public IActionResult OnPost(int id, [FromForm] string title) => new JsonResult(new Play(id, title));

    public IActionResult OnPostArchive(int id) => new NoContentResult();

    public IActionResult OnGetSummary(int id) => new JsonResult(new Play(id, "Hamlet"));

    public IActionResult OnDelete(int id) => new NoContentResult();
}
