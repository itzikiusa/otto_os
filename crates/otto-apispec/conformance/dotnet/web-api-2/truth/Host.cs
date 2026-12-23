// For run.sh: stands in for IIS. Hands every request to the Web API server and writes its ApiExplorer list.
using System.Net.Http;
using System.Web.Http;
using Archive;

var config = new HttpConfiguration { IncludeErrorDetailPolicy = IncludeErrorDetailPolicy.Never };
WebApiConfig.Register(config);
var server = new HttpMessageInvoker(new HttpServer(config));
config.EnsureInitialized();
File.WriteAllLines("extra.tsv", config.Services.GetApiExplorer().ApiDescriptions.Select(d => $"{d.HttpMethod}\t/{Path(d)}\t"));

// The list leaves out that a segment is optional, or the rest of the path; the route itself knows.
static string Path(System.Web.Http.Description.ApiDescription d)
{
    var path = d.RelativePath;
    if (d.Route.RouteTemplate.Contains("{controller}")) return path;
    foreach (var (name, value) in d.Route.Defaults)
        if (value == RouteParameter.Optional) path = path.Replace($"{{{name}}}", $"{{{name}?}}");
    foreach (System.Text.RegularExpressions.Match rest in System.Text.RegularExpressions.Regex.Matches(d.Route.RouteTemplate, @"\{\*(\w+)\}"))
        path = path.Replace($"{{{rest.Groups[1].Value}}}", $"{{{rest.Groups[1].Value}...}}");
    return path;
}

var app = WebApplication.CreateBuilder(args).Build();
app.Run(async context =>
{
    var request = new HttpRequestMessage(new HttpMethod(context.Request.Method), $"http://{context.Request.Host}{context.Request.Path.ToUriComponent()}{context.Request.QueryString}");
    var body = new MemoryStream();
    await context.Request.Body.CopyToAsync(body);
    body.Position = 0;
    request.Content = new StreamContent(body);
    foreach (var (name, values) in context.Request.Headers)
        if (!request.Headers.TryAddWithoutValidation(name, values.ToArray())) request.Content.Headers.TryAddWithoutValidation(name, values.ToArray());
    using var response = await server.SendAsync(request, context.RequestAborted);
    context.Response.StatusCode = (int)response.StatusCode;
    foreach (var (name, values) in response.Headers) context.Response.Headers[name] = values.ToArray();
    if (response.Content is null) return;
    foreach (var (name, values) in response.Content.Headers) if (name != "Content-Length") context.Response.Headers[name] = values.ToArray();
    if (context.Response.StatusCode != 204) await context.Response.Body.WriteAsync(await response.Content.ReadAsByteArrayAsync());
});
app.Run();
