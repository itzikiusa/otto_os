// Copied into the throwaway build of a project by run.sh; the project itself does not know about it.
// Once the application has started it writes ASP.NET Core's own endpoint list and calls every route.
using System.Diagnostics;
using Microsoft.AspNetCore.Hosting.Server;
using Microsoft.AspNetCore.Hosting.Server.Features;
using Microsoft.AspNetCore.Http.Metadata;
using Microsoft.AspNetCore.Mvc.RazorPages;
using Microsoft.AspNetCore.Mvc.RazorPages.Infrastructure;
using Microsoft.AspNetCore.Routing;

[assembly: Microsoft.AspNetCore.Hosting.HostingStartup(typeof(TruthTool.TruthStartup))]

namespace TruthTool;

public sealed class TruthStartup : Microsoft.AspNetCore.Hosting.IHostingStartup
{
    public void Configure(Microsoft.AspNetCore.Hosting.IWebHostBuilder builder) =>
        builder.ConfigureServices(services => services.AddHostedService<TruthWriter>());
}

public sealed class TruthWriter(IServiceProvider services, IHostApplicationLifetime life) : BackgroundService
{
    protected override async Task ExecuteAsync(CancellationToken stop)
    {
        var started = new TaskCompletionSource();
        life.ApplicationStarted.Register(() => started.SetResult());
        await started.Task;
        var code = 1;
        try
        {
            var address = services.GetRequiredService<IServer>().Features.Get<IServerAddressesFeature>()!.Addresses.First();
            var rows = new List<string>();
            foreach (var endpoint in services.GetServices<EndpointDataSource>().SelectMany(s => s.Endpoints).Distinct().OfType<RouteEndpoint>())
            {
                // The framework's own pages, and routes that it adds for every service.
                if (Environment.GetEnvironmentVariable("TRUTH_SKIP") is { } skip && System.Text.RegularExpressions.Regex.IsMatch(endpoint.RoutePattern.RawText ?? "", skip)) continue;
                var added = Environment.GetEnvironmentVariable("TRUTH_IMPLICIT") is { } mark && System.Text.RegularExpressions.Regex.IsMatch(endpoint.RoutePattern.RawText ?? "", mark);
                var pattern = endpoint.RoutePattern;
                var raw = "/" + (pattern.RawText ?? string.Join("/", pattern.PathSegments)).Trim('/'); // ASP.NET Core ignores a slash at the end
                // Names that the framework makes up for unnamed values.
                if (Environment.GetEnvironmentVariable("TRUTH_UNNAMED") is { } made) raw = System.Text.RegularExpressions.Regex.Replace(raw, made, "*");
                var fallback = endpoint.DisplayName?.StartsWith("Fallback") == true;
                var methods = endpoint.Metadata.GetMetadata<IHttpMethodMetadata>()?.HttpMethods ?? [];
                // The method is only a matching rule for these; a link-only endpoint answers nothing.
                if (endpoint.Metadata.GetMetadata<ISuppressMatchingMetadata>()?.SuppressMatching == true) continue;
                if (endpoint.Metadata.GetMetadata<PageActionDescriptor>() is { } page)
                {
                    // A Razor page answers with its handler methods. "/Index" is the long form of "/".
                    var compiled = await services.GetRequiredService<PageLoader>().LoadAsync(page, endpoint.Metadata);
                    var handlers = compiled.HandlerMethods.Select(h => h.HttpMethod.ToUpperInvariant()).Distinct().ToList();
                    if (handlers.Count == 0) handlers.Add("GET"); // only the page itself
                    foreach (var handler in handlers)
                        rows.Add($"{handler}\t{raw}\t{(raw.EndsWith("/Index") || raw == "/Index" || raw.Contains("/Index/") ? "implicit" : "")}");
                    continue;
                }
                var forms = new List<(string Path, string Kind)>();
                if (raw.Contains("{controller", StringComparison.Ordinal) || raw.Contains("{action", StringComparison.Ordinal) || raw.Contains("{area", StringComparison.Ordinal))
                {
                    string Fill(string text) => System.Text.RegularExpressions.Regex.Replace(text, @"\{(controller|action|area)[^}]*\}", m => $"{pattern.RequiredValues.GetValueOrDefault(m.Groups[1].Value) ?? ""}");
                    forms.Add((Fill(raw), ""));
                    // Default values also allow the short forms.
                    var action = $"{pattern.RequiredValues.GetValueOrDefault("action")}";
                    var controller = $"{pattern.RequiredValues.GetValueOrDefault("controller")}";
                    if ($"{pattern.Defaults.GetValueOrDefault("action")}" == action && raw.Contains("{action="))
                    {
                        var cut = Fill(raw[..raw.IndexOf("/{action", StringComparison.Ordinal)]);
                        forms.Add((cut, "implicit"));
                        if ($"{pattern.Defaults.GetValueOrDefault("controller")}" == controller && raw.StartsWith("/{controller=")) forms.Add(("/", "implicit"));
                    }
                }
                else forms.Add((raw, added || fallback || raw.StartsWith("/openapi/") || raw.StartsWith("/swagger") ? "implicit" : ""));
                foreach (var (path, kind) in forms)
                    foreach (var method in methods.Count == 0 ? ["ANY"] : methods)
                        rows.Add($"{method}\t{path}\t{kind}");
            }
            // Frameworks with a router of their own leave their list here.
            if (File.Exists("extra.tsv")) rows.AddRange(await File.ReadAllLinesAsync("extra.tsv", stop));
            await File.WriteAllLinesAsync("routes.tsv", rows, stop);
            var version = typeof(RouteEndpoint).Assembly.GetName().Version!.ToString(3);
            var args = new List<string> { "routes_to_truth.py", "routes.tsv", "truth.json", Environment.GetEnvironmentVariable("TRUTH_NAME")!, Environment.GetEnvironmentVariable("TRUTH_VERSION") ?? version, Environment.GetEnvironmentVariable("TRUTH_HOW") ?? "EndpointDataSource of the running application; every route called", "--base", address };
            using var http = new HttpClient { BaseAddress = new Uri(address) };
            var openapi = Environment.GetEnvironmentVariable("TRUTH_OPENAPI");
            if (openapi is not null)
            {
                await File.WriteAllTextAsync("openapi.json", await http.GetStringAsync(openapi, stop), stop);
                args.AddRange(["--openapi", "openapi.json"]);
                args[5] = "EndpointDataSource of the running application plus its own OpenAPI document; every route called";
            }
            using var run = Process.Start(new ProcessStartInfo("python3", args))!;
            await run.WaitForExitAsync(stop);
            code = run.ExitCode;
        }
        catch (Exception e)
        {
            Console.Error.WriteLine(e);
        }
        Environment.Exit(code);
    }
}
