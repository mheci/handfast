using Microsoft.UI.Xaml;

namespace Handfast.WinUI.State;

/// <summary>
/// Top-level navigation workspaces in sidebar order (<c>Ctrl+1</c> .. <c>Ctrl+8</c>).
/// </summary>
public enum NavWorkspace
{
    Overview = 0,
    Devices = 1,
    Share = 2,
    Messaging = 3,
    Media = 4,
    RemoteInput = 5,
    Plugins = 6,
    Settings = 7,
}

public enum DaemonConnectionKind
{
    Connecting,
    Running,
    Stopped,
    Unreachable,
}

public enum MessagingTab
{
    Notifications,
    Sms,
}

public enum MediaSection
{
    All,
    Mpris,
    Volume,
    Commands,
    Sftp,
    Contacts,
}

public enum PluginCategory
{
    All,
    SharingStorage,
    MessagingContacts,
    MediaAudio,
    InputPresentation,
    TelemetrySystem,
}

public enum PluginStatusFilter
{
    All,
    Enabled,
    Disabled,
    HostUnsupported,
    Overridden,
}

public enum LogLevelFilter
{
    All,
    InfoPlus,
    WarnPlus,
    ErrorOnly,
}

public enum ToastSeverity
{
    Info,
    Success,
    Warning,
    Error,
}

public enum DroppedTextKind
{
    Empty,
    Url,
    PlainText,
}

public sealed record ToastNotification(
    ulong Id,
    ToastSeverity Severity,
    string Title,
    string Message,
    DateTimeOffset ExpiresAt);

public sealed record TransferHistoryEntry(
    ulong Id,
    string DeviceId,
    string FileName,
    ulong? BytesSent,
    string? ErrorMessage,
    DateTimeOffset CompletedAt)
{
    public bool Succeeded => ErrorMessage is null;
}

/// <summary>
/// Pure presentation and lifecycle helper functions shared across WinUI 3 workspaces.
/// </summary>
public static class FormattingHelpers
{
    public static string WorkspaceTitle(NavWorkspace workspace) =>
        workspace switch
        {
            NavWorkspace.Overview => "Overview",
            NavWorkspace.Devices => "Devices & Pairing",
            NavWorkspace.Share => "Share & Transfers",
            NavWorkspace.Messaging => "Notifications & SMS",
            NavWorkspace.Media => "Media, Volume & Files",
            NavWorkspace.RemoteInput => "Remote Input & Slides",
            NavWorkspace.Plugins => "Features & Plugins",
            NavWorkspace.Settings => "Settings & Logs",
            _ => "Handfast",
        };

    public static string WorkspaceSubtitle(NavWorkspace workspace) =>
        workspace switch
        {
            NavWorkspace.Overview =>
                "Daemon status, connected devices, and quick actions",
            NavWorkspace.Devices =>
                "Pair nearby devices, verify pairing keys, and manage trusted connections",
            NavWorkspace.Share =>
                "Drop files anywhere to send, share clipboard text, or open links on your device",
            NavWorkspace.Messaging =>
                "Reply to phone notifications and read or send SMS messages",
            NavWorkspace.Media =>
                "Control media playback, system volume, remote commands, SFTP files, and contacts",
            NavWorkspace.RemoteInput =>
                "Use your desktop as a remote trackpad, keyboard, presentation clicker, or screen lock",
            NavWorkspace.Plugins =>
                "Choose which features are active globally or for a specific paired device",
            NavWorkspace.Settings =>
                "Configure device identity, tray behavior, logon autostart, firewall, and updates",
            _ => string.Empty,
        };

    public static string FormatByteSize(ulong bytes)
    {
        const double kib = 1024.0;
        const double mib = 1024.0 * 1024.0;
        const double gib = 1024.0 * 1024.0 * 1024.0;
        double b = bytes;
        if (b >= gib)
        {
            return $"{b / gib:0.00} GiB";
        }
        if (b >= mib)
        {
            return $"{b / mib:0.00} MiB";
        }
        if (b >= kib)
        {
            return $"{b / kib:0.0} KiB";
        }
        return $"{bytes} B";
    }

    public static string FormatUptime(ulong secs)
    {
        if (secs < 60)
        {
            return "< 1m";
        }
        ulong days = secs / 86_400;
        ulong hours = (secs % 86_400) / 3_600;
        ulong mins = (secs % 3_600) / 60;
        if (days > 0)
        {
            return hours > 0 ? $"{days}d {hours}h" : $"{days}d";
        }
        if (hours > 0)
        {
            return $"{hours}h {mins}m";
        }
        return $"{mins}m";
    }

    public static string FormatDurationMs(long ms)
    {
        long clamped = Math.Max(0L, ms);
        long totalSecs = clamped / 1000L;
        long mins = totalSecs / 60L;
        long secs = totalSecs % 60L;
        return $"{mins:00}:{secs:00}";
    }

    public static string FormatTimestampMs(long? ms)
    {
        if (ms is not long epochMs || epochMs <= 0)
        {
            return string.Empty;
        }
        try
        {
            DateTimeOffset dt = DateTimeOffset.FromUnixTimeMilliseconds(epochMs).ToLocalTime();
            if (dt.Date == DateTimeOffset.Now.Date)
            {
                return dt.ToString("HH:mm");
            }
            return dt.ToString("MMM d, HH:mm");
        }
        catch
        {
            return string.Empty;
        }
    }

    public static ElementTheme ThemeToElementTheme(string? theme) =>
        (theme ?? "system").Trim().ToLowerInvariant() switch
        {
            "dark" => ElementTheme.Dark,
            "light" => ElementTheme.Light,
            _ => ElementTheme.Default,
        };

    public static string NormalizeThemeKey(string? theme) =>
        (theme ?? "system").Trim().ToLowerInvariant() switch
        {
            "dark" => "dark",
            "light" => "light",
            _ => "system",
        };

    public static string NextThemeCycle(string? current) =>
        NormalizeThemeKey(current) switch
        {
            "system" => "dark",
            "dark" => "light",
            _ => "system",
        };

    public static string ThemeDisplayLabel(string? theme) =>
        NormalizeThemeKey(theme) switch
        {
            "dark" => "Dark",
            "light" => "Light",
            _ => "System",
        };

    public static bool ShouldInterceptCloseToTray(bool closeToTray, bool traySupported, bool isQuitting) =>
        closeToTray && traySupported && !isQuitting;

    public static PluginCategory ClassifyPlugin(string pluginName) =>
        pluginName switch
        {
            "share" or "clipboard" or "sftp" or "photo" => PluginCategory.SharingStorage,
            "notifications" or "sendnotifications" or "sms" or "contacts" or "telephony" or "mmtelephony"
                => PluginCategory.MessagingContacts,
            "mpriscontrol" or "mprisremote" or "systemvolume" or "remotesystemvolume" or "pausemusic"
                => PluginCategory.MediaAudio,
            "mousepad" or "remotecontrol" or "remotekeyboard" or "presenter"
                or "shareinputdevices" or "virtualmonitor" or "bigscreen"
                => PluginCategory.InputPresentation,
            _ => PluginCategory.TelemetrySystem,
        };

    public static string PluginCategoryLabel(PluginCategory category) =>
        category switch
        {
            PluginCategory.All => "All Features",
            PluginCategory.SharingStorage => "Sharing & Storage",
            PluginCategory.MessagingContacts => "Messaging & Contacts",
            PluginCategory.MediaAudio => "Media & Audio",
            PluginCategory.InputPresentation => "Input & Slides",
            PluginCategory.TelemetrySystem => "Device & System",
            _ => "All",
        };

    public static string FriendlyDeviceType(string? rawType) =>
        (rawType ?? string.Empty).Trim().ToLowerInvariant() switch
        {
            "phone" or "smartphone" => "Phone",
            "tablet" => "Tablet",
            "desktop" => "Desktop",
            "laptop" => "Laptop",
            "tv" => "TV",
            "" => "Device",
            var other => char.ToUpperInvariant(other[0]) + other[1..],
        };

    public static string ResolvePeerDisplayName(
        Interop.GuiSnapshot? snap,
        string? deviceId,
        bool includeRawId = false)
    {
        if (string.IsNullOrWhiteSpace(deviceId))
        {
            return "Unknown device";
        }

        string? friendly = snap?.Status.Paired
            .FirstOrDefault(p => string.Equals(p.DeviceId, deviceId, StringComparison.Ordinal))
            ?.DeviceName
            ?? snap?.Status.Connected
                .FirstOrDefault(c => string.Equals(c.DeviceId, deviceId, StringComparison.Ordinal))
                ?.DeviceName;

        if (!string.IsNullOrWhiteSpace(friendly))
        {
            return includeRawId ? $"{friendly} ({deviceId})" : friendly;
        }

        if (includeRawId || deviceId.Length <= 12)
        {
            return deviceId;
        }
        return $"{deviceId[..8]}…";
    }

    public static string FriendlyAdapterLabel(string? requirement) =>
        (requirement ?? string.Empty).Trim().ToLowerInvariant() switch
        {
            "" or "none" or "protocol-core" => "Core KDE Connect protocol",
            "files" or "filesystem" => "Filesystem & incoming transfers",
            "clipboard" => "System clipboard sync",
            "mpris" or "media" => "Media playback controls",
            "volume" or "audio" => "System audio mixer",
            "input" => "Mouse & keyboard injection",
            "contacts" => "Local vCard contacts",
            "notifications" => "Desktop notifications",
            "sftp" => "SFTP storage browser",
            "shell" => "Direct command execution",
            "telephony" => "Modem telephony (Linux)",
            "screensaver" or "inhibit" => "Sleep & screensaver inhibit",
            "virtualmonitor" or "display" => "Virtual display stream",
            "camera" or "photo" => "Camera photo capture",
            "battery" => "Host battery reporting",
            var other => char.ToUpperInvariant(other[0]) + other[1..].Replace('_', ' '),
        };

    public static string FriendlyPluginTitle(string? pluginName) =>
        (pluginName ?? string.Empty).Trim().ToLowerInvariant() switch
        {
            "battery" => "Battery Status",
            "bigscreen" => "TV & Bigscreen Remote",
            "clipboard" => "Clipboard Sync",
            "connectivity_report" => "Cellular Signal Report",
            "contacts" => "Contacts Sync",
            "findmyphone" => "Find My Phone",
            "findthisdevice" => "Find This Computer",
            "lockdevice" => "Remote Screen Lock",
            "mmtelephony" => "ModemManager Telephony",
            "mousepad" => "Receive Remote Input",
            "mpriscontrol" => "Expose Local Media Playback",
            "mprisremote" => "Control Phone Media",
            "notifications" => "Mirror Phone Notifications",
            "pausemusic" => "Pause Media During Calls",
            "photo" => "Request Camera Photo",
            "ping" => "Ping",
            "presenter" => "Presentation Pointer",
            "remotecontrol" => "Send Trackpad & Mouse Input",
            "remotecommands" => "Trigger Phone Commands",
            "remotekeyboard" => "Remote Keyboard Typing",
            "remotesystemvolume" => "Control Remote Volume",
            "runcommand" => "Expose Local Commands",
            "screensaver_inhibit" => "Keep Screen Awake",
            "sendnotifications" => "Forward Desktop Notifications",
            "sftp" => "Browse Phone Files (SFTP)",
            "share" => "File, Text & Link Sharing",
            "shareinputdevices" => "Edge Mouse & Keyboard Share",
            "shareinputdevicesremote" => "Receive Shared Edge Input",
            "sms" => "SMS & MMS Messaging",
            "systemvolume" => "Expose Local System Volume",
            "telephony" => "Incoming Call Alerts",
            "virtualmonitor" => "Virtual Second Monitor",
            "" => "Plugin",
            var other => char.ToUpperInvariant(other[0]) + other[1..].Replace('_', ' '),
        };

    public static string PluginStatusFilterLabel(PluginStatusFilter filter) =>
        filter switch
        {
            PluginStatusFilter.All => "Any Status",
            PluginStatusFilter.Enabled => "Enabled",
            PluginStatusFilter.Disabled => "Disabled",
            PluginStatusFilter.HostUnsupported => "OS Unsupported",
            PluginStatusFilter.Overridden => "Overridden",
            _ => "Any Status",
        };

    public static bool MatchesLogLevel(string entryLevel, LogLevelFilter filter)
    {
        if (filter == LogLevelFilter.All)
        {
            return true;
        }
        int rank = (entryLevel ?? string.Empty).Trim().ToUpperInvariant() switch
        {
            "ERROR" => 4,
            "WARN" or "WARNING" => 3,
            "INFO" => 2,
            "DEBUG" => 1,
            "TRACE" => 0,
            _ => 2,
        };
        return filter switch
        {
            LogLevelFilter.InfoPlus => rank >= 2,
            LogLevelFilter.WarnPlus => rank >= 3,
            LogLevelFilter.ErrorOnly => rank >= 4,
            _ => true,
        };
    }

    public static string NormalizeLoopStatus(string? loopStatus) =>
        (loopStatus ?? string.Empty).Trim() switch
        {
            var s when s.Equals("Track", StringComparison.OrdinalIgnoreCase) => "Track",
            var s when s.Equals("Playlist", StringComparison.OrdinalIgnoreCase) => "Playlist",
            _ => "None",
        };

    public static string NextLoopStatusCycle(string? current) =>
        NormalizeLoopStatus(current) switch
        {
            "None" => "Playlist",
            "Playlist" => "Track",
            _ => "None",
        };

    public static string LoopStatusLabel(string? loopStatus) =>
        NormalizeLoopStatus(loopStatus) switch
        {
            "Playlist" => "Loop: All",
            "Track" => "Loop: One",
            _ => "Loop: Off",
        };

    /// <summary>
    /// Extract a normalized trailing digit key (up to 10 trailing digits, minimum 4 digits)
    /// so E.164 (<c>+1 555-123-4567</c>), trunk-prefixed (<c>05551234567</c>), and local
    /// numbers match synced vCard contacts deterministically.
    /// </summary>
    public static string NormalizePhoneTail(string? rawPhone)
    {
        if (string.IsNullOrWhiteSpace(rawPhone))
        {
            return string.Empty;
        }

        Span<char> digits = stackalloc char[32];
        int count = 0;
        foreach (char ch in rawPhone)
        {
            if (ch is >= '0' and <= '9')
            {
                if (count < digits.Length)
                {
                    digits[count++] = ch;
                }
                else
                {
                    digits[..^1].CopyTo(digits);
                    digits[^1] = ch;
                }
            }
        }

        if (count < 4)
        {
            return string.Empty;
        }

        int tailLen = Math.Min(count, 10);
        return new string(digits.Slice(count - tailLen, tailLen));
    }

    public static string ResolveContactDisplayName(
        string? address,
        IReadOnlyList<Interop.ContactSummary>? contacts,
        bool includeAddressWhenResolved = false)
    {
        if (string.IsNullOrWhiteSpace(address))
        {
            return "Unknown";
        }

        string trimmed = address.Trim();
        if (contacts is null || contacts.Count == 0)
        {
            return trimmed;
        }

        string targetTail = NormalizePhoneTail(trimmed);
        for (int i = 0; i < contacts.Count; i++)
        {
            Interop.ContactSummary contact = contacts[i];
            if (string.IsNullOrWhiteSpace(contact.FullName))
            {
                continue;
            }

            if (targetTail.Length > 0)
            {
                for (int p = 0; p < contact.Phones.Count; p++)
                {
                    string contactTail = NormalizePhoneTail(contact.Phones[p]);
                    if (contactTail.Length > 0
                        && string.Equals(targetTail, contactTail, StringComparison.Ordinal))
                    {
                        return includeAddressWhenResolved
                            ? $"{contact.FullName} ({trimmed})"
                            : contact.FullName;
                    }
                }
            }

            for (int e = 0; e < contact.Emails.Count; e++)
            {
                if (string.Equals(trimmed, contact.Emails[e].Trim(), StringComparison.OrdinalIgnoreCase))
                {
                    return includeAddressWhenResolved
                        ? $"{contact.FullName} ({trimmed})"
                        : contact.FullName;
                }
            }
        }

        return trimmed;
    }

    public static string ResolveConversationTitle(
        IReadOnlyList<string> addresses,
        long threadId,
        IReadOnlyList<Interop.ContactSummary>? contacts)
    {
        if (addresses.Count == 0)
        {
            return $"Conversation #{threadId}";
        }
        if (addresses.Count == 1)
        {
            return ResolveContactDisplayName(addresses[0], contacts);
        }

        var parts = new string[addresses.Count];
        for (int i = 0; i < addresses.Count; i++)
        {
            parts[i] = ResolveContactDisplayName(addresses[i], contacts);
        }
        return string.Join(", ", parts);
    }

    /// <summary>
    /// O(1) phone-tail and case-insensitive email index built once per immutable contact list
    /// so SMS thread filtering and timeline rendering avoid O(threads * contacts * phones) rescans.
    /// </summary>
    public sealed class ContactLookupIndex
    {
        private readonly Dictionary<string, string>? _byPhoneTail;
        private readonly Dictionary<string, string>? _byEmail;

        public ContactLookupIndex(IReadOnlyList<Interop.ContactSummary>? contacts)
        {
            if (contacts is null || contacts.Count == 0)
            {
                return;
            }

            for (int i = 0; i < contacts.Count; i++)
            {
                Interop.ContactSummary contact = contacts[i];
                if (string.IsNullOrWhiteSpace(contact.FullName))
                {
                    continue;
                }

                for (int p = 0; p < contact.Phones.Count; p++)
                {
                    string tail = NormalizePhoneTail(contact.Phones[p]);
                    if (tail.Length > 0)
                    {
                        (_byPhoneTail ??= new Dictionary<string, string>(contacts.Count, StringComparer.Ordinal))
                            .TryAdd(tail, contact.FullName);
                    }
                }

                for (int e = 0; e < contact.Emails.Count; e++)
                {
                    string email = contact.Emails[e].Trim();
                    if (email.Length > 0)
                    {
                        (_byEmail ??= new Dictionary<string, string>(contacts.Count, StringComparer.OrdinalIgnoreCase))
                            .TryAdd(email, contact.FullName);
                    }
                }
            }
        }

        public string ResolveDisplayName(string? address, bool includeAddressWhenResolved = false)
        {
            if (string.IsNullOrWhiteSpace(address))
            {
                return "Unknown";
            }

            string trimmed = address.Trim();
            if (_byPhoneTail is not null)
            {
                string targetTail = NormalizePhoneTail(trimmed);
                if (targetTail.Length > 0 && _byPhoneTail.TryGetValue(targetTail, out string? name))
                {
                    return includeAddressWhenResolved ? $"{name} ({trimmed})" : name;
                }
            }

            if (_byEmail is not null && _byEmail.TryGetValue(trimmed, out string? emailName))
            {
                return includeAddressWhenResolved ? $"{emailName} ({trimmed})" : emailName;
            }

            return trimmed;
        }

        public string ResolveConversationTitle(IReadOnlyList<string> addresses, long threadId)
        {
            if (addresses.Count == 0)
            {
                return $"Conversation #{threadId}";
            }
            if (addresses.Count == 1)
            {
                return ResolveDisplayName(addresses[0]);
            }

            var parts = new string[addresses.Count];
            for (int i = 0; i < addresses.Count; i++)
            {
                parts[i] = ResolveDisplayName(addresses[i]);
            }
            return string.Join(", ", parts);
        }
    }

    public static DroppedTextKind ClassifyDroppedTextPayload(string? raw)
    {
        if (string.IsNullOrWhiteSpace(raw))
        {
            return DroppedTextKind.Empty;
        }
        string trimmed = raw.Trim();
        return AppController.IsAllowedShareUrl(trimmed)
            ? DroppedTextKind.Url
            : DroppedTextKind.PlainText;
    }

    public const int MaxToastTitleLength = 48;
    public const int MaxToastMessageLength = 110;

    /// <summary>
    /// Collapse whitespace and bound a toast heading to a short, single-line title.
    /// </summary>
    public static string SanitizeToastTitle(string? raw)
    {
        string flat = CollapseSingleLine(raw);
        if (flat.Length <= MaxToastTitleLength)
        {
            return flat;
        }
        return TruncateOnWordBoundary(flat, MaxToastTitleLength);
    }

    /// <summary>
    /// Ensure every user-facing toast body is concise, single-line, and free of raw CLI dumps,
    /// exception/XAML internals, OS error codes, or raw filesystem paths.
    /// </summary>
    public static string SanitizeToastMessage(string? raw, string fallback = "Something went wrong. Please try again.")
    {
        string flat = CollapseSingleLine(raw);
        if (flat.Length == 0)
        {
            return string.Empty;
        }

        string lower = flat.ToLowerInvariant();

        if (ContainsAny(lower, "netsh ", "advfirewall", "ufw ", "firewall-cmd", "systemctl ", "schtasks ", "reg add"))
        {
            if (lower.Contains("firewall", StringComparison.Ordinal))
            {
                return "Allow Handfast in your firewall in Settings if devices can't connect.";
            }
            return "Check Settings to finish setup.";
        }

        if (ContainsAny(lower, "microsoft.ui.xaml", "failed to assign to property", "hresult", "0x800", "[line:", "system.runtime.interopservices", "winrt"))
        {
            return "Something went wrong. Please try again.";
        }

        if (ContainsAny(lower, "not running", "control pipe", "named pipe", @"\\.\pipe\", "connection refused"))
        {
            return "Handfast isn't running yet.";
        }

        if (ContainsAny(lower, "timed out", "timeout"))
        {
            return "Request timed out. Make sure the device is nearby.";
        }

        if (ContainsAny(lower, "access is denied", "permission denied", "unauthorized"))
        {
            return "Permission denied.";
        }

        if (ContainsAny(lower, "not connected", "disconnected", "broken pipe", "reset by peer", "unreachable", "offline"))
        {
            return "Device isn't connected.";
        }

        if (ContainsAny(lower, "invalid json", "invalid bridge", "deserialize", "serde"))
        {
            return "Something went wrong. Please try again.";
        }

        // Strip trailing OS error codes like "(os error 10054)".
        int osErrIdx = lower.IndexOf("(os error", StringComparison.Ordinal);
        if (osErrIdx >= 0)
        {
            flat = flat[..osErrIdx].Trim().TrimEnd(':', ';', ',');
            if (flat.Length == 0)
            {
                return fallback;
            }
        }

        // Avoid dumping raw local file paths into floating toasts.
        if (ContainsRawPath(flat))
        {
            return fallback;
        }

        return flat.Length <= MaxToastMessageLength
            ? flat
            : TruncateOnWordBoundary(flat, MaxToastMessageLength);
    }

    /// <summary>
    /// Convert an arbitrary exception into a short, friendly user-facing sentence.
    /// </summary>
    public static string FriendlyErrorMessage(Exception ex, string fallback = "Something went wrong. Please try again.") =>
        SanitizeToastMessage(ex?.Message, fallback);

    private static bool ContainsAny(string haystack, params string[] needles)
    {
        for (int i = 0; i < needles.Length; i++)
        {
            if (haystack.Contains(needles[i], StringComparison.Ordinal))
            {
                return true;
            }
        }
        return false;
    }

    private static bool ContainsRawPath(string text)
    {
        if (text.Contains(@":\", StringComparison.Ordinal)
            || text.Contains(@"\\", StringComparison.Ordinal)
            || text.Contains("/home/", StringComparison.OrdinalIgnoreCase)
            || text.Contains("/Users/", StringComparison.OrdinalIgnoreCase)
            || text.Contains("/var/", StringComparison.OrdinalIgnoreCase)
            || text.Contains("/tmp/", StringComparison.OrdinalIgnoreCase))
        {
            return true;
        }
        return false;
    }

    private static string CollapseSingleLine(string? raw)
    {
        if (string.IsNullOrWhiteSpace(raw))
        {
            return string.Empty;
        }

        int start = 0;
        int end = raw.Length;
        while (start < end && char.IsWhiteSpace(raw[start]))
        {
            start++;
        }
        while (end > start && char.IsWhiteSpace(raw[end - 1]))
        {
            end--;
        }

        bool needsCollapse = false;
        bool prevSpace = false;
        for (int i = start; i < end; i++)
        {
            char ch = raw[i];
            if (char.IsWhiteSpace(ch))
            {
                if (ch != ' ' || prevSpace)
                {
                    needsCollapse = true;
                    break;
                }
                prevSpace = true;
            }
            else
            {
                prevSpace = false;
            }
        }

        if (!needsCollapse)
        {
            return (start == 0 && end == raw.Length)
                ? raw
                : raw.Substring(start, end - start);
        }

        int spanLen = end - start;
        if (spanLen <= 256)
        {
            Span<char> buf = stackalloc char[spanLen];
            int written = 0;
            bool ws = false;
            for (int i = start; i < end; i++)
            {
                char ch = raw[i];
                if (char.IsWhiteSpace(ch))
                {
                    if (!ws)
                    {
                        buf[written++] = ' ';
                        ws = true;
                    }
                }
                else
                {
                    buf[written++] = ch;
                    ws = false;
                }
            }
            return new string(buf[..written]);
        }

        var sb = new System.Text.StringBuilder(Math.Min(spanLen, 256));
        bool prevWs = false;
        for (int i = start; i < end; i++)
        {
            char ch = raw[i];
            if (char.IsWhiteSpace(ch))
            {
                if (!prevWs)
                {
                    sb.Append(' ');
                    prevWs = true;
                }
            }
            else
            {
                sb.Append(ch);
                prevWs = false;
            }
        }
        return sb.ToString();
    }

    private static string TruncateOnWordBoundary(string text, int maxLen)
    {
        if (text.Length <= maxLen)
        {
            return text;
        }
        int cut = Math.Max(1, maxLen - 1);
        int lastSpace = text.LastIndexOf(' ', cut);
        if (lastSpace >= maxLen / 2)
        {
            cut = lastSpace;
        }
        return text[..cut].TrimEnd(' ', ',', ';', ':') + "…";
    }
}
