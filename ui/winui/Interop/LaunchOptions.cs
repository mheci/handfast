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

    /// <summary>
    /// Return <c>true</c> when <paramref name="args"/> invokes a CLI or daemon
    /// command (such as <c>daemon</c>, <c>status</c>, <c>doctor</c>, <c>service</c>,
    /// <c>update</c>, <c>share</c>, <c>pair</c>, <c>ping</c>, <c>ring</c>,
    /// <c>remote</c>, <c>identity</c>, <c>version</c>, <c>--version</c>,
    /// <c>--help</c>, or any unknown subcommand) so <see cref="Program.Main"/>
    /// can dispatch directly into <c>handfast_cli_main</c> without initializing
    /// WinRT or WinUI 3 XAML.
    /// </summary>
    public static bool ShouldDispatchToCli(string[] args)
    {
        bool seenGuiSubcommand = false;

        for (int i = 0; i < args.Length; i++)
        {
            string arg = args[i];
            if (string.Equals(arg, "--minimized", StringComparison.OrdinalIgnoreCase)
                || string.Equals(arg, "--tray", StringComparison.OrdinalIgnoreCase)
                || string.Equals(arg, "--smoke-views", StringComparison.OrdinalIgnoreCase))
            {
                continue;
            }
            if (string.Equals(arg, "--data-dir", StringComparison.OrdinalIgnoreCase))
            {
                if (i + 1 >= args.Length)
                {
                    // Missing value after `--data-dir`: let clap print usage error.
                    return true;
                }
                i++;
                continue;
            }
            if (arg.StartsWith("--data-dir=", StringComparison.OrdinalIgnoreCase))
            {
                continue;
            }
            if (!seenGuiSubcommand && string.Equals(arg, "gui", StringComparison.OrdinalIgnoreCase))
            {
                seenGuiSubcommand = true;
                continue;
            }
            return true;
        }

        return false;
    }
}
