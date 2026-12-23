using System.Text.RegularExpressions;
using Nancy.Bootstrapper;
using Nancy.Routing;

namespace Orchard;

/// <summary>For run.sh: writes Nancy's own list of routes.</summary>
public class TruthCache(IRouteCacheProvider provider) : IApplicationStartup
{
    public void Initialize(IPipelines pipelines) =>
        File.WriteAllLines("extra.tsv", provider.GetCache().Values.SelectMany(routes => routes).Select(route => route.Item2)
            // A named capture that fills a whole segment is a parameter.
            .Select(route => $"{route.Method}\t{Regex.Replace(route.Path, @"(?<=/)\(\?<(\w+)>[^/()]*\)(?=/|$)", "{$1}")}"));
}
