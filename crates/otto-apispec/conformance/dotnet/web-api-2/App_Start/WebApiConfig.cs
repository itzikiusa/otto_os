using System.Net.Http.Headers;
using System.Web.Http;

namespace Archive;

public static class WebApiConfig
{
    public static void Register(HttpConfiguration config)
    {
        config.MapHttpAttributeRoutes();

        config.Routes.MapHttpRoute(
            name: "DefaultApi",
            routeTemplate: "api/{controller}/{id}",
            defaults: new { id = RouteParameter.Optional });

        config.Routes.MapHttpRoute("Actions", "rpc/{controller}/{action}");
    }
}
