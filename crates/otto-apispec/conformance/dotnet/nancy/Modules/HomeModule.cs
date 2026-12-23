using Nancy;

namespace Orchard.Modules;

public sealed class HomeModule : NancyModule
{
    private const string Weather = "/weather";

    public HomeModule()
    {
        Get("/", _ => "orchard");
        Get(Weather + "/{day}/{hour?}", p => (string)p.day);
        Get("/files/{path*}", p => (string)p.path);
        Get(@"/years/(?<year>[\d]{4})", p => (string)p.year);
        Options("/probe", _ => HttpStatusCode.NoContent);
        foreach (var gate in new[] { "north", "south" })
        {
            Get($"/gates/{gate}", _ => HttpStatusCode.NoContent);
        }
        Post(Environment.GetEnvironmentVariable("APP_HOOK_PATH"), _ => HttpStatusCode.NoContent);
    }
}
