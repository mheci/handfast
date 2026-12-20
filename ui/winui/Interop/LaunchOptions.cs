namespace Handfast.WinUI.Interop;

/// <summary>
/// Parsed command-line launch options passed by <c>handfast.exe gui</c> or a direct invocation.
/// </summary>
public sealed record LaunchOptions(string? DataDir, bool StartMinimized, bool SmokeViews = false)
{
    /// <summary>
    /// Process-wide launch options populated by <see cref="Program.Main"/>.
    /// </summary>
    public static LaunchOptions Current { get; internal set; } = new(null, false, false);

    /// <summary>
    /// Parse <c>--data-dir &lt;path&gt;</c>, <c>--data-dir=&lt;path&gt;</c>,
    /// <c>--minimized</c>, <c>--tray</c>, and <c>--smoke-views</c>.
    /// </summary>
    public static LaunchOptions Parse(string[] args)
    {
        string? dataDir = null;
        bool minimized = false;
        bool smokeViews = false;

        for (int i = 0; i < args.Length; i++)
        {
            string arg = args[i];
            if (string.Equals(arg, "--minimized", StringComparison.OrdinalIgnoreCase)
                || string.Equals(arg, "--tray", StringComparison.OrdinalIgnoreCase))
            {
                minimized = true;
            }
            else if (string.Equals(arg, "--smoke-views", StringComparison.OrdinalIgnoreCase))
            {
                smokeViews = true;
            }
            else if (string.Equals(arg, "--data-dir", StringComparison.OrdinalIgnoreCase)
                && i + 1 < args.Length)
            {
                string next = args[++i].Trim();
                if (!string.IsNullOrEmpty(next))
                {
                    dataDir = next;
                }
            }
            else if (arg.StartsWith("--data-dir=", StringComparison.OrdinalIgnoreCase))
            {
                string value = arg["--data-dir=".Length..].Trim();
                if (!string.IsNullOrEmpty(value))
                {
                    dataDir = value;
                }
            }
        }

        return new LaunchOptions(dataDir, minimized, smokeViews);
    }
}
