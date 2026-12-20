using Handfast.WinUI.Interop;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.RegularExpressions;

namespace Handfast.WinUI.State;

/// <summary>
/// Builds a deterministic, privacy-redacted Markdown diagnostics summary suitable for bug reports
/// and enterprise support tickets without leaking certificates, device IDs, IPs, SFTP secrets,
/// phone numbers, or local user-profile directories.
/// </summary>
public static partial class DiagnosticsReportBuilder
{
    [GeneratedRegex(@"sftp://[^\s""'<>]+", RegexOptions.IgnoreCase | RegexOptions.CultureInvariant)]
    private static partial Regex SftpUriRegex();

    [GeneratedRegex(@"(?i)\b(?:password|passwd|secret|token|verification_key|sas)\s*[:=]\s*[^\s,;""']+")]
    private static partial Regex KeyValueSecretRegex();

    [GeneratedRegex(@"\b(?:[0-9A-Fa-f]{2}:){7,}[0-9A-Fa-f]{2}\b", RegexOptions.CultureInvariant)]
    private static partial Regex ColonFingerprintRegex();

    [GeneratedRegex(@"\b[0-9A-Fa-f]{64}\b", RegexOptions.CultureInvariant)]
    private static partial Regex Sha256HexRegex();

    [GeneratedRegex(@"\b[0-9A-Fa-f]{8}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{12}\b", RegexOptions.CultureInvariant)]
    private static partial Regex UuidRegex();

    [GeneratedRegex(@"\b(?=[0-9A-Za-z_-]*\d)[0-9A-Fa-f_-]{24,63}\b", RegexOptions.CultureInvariant)]
    private static partial Regex HexDeviceIdRegex();

    [GeneratedRegex(@"\b(?:(?:25[0-5]|2[0-4]\d|1?\d?\d)\.){3}(?:25[0-5]|2[0-4]\d|1?\d?\d)\b", RegexOptions.CultureInvariant)]
    private static partial Regex Ipv4Regex();

    [GeneratedRegex(@"\[[0-9A-Fa-f:]{3,45}\]|\b(?:[0-9A-Fa-f]{1,4}:){3,}[0-9A-Fa-f:]{1,24}\b", RegexOptions.CultureInvariant)]
    private static partial Regex Ipv6Regex();

    [GeneratedRegex(@"[A-Za-z]:\\Users\\[^\\\s""'<>|]+|/home/[^/\s""'<>|]+|/Users/[^/\s""'<>|]+", RegexOptions.IgnoreCase | RegexOptions.CultureInvariant)]
    private static partial Regex UserHomePathRegex();

    [GeneratedRegex(@"(?<!\w)\+\d[\d\s().-]{6,18}\d\b|(?<!\d[-T])\b(?:\(\d{2,4}\)\s*\d{3,4}[-\s]\d{3,5}|\d{3}[-\s]\d{3}[-\s]\d{4})\b|(?<![\w.-])\d{10,15}\b(?![\w.-])", RegexOptions.CultureInvariant)]
    private static partial Regex PhoneNumberRegex();

    /// <summary>
    /// Deterministically scrub secrets, hashes, device identifiers, IP endpoints, phone numbers,
    /// and user home paths from an arbitrary diagnostic line while preserving versions and ISO dates.
    /// </summary>
    public static string ScrubSensitiveText(
        string? input,
        string? userProfilePath = null,
        IReadOnlyList<string>? extraSecrets = null)
    {
        if (string.IsNullOrEmpty(input))
        {
            return string.Empty;
        }

        string text = input;

        if (extraSecrets is not null)
        {
            for (int i = 0; i < extraSecrets.Count; i++)
            {
                string secret = extraSecrets[i];
                if (!string.IsNullOrWhiteSpace(secret) && secret.Length >= 4)
                {
                    text = text.Replace(secret, "[REDACTED-SECRET]", StringComparison.OrdinalIgnoreCase);
                }
            }
        }

        if (!string.IsNullOrWhiteSpace(userProfilePath))
        {
            string trimmedHome = userProfilePath.TrimEnd('\\', '/');
            if (trimmedHome.Length >= 4)
            {
                text = text.Replace(trimmedHome, "<USER_HOME>", StringComparison.OrdinalIgnoreCase);
            }
        }

        text = SftpUriRegex().Replace(text, "sftp://[REDACTED-SFTP]");
        text = KeyValueSecretRegex().Replace(text, "[REDACTED-SECRET]");
        text = ColonFingerprintRegex().Replace(text, "[REDACTED-FINGERPRINT]");
        text = Sha256HexRegex().Replace(text, "[REDACTED-SHA256]");
        text = UuidRegex().Replace(text, "[REDACTED-DEVICE-ID]");
        text = HexDeviceIdRegex().Replace(text, "[REDACTED-DEVICE-ID]");
        text = Ipv4Regex().Replace(text, "[REDACTED-IPV4]");
        text = Ipv6Regex().Replace(text, "[REDACTED-IPV6]");
        text = UserHomePathRegex().Replace(text, "<USER_HOME>");
        text = PhoneNumberRegex().Replace(text, "[REDACTED-PHONE]");
        return text;
    }

    public static string BuildRedactedMarkdown(AppController controller, DoctorReport? doctor = null)
    {
        string userHome = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
        var extraSecrets = new List<string>(4);
        if (controller.CachedSftpCredentials is { } sftp)
        {
            if (!string.IsNullOrWhiteSpace(sftp.Password))
            {
                extraSecrets.Add(sftp.Password);
            }
            if (!string.IsNullOrWhiteSpace(sftp.User))
            {
                extraSecrets.Add(sftp.User);
            }
        }

        GuiSnapshot? snap = controller.Snapshot;
        if (snap is not null)
        {
            if (!string.IsNullOrWhiteSpace(snap.Status.Identity.DeviceId))
            {
                extraSecrets.Add(snap.Status.Identity.DeviceId);
            }
            if (!string.IsNullOrWhiteSpace(snap.Status.Identity.Fingerprint))
            {
                extraSecrets.Add(snap.Status.Identity.Fingerprint);
            }
            foreach (PairedDevice p in snap.Status.Paired)
            {
                if (!string.IsNullOrWhiteSpace(p.DeviceId))
                {
                    extraSecrets.Add(p.DeviceId);
                }
            }
        }

        string Scrub(string? s) => ScrubSensitiveText(s, userHome, extraSecrets);

        var sb = new StringBuilder(2048);
        sb.AppendLine("# Handfast Redacted Diagnostics Report");
        sb.AppendLine();
        sb.AppendLine($"- Generated (UTC): `{DateTimeOffset.UtcNow:yyyy-MM-ddTHH:mm:ssZ}`");
        sb.AppendLine($"- Host OS: `{RuntimeInformation.OSDescription}` (`{RuntimeInformation.OSArchitecture}`)");
        sb.AppendLine($"- Runtime: `{RuntimeInformation.FrameworkDescription}`");
        sb.AppendLine($"- UI Theme / Advanced: `{controller.Prefs.Theme}` / `advanced={controller.AdvancedMode}` / `tray={controller.TraySupported}`");
        sb.AppendLine($"- Data Directory: `{Scrub(controller.DataDir)}`");

        if (snap is null || controller.ConnectionKind != DaemonConnectionKind.Running)
        {
            sb.AppendLine($"- Daemon State: `{controller.ConnectionKind}`");
            if (!string.IsNullOrWhiteSpace(controller.ConnectionError))
            {
                sb.AppendLine($"- Connection Error: `{Scrub(controller.ConnectionError)}`");
            }
        }
        else
        {
            DaemonStatus st = snap.Status;
            int connectedPaired = st.Paired.Count(d => d.Connected);
            sb.AppendLine($"- Daemon State: `Running` (`v{st.Version}`, uptime `{FormattingHelpers.FormatUptime(st.UptimeSecs)}`, rev `{snap.Revision}`)");
            sb.AppendLine($"- Peers: `{st.Paired.Count}` paired (`{connectedPaired}` connected), `{st.PendingPairings.Count}` pending pairing, `{st.Transfers.Count}` active transfer(s)");
        }

        if (controller.ServiceInfo is { } svc)
        {
            string fw = svc.FirewallOk switch
            {
                true => "ok",
                false => "missing-rules",
                null => "unknown",
            };
            sb.AppendLine($"- Service & Firewall: `installed={svc.Installed}`, `running={svc.Running}`, `firewall={fw}`");
        }

        if (doctor is not null)
        {
            sb.AppendLine();
            sb.AppendLine($"## Doctor Checks (`healthy={doctor.Healthy}`)");
            if (doctor.StoreStats is { } stats)
            {
                sb.AppendLine($"- Store (`state.db`): `{FormattingHelpers.FormatByteSize(stats.FileBytes)}` (`devices={stats.DeviceCount}`, `paired={stats.PairedCount}`, `overrides={stats.PluginOverrideCount}`, `settings={stats.SettingCount}`, `compacted={stats.Compacted}`)");
            }
            foreach (DoctorCheckItem chk in doctor.Checks)
            {
                string badge = chk.IsHealthy ? "OK" : "WARN";
                sb.AppendLine($"- [{badge}] `{Scrub(chk.Name)}`: {Scrub(chk.EffectiveDetail)}");
            }
        }

        if (snap is not null)
        {
            IReadOnlyList<ResolvedPluginRow> rows = controller.ResolvePluginRows(null);
            int enabledCount = rows.Count(r => r.EffectiveEnabled);
            int unsupportedCount = rows.Count(r => !r.Slot.DesktopSupported);
            List<ResolvedPluginRow> faulted = rows.Where(r => !r.Slot.Healthy || !string.IsNullOrWhiteSpace(r.Slot.FailureReason)).ToList();

            sb.AppendLine();
            sb.AppendLine("## 31-Plugin Health Summary");
            sb.AppendLine($"- Roster: `{rows.Count}` total, `{enabledCount}` enabled, `{unsupportedCount}` OS-unsupported, `{faulted.Count}` faulted");
            foreach (ResolvedPluginRow f in faulted)
            {
                sb.AppendLine($"- Faulted `{f.Slot.Name}` (`healthy={f.Slot.Healthy}`): {Scrub(f.Slot.FailureReason ?? "unspecified fault")}");
            }
        }

        List<LogEntry> warnOrErr = controller.LogSnapshot.Entries
            .Where(e => FormattingHelpers.MatchesLogLevel(e.Level, LogLevelFilter.WarnPlus))
            .TakeLast(20)
            .ToList();

        sb.AppendLine();
        sb.AppendLine($"## Recent Warnings & Errors ({warnOrErr.Count})");
        if (warnOrErr.Count == 0)
        {
            sb.AppendLine("_No WARN or ERROR entries in current log tail._");
        }
        else
        {
            sb.AppendLine("```text");
            foreach (LogEntry entry in warnOrErr)
            {
                string line = !string.IsNullOrWhiteSpace(entry.Raw)
                    ? entry.Raw
                    : $"{entry.Timestamp} {entry.Level} {entry.Target}: {entry.Message}";
                sb.AppendLine(Scrub(line));
            }
            sb.AppendLine("```");
        }

        return sb.ToString().TrimEnd();
    }
}
