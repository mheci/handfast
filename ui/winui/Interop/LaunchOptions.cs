namespace Handfast.WinUI.Interop;

/// <summary>
/// Parsed command-line launch options passed by <c>handfast.exe gui</c>,
/// Windows Explorer <c>Send to -&gt; Handfast</c> (<c>--send-to</c>), or a direct invocation.
/// </summary>
public sealed record LaunchOptions(
    string? DataDir,
    bool StartMinimized,
    bool SmokeViews = false,
    IReadOnlyList<string>? SendToPaths = null)
{
    /// <summary>
    /// Process-wide launch options populated by <see cref="Program.Main"/>.
    /// </summary>
    public static LaunchOptions Current { get; internal set; } = new(null, false, false, null);

    /// <summary>
    /// Whether this launch carries one or more Explorer <c>--send-to</c> file/folder paths.
    /// </summary>
    public bool HasSendToPaths => SendToPaths is { Count: > 0 };

    /// <summary>
    /// Parse <c>--data-dir &lt;path&gt;</c>, <c>--data-dir=&lt;path&gt;</c>,
    /// <c>--minimized</c>, <c>--tray</c>, <c>--smoke-views</c>, and
    /// <c>--send-to &lt;path1&gt; [path2 ...]</c>.
    /// </summary>
    public static LaunchOptions Parse(string[] args)
    {
        string? dataDir = null;
        bool minimized = false;
        bool smokeViews = false;
        List<string>? sendToPaths = null;

        for (int i = 0; i < args.Length; i++)
        {
            string arg = args[i];
            if (string.Equals(arg, "--send-to", StringComparison.OrdinalIgnoreCase))
            {
                sendToPaths ??= [];
                for (int j = i + 1; j < args.Length; j++)
                {
                    string candidate = args[j].Trim();
                    if (!string.IsNullOrEmpty(candidate))
                    {
                        sendToPaths.Add(candidate);
                    }
                }
                break;
            }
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

        if (sendToPaths is { Count: > 0 })
        {
            minimized = false;
        }

        return new LaunchOptions(dataDir, minimized, smokeViews, sendToPaths);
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
            if (string.Equals(arg, "--send-to", StringComparison.OrdinalIgnoreCase))
            {
                return false;
            }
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
