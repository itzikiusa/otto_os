using System.Text.RegularExpressions;

namespace Orchard.Infrastructure;

/// <summary>Turns TreeCare into tree-care in [controller] and [action].</summary>
public sealed partial class KebabCase : IOutboundParameterTransformer
{
    public string? TransformOutbound(object? value) =>
        value is null ? null : Humps().Replace(value.ToString()!, "$1-$2").ToLowerInvariant();

    [GeneratedRegex("([a-z])([A-Z])")]
    private static partial Regex Humps();
}
