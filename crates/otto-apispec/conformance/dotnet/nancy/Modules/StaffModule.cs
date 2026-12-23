using Nancy;

namespace Orchard.Modules;

public class StaffModule : NancyModule
{
    public StaffModule() : base("staff")
    {
        Before += ctx =>
        {
            if (ctx.Request.Headers.Authorization == "Bearer letmein") return null;
            var response = new Response { StatusCode = HttpStatusCode.Unauthorized };
            return response.WithHeader("WWW-Authenticate", "Bearer");
        };
        Get("/rota", _ => HttpStatusCode.NoContent);
        Delete("/{name}", _ => HttpStatusCode.NoContent);
    }
}
