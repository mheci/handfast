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
                "Daemon health, TLS 1.3 identity, connected device telemetry, and host OS adapter readiness",
            NavWorkspace.Devices =>
                "Approve SAS pairing prompts, manage trusted certificate pins, and ping or ring peers",
            NavWorkspace.Share =>
                "Drop files anywhere to stream, push clipboard text or URLs, and monitor payload transfers",
            NavWorkspace.Messaging =>
                "Reply to mirrored phone notifications and browse or compose SMS/MMS conversations",
            NavWorkspace.Media =>
                "Control remote MPRIS playback, audio sinks, remote commands, SFTP storage, and contacts",
            NavWorkspace.RemoteInput =>
                "Drive remote cursor, scroll wheel, keyboard shortcuts, presentation laser, and screen lock",
            NavWorkspace.Plugins =>
                "Configure global defaults and live per-device inclusions across all 31 KDE Connect plugins",
            NavWorkspace.Settings =>
                "Manage daemon configuration, tray lifecycle, logon autostart, firewall rules, updates, and logs",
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
        ulong hours = secs / 3600;
        ulong mins = (secs % 3600) / 60;
        ulong rem = secs % 60;
        if (hours > 0)
        {
            return $"{hours}h {mins}m {rem}s";
        }
        if (mins > 0)
        {
            return $"{mins}m {rem}s";
        }
        return $"{rem}s";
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
            PluginCategory.All => "All (31)",
            PluginCategory.SharingStorage => "Sharing & Storage",
            PluginCategory.MessagingContacts => "Messaging & Contacts",
            PluginCategory.MediaAudio => "Media & Audio",
            PluginCategory.InputPresentation => "Input & Slides",
            PluginCategory.TelemetrySystem => "Telemetry & System",
            _ => "All",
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
