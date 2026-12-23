using System.Net;
using System.Net.Http;
using System.Web.Http;

namespace Archive.Controllers;

public class DeskController : ApiController
{
    [HttpPost, ActionName("ring-bell")]
    public HttpResponseMessage Ring() => Request.CreateResponse(HttpStatusCode.NoContent);

    [AcceptVerbs("GET", "HEAD")]
    [Route("desk/status")]
    public HttpResponseMessage Status() => Request.CreateResponse(HttpStatusCode.NoContent);

    [AcceptVerbs("OPTIONS")]
    [Route("desk/status")]
    public HttpResponseMessage Options() => Request.CreateResponse(HttpStatusCode.NoContent);
}
