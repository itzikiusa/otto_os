using System.Net;
using System.Net.Http;
using System.Net.Http.Headers;
using System.Web.Http;
using System.Web.Http.Controllers;

namespace Archive.Controllers;

public class TokenAttribute : AuthorizeAttribute
{
    protected override bool IsAuthorized(HttpActionContext context) =>
        context.Request.Headers.Authorization is { Scheme: "Bearer", Parameter: "letmein" };

    protected override void HandleUnauthorizedRequest(HttpActionContext context)
    {
        context.Response = context.Request.CreateResponse(HttpStatusCode.Unauthorized);
        context.Response.Headers.WwwAuthenticate.Add(new AuthenticationHeaderValue("Bearer"));
    }
}
