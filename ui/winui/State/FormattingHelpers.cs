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
}
