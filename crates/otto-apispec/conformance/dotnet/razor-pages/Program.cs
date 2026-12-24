using Microsoft.AspNetCore.Authentication;
using Microsoft.AspNetCore.Mvc;
using Theatre;

var builder = WebApplication.CreateBuilder(args);
builder.Services.AddAuthentication("Token").AddScheme<AuthenticationSchemeOptions, TokenHandler>("Token", null);
builder.Services.AddAuthorization();
builder.Services.AddRazorPages(options =>
{
    options.Conventions.ConfigureFilter(new IgnoreAntiforgeryTokenAttribute());
    options.Conventions.AuthorizeFolder("/Staff");
    options.Conventions.AddPageRoute("/About", "company/{topic}");
});

var app = builder.Build();
app.UseAuthentication();
app.UseAuthorization();
app.MapRazorPages();
app.MapGet("/health", () => "ok");
app.Run();
