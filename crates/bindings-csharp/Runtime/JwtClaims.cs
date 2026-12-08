namespace SpacetimeDB;

using System;
using System.Collections.Generic;
using System.Diagnostics.CodeAnalysis;
using System.Linq;
using System.Runtime.CompilerServices;
using System.Text;
using System.Text.Json;

public sealed class JwtClaims
{
    // TODO: Should this be exposed as a JsonDocument, since that it in the stdlib?
    public string RawPayload { get; }
    public Identity Identity { get; }

    /// <summary>
    /// Create a JwtClaims from a raw JWT payload (JSON claims) and its associated Identity.
    ///
    /// This only takes an Identity because the Blake3 hash package on nuget wraps rust code.
    /// We should not expose this constructor publicly, but it is needed for AuthCtx.
    /// </summary>
    internal JwtClaims(string jwt, Identity identity)
    {
        RawPayload = jwt ?? throw new ArgumentNullException(nameof(jwt));
        Identity = identity;
    }

    private JsonDocument? _parsed;
    private JsonElement RootElement => (_parsed ??= JsonDocument.Parse(RawPayload)).RootElement;

    public string Subject => field ??= GetRequiredStringClaim("sub"u8);
    public string Issuer => field ??= GetRequiredStringClaim("iss"u8);

    public IReadOnlyList<string> Audience => field ??= ExtractAudience();

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    private string GetRequiredStringClaim(ReadOnlySpan<byte> name) =>
        RootElement.TryGetProperty(name, out var claim) && claim.ValueKind == JsonValueKind.String
            ? claim.GetString()!
            : ThrowMissingClaim(name);

    [DoesNotReturn]
    [MethodImpl(MethodImplOptions.NoInlining)]
    private static string ThrowMissingClaim(ReadOnlySpan<byte> name) =>
        throw new InvalidOperationException(
            $"JWT missing or invalid '{Encoding.UTF8.GetString(name)}' claim"
        );

    private List<string> ExtractAudience()
    {
        if (!RootElement.TryGetProperty("aud"u8, out var aud))
        {
            return [];
        }

        return aud.ValueKind switch
        {
            JsonValueKind.String => [aud.GetString()!],
            JsonValueKind.Array =>
            [
                .. aud.EnumerateArray()
                    .Where(e => e.ValueKind == JsonValueKind.String)
                    .Select(e => e.GetString()!),
            ],
            _ => throw new InvalidOperationException("Unexpected type for 'aud' claim in JWT"),
        };
    }
}
