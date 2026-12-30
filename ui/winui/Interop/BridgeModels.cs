using Handfast.WinUI.State;
using System.Buffers;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.Json;
using System.Text.Json.Serialization;
using System.Text.Json.Serialization.Metadata;

namespace Handfast.WinUI.Interop;

/// <summary>
/// Shared JSON serializer options matching Rust <c>serde_json</c> wire encoding,
/// backed by source-generated <see cref="BridgeJsonContext"/> metadata (zero reflection).
/// </summary>
public static class BridgeJson
{
    public static JsonSerializerOptions Options => BridgeJsonContext.Default.Options;
}

/// <summary>
/// Strongly-typed value-type representation of a Rust 2-tuple <c>(TFirst, TSecond)</c>,
/// serialized by <c>serde_json</c> as a 2-element JSON array <c>[first, second]</c>.
/// </summary>
public readonly record struct Pair<TFirst, TSecond>(TFirst First, TSecond Second);

internal sealed class StringStringPairConverter : JsonConverter<Pair<string, string>>
{
    public override Pair<string, string> Read(
        ref Utf8JsonReader reader,
        Type typeToConvert,
        JsonSerializerOptions options)
    {
        if (reader.TokenType != JsonTokenType.StartArray)
        {
            throw new JsonException("Expected 2-element JSON array for (String, String) tuple.");
        }
        if (!reader.Read())
        {
            throw new JsonException("Unexpected EOF reading first tuple element.");
        }
        string first = reader.GetString() ?? string.Empty;
        if (!reader.Read())
        {
            throw new JsonException("Unexpected EOF reading second tuple element.");
        }
        string second = reader.GetString() ?? string.Empty;
        if (!reader.Read() || reader.TokenType != JsonTokenType.EndArray)
        {
            throw new JsonException("Expected end of 2-element JSON array.");
        }
        return new Pair<string, string>(first, second);
    }

    public override void Write(
        Utf8JsonWriter writer,
        Pair<string, string> value,
        JsonSerializerOptions options)
    {
        writer.WriteStartArray();
        writer.WriteStringValue(value.First);
        writer.WriteStringValue(value.Second);
        writer.WriteEndArray();
    }
}

internal sealed class StringBoolPairConverter : JsonConverter<Pair<string, bool>>
{
    public override Pair<string, bool> Read(
        ref Utf8JsonReader reader,
        Type typeToConvert,
        JsonSerializerOptions options)
    {
        if (reader.TokenType != JsonTokenType.StartArray)
        {
            throw new JsonException("Expected 2-element JSON array for (String, bool) tuple.");
        }
        if (!reader.Read())
        {
            throw new JsonException("Unexpected EOF reading first tuple element.");
        }
        string first = reader.GetString() ?? string.Empty;
        if (!reader.Read())
        {
            throw new JsonException("Unexpected EOF reading second tuple element.");
        }
        bool second = reader.GetBoolean();
        if (!reader.Read() || reader.TokenType != JsonTokenType.EndArray)
        {
            throw new JsonException("Expected end of 2-element JSON array.");
        }
        return new Pair<string, bool>(first, second);
    }

    public override void Write(
        Utf8JsonWriter writer,
        Pair<string, bool> value,
        JsonSerializerOptions options)
    {
        writer.WriteStartArray();
        writer.WriteStringValue(value.First);
        writer.WriteBooleanValue(value.Second);
        writer.WriteEndArray();
    }
}

internal sealed class StringTelemetryPairConverter : JsonConverter<Pair<string, DeviceTelemetry>>
{
    public override Pair<string, DeviceTelemetry> Read(
        ref Utf8JsonReader reader,
        Type typeToConvert,
        JsonSerializerOptions options)
    {
        if (reader.TokenType != JsonTokenType.StartArray)
        {
            throw new JsonException("Expected 2-element JSON array for (String, DeviceTelemetry) tuple.");
        }
        if (!reader.Read())
        {
            throw new JsonException("Unexpected EOF reading device ID.");
        }
        string first = reader.GetString() ?? string.Empty;
        if (!reader.Read())
        {
            throw new JsonException("Unexpected EOF reading DeviceTelemetry.");
        }
        DeviceTelemetry second = JsonSerializer.Deserialize(
            ref reader,
            BridgeJsonContext.Default.DeviceTelemetry) ?? new DeviceTelemetry();
        if (!reader.Read() || reader.TokenType != JsonTokenType.EndArray)
        {
            throw new JsonException("Expected end of 2-element JSON array.");
        }
        return new Pair<string, DeviceTelemetry>(first, second);
    }

    public override void Write(
        Utf8JsonWriter writer,
        Pair<string, DeviceTelemetry> value,
        JsonSerializerOptions options)
    {
        writer.WriteStartArray();
        writer.WriteStringValue(value.First);
        JsonSerializer.Serialize(writer, value.Second, BridgeJsonContext.Default.DeviceTelemetry);
        writer.WriteEndArray();
    }
}

internal sealed class StringDeviceOverridesPairConverter : JsonConverter<Pair<string, List<Pair<string, bool>>>>
{
    public override Pair<string, List<Pair<string, bool>>> Read(
        ref Utf8JsonReader reader,
        Type typeToConvert,
        JsonSerializerOptions options)
    {
        if (reader.TokenType != JsonTokenType.StartArray)
        {
            throw new JsonException("Expected 2-element JSON array for device overrides tuple.");
        }
        if (!reader.Read())
        {
            throw new JsonException("Unexpected EOF reading device ID.");
        }
        string deviceId = reader.GetString() ?? string.Empty;
        if (!reader.Read() || reader.TokenType != JsonTokenType.StartArray)
        {
            throw new JsonException("Expected array of [plugin, bool] pairs.");
        }

        var list = new List<Pair<string, bool>>();
        while (reader.Read() && reader.TokenType != JsonTokenType.EndArray)
        {
            if (reader.TokenType != JsonTokenType.StartArray)
            {
                throw new JsonException("Expected [plugin, bool] tuple array.");
            }
            if (!reader.Read())
            {
                throw new JsonException("Unexpected EOF reading plugin slug.");
            }
            string plugin = reader.GetString() ?? string.Empty;
            if (!reader.Read())
            {
                throw new JsonException("Unexpected EOF reading plugin enabled bool.");
            }
            bool enabled = reader.GetBoolean();
            if (!reader.Read() || reader.TokenType != JsonTokenType.EndArray)
            {
                throw new JsonException("Expected end of [plugin, bool] tuple array.");
            }
            list.Add(new Pair<string, bool>(plugin, enabled));
        }

        if (!reader.Read() || reader.TokenType != JsonTokenType.EndArray)
        {
            throw new JsonException("Expected end of device overrides tuple.");
        }
        return new Pair<string, List<Pair<string, bool>>>(deviceId, list);
    }

    public override void Write(
        Utf8JsonWriter writer,
        Pair<string, List<Pair<string, bool>>> value,
        JsonSerializerOptions options)
    {
        writer.WriteStartArray();
        writer.WriteStringValue(value.First);
        writer.WriteStartArray();
        for (int i = 0; i < value.Second.Count; i++)
        {
            Pair<string, bool> item = value.Second[i];
            writer.WriteStartArray();
            writer.WriteStringValue(item.First);
            writer.WriteBooleanValue(item.Second);
            writer.WriteEndArray();
        }
        writer.WriteEndArray();
        writer.WriteEndArray();
    }
}

/// <summary>Zero-allocation ack envelope for void FFI commands (<c>{"ok":true,"data":{}}</c>).</summary>
internal readonly record struct BridgeAckEnvelope
{
    [JsonPropertyName("ok")] public bool Ok { get; init; }
    [JsonPropertyName("error")] public string? Error { get; init; }
}

/// <summary>Zero-allocation typed envelope for FFI queries (<c>{"ok":true,"data":...}</c>).</summary>
internal readonly record struct BridgeEnvelope<TData>
{
    [JsonPropertyName("ok")] public bool Ok { get; init; }
    [JsonPropertyName("error")] public string? Error { get; init; }
    [JsonPropertyName("data")] public TData? Data { get; init; }
}

internal readonly record struct SingleInstancePayload
{
    [JsonPropertyName("is_primary")] public bool IsPrimary { get; init; }
}

internal readonly record struct TrayStartPayload
{
    [JsonPropertyName("supported")] public bool Supported { get; init; }
}

internal readonly record struct TrayDrainPayload
{
    [JsonPropertyName("events")] public List<TrayEventDto>? Events { get; init; }
}

internal readonly record struct PairRequestPayload
{
    [JsonPropertyName("verification_key")] public string? VerificationKey { get; init; }
}

internal readonly record struct ShareFilePayload
{
    [JsonPropertyName("bytes")] public ulong Bytes { get; init; }
}

internal readonly record struct SaveConfigPayload
{
    [JsonPropertyName("restart_required")] public bool RestartRequired { get; init; }
}

internal readonly record struct SftpCredentialsPayload
{
    [JsonPropertyName("credentials")] public SftpCredentials? Credentials { get; init; }
}

internal readonly record struct LoadGuiPrefsPayload
{
    [JsonPropertyName("prefs")] public GuiPrefs? Prefs { get; init; }
}

internal readonly record struct InstallServicePayload
{
    [JsonPropertyName("notes")] public List<string>? Notes { get; init; }
}

[JsonSourceGenerationOptions(
    PropertyNameCaseInsensitive = false,
    DefaultIgnoreCondition = JsonIgnoreCondition.Never,
    Converters =
    [
        typeof(StringStringPairConverter),
        typeof(StringBoolPairConverter),
        typeof(StringTelemetryPairConverter),
        typeof(StringDeviceOverridesPairConverter),
    ])]
[JsonSerializable(typeof(BridgeAckEnvelope), TypeInfoPropertyName = "BridgeAckEnvelope")]
[JsonSerializable(typeof(BridgeEnvelope<SingleInstancePayload>), TypeInfoPropertyName = "SingleInstanceEnvelope")]
[JsonSerializable(typeof(BridgeEnvelope<TrayStartPayload>), TypeInfoPropertyName = "TrayStartEnvelope")]
[JsonSerializable(typeof(BridgeEnvelope<TrayDrainPayload>), TypeInfoPropertyName = "TrayDrainEnvelope")]
[JsonSerializable(typeof(BridgeEnvelope<TrayWaitResult>), TypeInfoPropertyName = "TrayWaitEnvelope")]
[JsonSerializable(typeof(BridgeEnvelope<GuiSnapshotResult>), TypeInfoPropertyName = "GuiSnapshotEnvelope")]
[JsonSerializable(typeof(BridgeEnvelope<GuiSnapshotIfChangedResult>), TypeInfoPropertyName = "GuiSnapshotIfChangedEnvelope")]
[JsonSerializable(typeof(BridgeEnvelope<PairRequestPayload>), TypeInfoPropertyName = "PairRequestEnvelope")]
[JsonSerializable(typeof(BridgeEnvelope<ShareFilePayload>), TypeInfoPropertyName = "ShareFileEnvelope")]
[JsonSerializable(typeof(BridgeEnvelope<SaveConfigPayload>), TypeInfoPropertyName = "SaveConfigEnvelope")]
[JsonSerializable(typeof(BridgeEnvelope<SftpCredentialsPayload>), TypeInfoPropertyName = "SftpCredentialsEnvelope")]
[JsonSerializable(typeof(BridgeEnvelope<LoadGuiPrefsPayload>), TypeInfoPropertyName = "LoadGuiPrefsEnvelope")]
[JsonSerializable(typeof(BridgeEnvelope<LogTailSnapshot>), TypeInfoPropertyName = "LogTailEnvelope")]
[JsonSerializable(typeof(BridgeEnvelope<ServiceStatusInfo>), TypeInfoPropertyName = "ServiceStatusEnvelope")]
[JsonSerializable(typeof(BridgeEnvelope<InstallServicePayload>), TypeInfoPropertyName = "InstallServiceEnvelope")]
[JsonSerializable(typeof(BridgeEnvelope<UpdateCheckInfo>), TypeInfoPropertyName = "UpdateCheckEnvelope")]
[JsonSerializable(typeof(BridgeEnvelope<UpdateApplyInfo>), TypeInfoPropertyName = "UpdateApplyEnvelope")]
[JsonSerializable(typeof(BridgeEnvelope<DoctorReport>), TypeInfoPropertyName = "DoctorReportEnvelope")]
[JsonSerializable(typeof(TraySnapshotDto))]
[JsonSerializable(typeof(TrayWaitResult))]
[JsonSerializable(typeof(TrayEventDto))]
[JsonSerializable(typeof(List<TrayEventDto>))]
[JsonSerializable(typeof(GuiSnapshotResult))]
[JsonSerializable(typeof(GuiSnapshotIfChangedResult))]
[JsonSerializable(typeof(GuiSnapshot))]
[JsonSerializable(typeof(DeviceTelemetry))]
[JsonSerializable(typeof(SaveConfigRequest))]
[JsonSerializable(typeof(GuiPrefs))]
[JsonSerializable(typeof(SftpCredentials))]
[JsonSerializable(typeof(LogTailSnapshot))]
[JsonSerializable(typeof(ServiceStatusInfo))]
[JsonSerializable(typeof(UpdateCheckInfo))]
[JsonSerializable(typeof(UpdateApplyInfo))]
[JsonSerializable(typeof(DoctorReport))]
[JsonSerializable(typeof(Pair<string, string>))]
[JsonSerializable(typeof(Pair<string, bool>))]
[JsonSerializable(typeof(Pair<string, DeviceTelemetry>))]
[JsonSerializable(typeof(Pair<string, List<Pair<string, bool>>>))]
[JsonSerializable(typeof(List<Pair<string, bool>>))]
[JsonSerializable(typeof(List<string>))]
internal partial class BridgeJsonContext : JsonSerializerContext;

/// <summary>Exception thrown when a native <c>handfast_daemon.dll</c> bridge call fails.</summary>
public sealed class HandfastBridgeException : Exception
{
    public HandfastBridgeException(string message) : base(message) { }
    public HandfastBridgeException(string message, Exception inner) : base(message, inner) { }
}

// ---------------------------------------------------------------------------
// Daemon status, enriched GuiSnapshot & host configuration
// ---------------------------------------------------------------------------

public sealed record GuiSnapshotResult
{
    /// <summary><c>"running"</c>, <c>"stopped"</c>, or <c>"unreachable"</c>.</summary>
    [JsonPropertyName("daemon_state")] public string DaemonState { get; set; } = "stopped";
    [JsonPropertyName("error")] public string? Error { get; set; }
    [JsonPropertyName("snapshot")] public GuiSnapshot? Snapshot { get; set; }
    /// <summary>True if the running daemon only answered legacy <c>Status</c> (no enriched telemetry).</summary>
    [JsonPropertyName("legacy_fallback")] public bool LegacyFallback { get; set; }
}

/// <summary>
/// Zero-heap-allocation conditional revision-gated snapshot poll result (<c>"op": "gui_snapshot_if_changed"</c>).
/// When <see cref="Changed"/> is <c>false</c>, <see cref="Snapshot"/> is <c>null</c> and only
/// <see cref="Revision"/> and <see cref="UptimeSecs"/> are returned (~147 UTF-8 bytes vs ~32 KiB).
/// </summary>
public readonly record struct GuiSnapshotIfChangedResult
{
    public GuiSnapshotIfChangedResult()
    {
    }

    [System.Runtime.CompilerServices.MethodImpl(System.Runtime.CompilerServices.MethodImplOptions.AggressiveInlining)]
    internal GuiSnapshotIfChangedResult(
        string daemonState,
        string? error,
        ulong revision,
        ulong uptimeSecs,
        bool changed,
        GuiSnapshot? snapshot,
        bool legacyFallback)
    {
        DaemonState = daemonState;
        Error = error;
        Revision = revision;
        UptimeSecs = uptimeSecs;
        Changed = changed;
        Snapshot = snapshot;
        LegacyFallback = legacyFallback;
    }

    /// <summary><c>"running"</c>, <c>"stopped"</c>, or <c>"unreachable"</c>.</summary>
    [JsonPropertyName("daemon_state")] public string DaemonState { get; init; } = "stopped";
    [JsonPropertyName("error")] public string? Error { get; init; } = null;
    [JsonPropertyName("revision")] public ulong Revision { get; init; } = 0;
    [JsonPropertyName("uptime_secs")] public ulong UptimeSecs { get; init; } = 0;
    [JsonPropertyName("changed")] public bool Changed { get; init; } = true;
    [JsonPropertyName("snapshot")] public GuiSnapshot? Snapshot { get; init; } = null;
    [JsonPropertyName("legacy_fallback")] public bool LegacyFallback { get; init; } = false;
}

internal sealed record CachedDevicePluginRowsEntry(string ScopeDeviceId, IReadOnlyList<ResolvedPluginRow> Rows);

public sealed record GuiSnapshot
{
    public GuiSnapshot()
    {
        Status = new DaemonStatus();
        Telemetry = [];
        RosterPlugins = [];
        GlobalPluginOverrides = [];
        DevicePluginOverrides = [];
        Config = new DaemonConfigSnapshot();
    }

    internal GuiSnapshot(
        ulong revision,
        DaemonStatus status,
        List<Pair<string, DeviceTelemetry>> telemetry,
        List<PluginSlotStatus> rosterPlugins,
        List<Pair<string, bool>> globalPluginOverrides,
        List<Pair<string, List<Pair<string, bool>>>> devicePluginOverrides,
        DaemonConfigSnapshot config)
    {
        Revision = revision;
        Status = status;
        Telemetry = telemetry;
        RosterPlugins = rosterPlugins;
        GlobalPluginOverrides = globalPluginOverrides;
        DevicePluginOverrides = devicePluginOverrides;
        Config = config;
    }

    [JsonPropertyName("revision")] public ulong Revision { get; set; }
    [JsonPropertyName("status")] public DaemonStatus Status { get; set; }
    [JsonPropertyName("telemetry")] public List<Pair<string, DeviceTelemetry>> Telemetry { get; set; }
    [JsonPropertyName("roster_plugins")] public List<PluginSlotStatus> RosterPlugins { get; set; }
    [JsonPropertyName("global_plugin_overrides")] public List<Pair<string, bool>> GlobalPluginOverrides { get; set; }
    [JsonPropertyName("device_plugin_overrides")] public List<Pair<string, List<Pair<string, bool>>>> DevicePluginOverrides { get; set; }
    [JsonPropertyName("config")] public DaemonConfigSnapshot Config { get; set; }

    // Lock-free lazy memoized 31-plugin resolution slots attached to this immutable snapshot instance.
    [JsonIgnore] internal IReadOnlyList<ResolvedPluginRow>? CachedGlobalPluginRows;
    [JsonIgnore] internal CachedDevicePluginRowsEntry? CachedDevicePluginRows;

    public DeviceTelemetry? TelemetryFor(string? deviceId)
    {
        if (string.IsNullOrEmpty(deviceId)) return null;
        ReadOnlySpan<Pair<string, DeviceTelemetry>> span = CollectionsMarshal.AsSpan(Telemetry);
        for (int i = 0; i < span.Length; i++)
        {
            if (string.Equals(span[i].First, deviceId, StringComparison.Ordinal))
            {
                return span[i].Second;
            }
        }
        return null;
    }

    public bool? GlobalOverrideFor(string pluginName)
    {
        ReadOnlySpan<Pair<string, bool>> span = CollectionsMarshal.AsSpan(GlobalPluginOverrides);
        for (int i = 0; i < span.Length; i++)
        {
            if (string.Equals(span[i].First, pluginName, StringComparison.Ordinal))
            {
                return span[i].Second;
            }
        }
        return null;
    }

    public List<Pair<string, bool>>? DeviceOverridesListFor(string deviceId)
    {
        ReadOnlySpan<Pair<string, List<Pair<string, bool>>>> span = CollectionsMarshal.AsSpan(DevicePluginOverrides);
        for (int i = 0; i < span.Length; i++)
        {
            if (string.Equals(span[i].First, deviceId, StringComparison.Ordinal))
            {
                return span[i].Second;
            }
        }
        return null;
    }

    public bool? DeviceOverrideFor(string deviceId, string pluginName)
    {
        List<Pair<string, bool>>? list = DeviceOverridesListFor(deviceId);
        if (list is null)
        {
            return null;
        }
        ReadOnlySpan<Pair<string, bool>> span = CollectionsMarshal.AsSpan(list);
        for (int i = 0; i < span.Length; i++)
        {
            if (string.Equals(span[i].First, pluginName, StringComparison.Ordinal))
            {
                return span[i].Second;
            }
        }
        return null;
    }
}

public sealed record DaemonStatus
{
    public DaemonStatus()
    {
        Identity = new IdentitySummary();
        Connected = [];
        Paired = [];
        PendingPairings = [];
        Transfers = [];
    }

    internal DaemonStatus(
        string version,
        uint pid,
        ulong uptimeSecs,
        IdentitySummary identity,
        string incomingDir,
        List<DeviceSummary> connected,
        List<PairedDevice> paired,
        List<PairingSummary> pendingPairings,
        List<TransferSummary> transfers,
        bool truncated)
    {
        Version = version;
        Pid = pid;
        UptimeSecs = uptimeSecs;
        Identity = identity;
        IncomingDir = incomingDir;
        Connected = connected;
        Paired = paired;
        PendingPairings = pendingPairings;
        Transfers = transfers;
        Truncated = truncated;
    }

    [JsonPropertyName("version")] public string Version { get; set; } = "";
    [JsonPropertyName("pid")] public uint Pid { get; set; }
    [JsonPropertyName("uptime_secs")] public ulong UptimeSecs { get; set; }
    [JsonPropertyName("identity")] public IdentitySummary Identity { get; set; }
    [JsonPropertyName("incoming_dir")] public string IncomingDir { get; set; } = "";
    [JsonPropertyName("connected")] public List<DeviceSummary> Connected { get; set; }
    [JsonPropertyName("paired")] public List<PairedDevice> Paired { get; set; }
    [JsonPropertyName("pending_pairings")] public List<PairingSummary> PendingPairings { get; set; }
    [JsonPropertyName("transfers")] public List<TransferSummary> Transfers { get; set; }
    [JsonPropertyName("truncated")] public bool Truncated { get; set; }
}

public sealed record IdentitySummary
{
    [JsonPropertyName("device_id")] public string DeviceId { get; set; } = "";
    [JsonPropertyName("device_name")] public string DeviceName { get; set; } = "";
    [JsonPropertyName("device_type")] public string DeviceType { get; set; } = "desktop";
    [JsonPropertyName("fingerprint")] public string Fingerprint { get; set; } = "";
    [JsonPropertyName("tcp_port")] public ushort TcpPort { get; set; }
}

public sealed record DeviceSummary
{
    [JsonPropertyName("device_id")] public string DeviceId { get; set; } = "";
    [JsonPropertyName("device_name")] public string DeviceName { get; set; } = "";
    [JsonPropertyName("device_type")] public string DeviceType { get; set; } = "";
    [JsonPropertyName("connected")] public bool Connected { get; set; }
}

public sealed record PairedDevice
{
    [JsonPropertyName("device_id")] public string DeviceId { get; set; } = "";
    [JsonPropertyName("device_name")] public string DeviceName { get; set; } = "";
    [JsonPropertyName("device_type")] public string DeviceType { get; set; } = "";
    [JsonPropertyName("connected")] public bool Connected { get; set; }
}

public sealed record PairingSummary
{
    [JsonPropertyName("device_id")] public string DeviceId { get; set; } = "";
    [JsonPropertyName("device_name")] public string DeviceName { get; set; } = "";
    [JsonPropertyName("fingerprint")] public string Fingerprint { get; set; } = "";
    [JsonPropertyName("verification_key")] public string? VerificationKey { get; set; }
}

public sealed record TransferSummary
{
    [JsonPropertyName("device_id")] public string DeviceId { get; set; } = "";
    [JsonPropertyName("transfer_id")] public ulong TransferId { get; set; }
    [JsonPropertyName("bytes")] public ulong Bytes { get; set; }
    [JsonPropertyName("total")] public ulong? Total { get; set; }
    [JsonPropertyName("filename")] public string? Filename { get; set; }
    [JsonPropertyName("direction")] public string? Direction { get; set; }
}

public sealed record RunCommandEntry
{
    [JsonPropertyName("key")] public string Key { get; set; } = "";
    [JsonPropertyName("name")] public string Name { get; set; } = "";
    [JsonPropertyName("command")] public string Command { get; set; } = "";
}

public sealed record DaemonConfigSnapshot
{
    public DaemonConfigSnapshot()
    {
        RunCommands = [];
        SendNotificationsApps = [];
    }

    internal DaemonConfigSnapshot(
        string? configuredDeviceName,
        string? configuredIncomingDir,
        List<RunCommandEntry> runCommands,
        List<string> sendNotificationsApps,
        string? contactsDirectory,
        bool mmTelephonyEnabled,
        string configFile,
        string logFile)
    {
        ConfiguredDeviceName = configuredDeviceName;
        ConfiguredIncomingDir = configuredIncomingDir;
        RunCommands = runCommands;
        SendNotificationsApps = sendNotificationsApps;
        ContactsDirectory = contactsDirectory;
        MmTelephonyEnabled = mmTelephonyEnabled;
        ConfigFile = configFile;
        LogFile = logFile;
    }

    [JsonPropertyName("configured_device_name")] public string? ConfiguredDeviceName { get; set; }
    [JsonPropertyName("configured_incoming_dir")] public string? ConfiguredIncomingDir { get; set; }
    [JsonPropertyName("run_commands")] public List<RunCommandEntry> RunCommands { get; set; }
    [JsonPropertyName("send_notifications_apps")] public List<string> SendNotificationsApps { get; set; }
    [JsonPropertyName("contacts_directory")] public string? ContactsDirectory { get; set; }
    [JsonPropertyName("mmtelephony_enabled")] public bool MmTelephonyEnabled { get; set; }
    [JsonPropertyName("config_file")] public string ConfigFile { get; set; } = "";
    [JsonPropertyName("log_file")] public string LogFile { get; set; } = "";

    public bool ContentEquals(DaemonConfigSnapshot? other)
    {
        if (other is null) return false;
        if (ReferenceEquals(this, other)) return true;
        if (MmTelephonyEnabled != other.MmTelephonyEnabled
            || !string.Equals(ConfiguredDeviceName, other.ConfiguredDeviceName, StringComparison.Ordinal)
            || !string.Equals(ConfiguredIncomingDir, other.ConfiguredIncomingDir, StringComparison.Ordinal)
            || !string.Equals(ContactsDirectory, other.ContactsDirectory, StringComparison.Ordinal)
            || RunCommands.Count != other.RunCommands.Count
            || SendNotificationsApps.Count != other.SendNotificationsApps.Count)
        {
            return false;
        }

        for (int i = 0; i < RunCommands.Count; i++)
        {
            if (RunCommands[i] != other.RunCommands[i])
            {
                return false;
            }
        }

        for (int i = 0; i < SendNotificationsApps.Count; i++)
        {
            if (!string.Equals(SendNotificationsApps[i], other.SendNotificationsApps[i], StringComparison.Ordinal))
            {
                return false;
            }
        }

        return true;
    }
}

public sealed record SaveConfigRequest
{
    [JsonPropertyName("device_name")] public string? DeviceName { get; set; }
    [JsonPropertyName("incoming_dir")] public string? IncomingDir { get; set; }
    [JsonPropertyName("run_commands")] public List<RunCommandEntry> RunCommands { get; set; } = [];
    [JsonPropertyName("send_notifications_apps")] public List<string> SendNotificationsApps { get; set; } = [];
    [JsonPropertyName("contacts_directory")] public string? ContactsDirectory { get; set; }
    [JsonPropertyName("mmtelephony_enabled")] public bool MmTelephonyEnabled { get; set; }
}

// ---------------------------------------------------------------------------
// Per-device live telemetry & 31-plugin status (handfast-runtime::telemetry)
// ---------------------------------------------------------------------------

public sealed record DeviceTelemetry
{
    public DeviceTelemetry()
    {
        Players = [];
        Sinks = [];
        Commands = [];
        Notifications = [];
        Sms = new SmsTelemetry();
        Contacts = new ContactsTelemetry();
        Sftp = new SftpTelemetry();
        Plugins = [];
    }

    internal DeviceTelemetry(
        BatteryTelemetry? battery,
        ConnectivityTelemetry? connectivity,
        List<RemotePlayerTelemetry> players,
        List<RemoteSinkTelemetry> sinks,
        List<RemoteCommandItem> commands,
        List<NotificationTelemetry> notifications,
        SmsTelemetry sms,
        ContactsTelemetry contacts,
        SftpTelemetry sftp,
        bool? peerLocked,
        bool remoteKeyboardReady,
        bool inputShareGranted,
        List<PluginSlotStatus> plugins)
    {
        Battery = battery;
        Connectivity = connectivity;
        Players = players;
        Sinks = sinks;
        Commands = commands;
        Notifications = notifications;
        Sms = sms;
        Contacts = contacts;
        Sftp = sftp;
        PeerLocked = peerLocked;
        RemoteKeyboardReady = remoteKeyboardReady;
        InputShareGranted = inputShareGranted;
        Plugins = plugins;
    }

    [JsonPropertyName("battery")] public BatteryTelemetry? Battery { get; set; }
    [JsonPropertyName("connectivity")] public ConnectivityTelemetry? Connectivity { get; set; }
    [JsonPropertyName("players")] public List<RemotePlayerTelemetry> Players { get; set; }
    [JsonPropertyName("sinks")] public List<RemoteSinkTelemetry> Sinks { get; set; }
    [JsonPropertyName("commands")] public List<RemoteCommandItem> Commands { get; set; }
    [JsonPropertyName("notifications")] public List<NotificationTelemetry> Notifications { get; set; }
    [JsonPropertyName("sms")] public SmsTelemetry Sms { get; set; }
    [JsonPropertyName("contacts")] public ContactsTelemetry Contacts { get; set; }
    [JsonPropertyName("sftp")] public SftpTelemetry Sftp { get; set; }
    [JsonPropertyName("peer_locked")] public bool? PeerLocked { get; set; }
    [JsonPropertyName("remote_keyboard_ready")] public bool RemoteKeyboardReady { get; set; }
    [JsonPropertyName("input_share_granted")] public bool InputShareGranted { get; set; }
    [JsonPropertyName("plugins")] public List<PluginSlotStatus> Plugins { get; set; }
}

public sealed record BatteryTelemetry
{
    [JsonPropertyName("charge")] public int? Charge { get; set; }
    [JsonPropertyName("charging")] public bool Charging { get; set; }
    [JsonPropertyName("threshold_event")] public int ThresholdEvent { get; set; }
}

public sealed record ConnectivityTelemetry
{
    public ConnectivityTelemetry() => Subscriptions = [];
    internal ConnectivityTelemetry(List<SignalSubscription> subscriptions) => Subscriptions = subscriptions;

    [JsonPropertyName("subscriptions")] public List<SignalSubscription> Subscriptions { get; set; }
}

public sealed record SignalSubscription
{
    [JsonPropertyName("slot_id")] public string SlotId { get; set; } = "";
    [JsonPropertyName("network_type")] public string NetworkType { get; set; } = "";
    [JsonPropertyName("signal_strength")] public byte SignalStrength { get; set; }
}

public sealed record RemotePlayerTelemetry
{
    [JsonPropertyName("player")] public string Player { get; set; } = "";
    [JsonPropertyName("title")] public string? Title { get; set; }
    [JsonPropertyName("artist")] public string? Artist { get; set; }
    [JsonPropertyName("album")] public string? Album { get; set; }
    [JsonPropertyName("is_playing")] public bool IsPlaying { get; set; }
    [JsonPropertyName("pos_ms")] public long PosMs { get; set; }
    [JsonPropertyName("length_ms")] public long LengthMs { get; set; }
    [JsonPropertyName("volume")] public byte? Volume { get; set; }
    [JsonPropertyName("can_play")] public bool CanPlay { get; set; }
    [JsonPropertyName("can_pause")] public bool CanPause { get; set; }
    [JsonPropertyName("can_go_next")] public bool CanGoNext { get; set; }
    [JsonPropertyName("can_go_previous")] public bool CanGoPrevious { get; set; }
    [JsonPropertyName("can_seek")] public bool CanSeek { get; set; }
    [JsonPropertyName("loop_status")] public string? LoopStatus { get; set; }
    [JsonPropertyName("shuffle")] public bool? Shuffle { get; set; }
}

public sealed record RemoteSinkTelemetry
{
    [JsonPropertyName("name")] public string Name { get; set; } = "";
    [JsonPropertyName("description")] public string? Description { get; set; }
    [JsonPropertyName("volume")] public byte? Volume { get; set; }
    [JsonPropertyName("max_volume")] public uint MaxVolume { get; set; } = 100;
    [JsonPropertyName("muted")] public bool Muted { get; set; }
    [JsonPropertyName("enabled")] public bool Enabled { get; set; }
}

public sealed record RemoteCommandItem
{
    [JsonPropertyName("key")] public string Key { get; set; } = "";
    [JsonPropertyName("name")] public string Name { get; set; } = "";
    [JsonPropertyName("command")] public string Command { get; set; } = "";
}

public sealed record NotificationTelemetry
{
    public NotificationTelemetry() => Actions = [];

    internal NotificationTelemetry(
        string id,
        string appName,
        string title,
        string text,
        bool dismissable,
        string? replyId,
        IReadOnlyList<string> actions,
        bool silent)
    {
        Id = id;
        AppName = appName;
        Title = title;
        Text = text;
        Dismissable = dismissable;
        ReplyId = replyId;
        Actions = actions;
        Silent = silent;
    }

    [JsonPropertyName("id")] public string Id { get; set; } = "";
    [JsonPropertyName("app_name")] public string AppName { get; set; } = "";
    [JsonPropertyName("title")] public string Title { get; set; } = "";
    [JsonPropertyName("text")] public string Text { get; set; } = "";
    [JsonPropertyName("dismissable")] public bool Dismissable { get; set; }
    [JsonPropertyName("reply_id")] public string? ReplyId { get; set; }
    [JsonPropertyName("actions")] public IReadOnlyList<string> Actions { get; set; }
    [JsonPropertyName("silent")] public bool Silent { get; set; }
}

public sealed record SmsTelemetry
{
    public SmsTelemetry()
    {
        Conversations = [];
        Messages = [];
    }

    internal SmsTelemetry(List<SmsConversationSummary> conversations, List<SmsMessageItem> messages)
    {
        Conversations = conversations;
        Messages = messages;
    }

    [JsonPropertyName("conversations")] public List<SmsConversationSummary> Conversations { get; set; }
    [JsonPropertyName("messages")] public List<SmsMessageItem> Messages { get; set; }
}

public sealed record SmsConversationSummary
{
    public SmsConversationSummary() => Addresses = [];

    internal SmsConversationSummary(
        long threadId,
        IReadOnlyList<string> addresses,
        long? lastMessageId,
        string? snippet,
        long? timestampMs,
        long? unread)
    {
        ThreadId = threadId;
        Addresses = addresses;
        LastMessageId = lastMessageId;
        Snippet = snippet;
        TimestampMs = timestampMs;
        Unread = unread;
    }

    [JsonPropertyName("thread_id")] public long ThreadId { get; set; }
    [JsonPropertyName("addresses")] public IReadOnlyList<string> Addresses { get; set; }
    [JsonPropertyName("last_message_id")] public long? LastMessageId { get; set; }
    [JsonPropertyName("snippet")] public string? Snippet { get; set; }
    [JsonPropertyName("timestamp_ms")] public long? TimestampMs { get; set; }
    [JsonPropertyName("unread")] public long? Unread { get; set; }
}

public sealed record SmsMessageItem
{
    public SmsMessageItem()
    {
        Addresses = [];
        Attachments = [];
    }

    internal SmsMessageItem(
        long? id,
        long threadId,
        string? address,
        IReadOnlyList<string> addresses,
        string body,
        long? dateMs,
        bool sent,
        IReadOnlyList<SmsAttachmentTelemetry> attachments)
    {
        Id = id;
        ThreadId = threadId;
        Address = address;
        Addresses = addresses;
        Body = body;
        DateMs = dateMs;
        Sent = sent;
        Attachments = attachments;
    }

    [JsonPropertyName("id")] public long? Id { get; set; }
    [JsonPropertyName("thread_id")] public long ThreadId { get; set; }
    [JsonPropertyName("address")] public string? Address { get; set; }
    [JsonPropertyName("addresses")] public IReadOnlyList<string> Addresses { get; set; }
    [JsonPropertyName("body")] public string Body { get; set; } = "";
    [JsonPropertyName("date_ms")] public long? DateMs { get; set; }
    [JsonPropertyName("sent")] public bool Sent { get; set; }
    [JsonPropertyName("attachments")] public IReadOnlyList<SmsAttachmentTelemetry> Attachments { get; set; }
}

public sealed record SmsAttachmentTelemetry
{
    [JsonPropertyName("part_id")] public long PartId { get; set; }
    [JsonPropertyName("mime_type")] public string? MimeType { get; set; }
    [JsonPropertyName("unique_identifier")] public string UniqueIdentifier { get; set; } = "";
}

public sealed record ContactsTelemetry
{
    public ContactsTelemetry() => Contacts = [];

    internal ContactsTelemetry(int totalReported, List<ContactSummary> contacts)
    {
        TotalReported = totalReported;
        Contacts = contacts;
    }

    [JsonPropertyName("total_reported")] public int TotalReported { get; set; }
    [JsonPropertyName("contacts")] public List<ContactSummary> Contacts { get; set; }
}

public sealed record ContactSummary
{
    public ContactSummary()
    {
        Phones = [];
        Emails = [];
    }

    internal ContactSummary(string uid, string fullName, IReadOnlyList<string> phones, IReadOnlyList<string> emails)
    {
        Uid = uid;
        FullName = fullName;
        Phones = phones;
        Emails = emails;
    }

    [JsonPropertyName("uid")] public string Uid { get; set; } = "";
    [JsonPropertyName("full_name")] public string FullName { get; set; } = "";
    [JsonPropertyName("phones")] public IReadOnlyList<string> Phones { get; set; }
    [JsonPropertyName("emails")] public IReadOnlyList<string> Emails { get; set; }
}

public sealed record SftpTelemetry
{
    public SftpTelemetry() => Paths = [];

    internal SftpTelemetry(
        bool running,
        string? host,
        ushort? port,
        string? user,
        List<Pair<string, string>> paths,
        string? lastError)
    {
        Running = running;
        Host = host;
        Port = port;
        User = user;
        Paths = paths;
        LastError = lastError;
    }

    [JsonPropertyName("running")] public bool Running { get; set; }
    [JsonPropertyName("host")] public string? Host { get; set; }
    [JsonPropertyName("port")] public ushort? Port { get; set; }
    [JsonPropertyName("user")] public string? User { get; set; }
    [JsonPropertyName("paths")] public List<Pair<string, string>> Paths { get; set; }
    [JsonPropertyName("last_error")] public string? LastError { get; set; }
}

public sealed record SftpCredentials
{
    [JsonPropertyName("host")] public string? Host { get; set; }
    [JsonPropertyName("port")] public ushort Port { get; set; }
    [JsonPropertyName("user")] public string User { get; set; } = "";
    [JsonPropertyName("password")] public string Password { get; set; } = "";
    [JsonPropertyName("paths")] public List<Pair<string, string>> Paths { get; set; } = [];

    public string BuildSftpUri()
    {
        string hostPart = string.IsNullOrWhiteSpace(Host) ? "127.0.0.1" : Host;
        string pathPart = Paths.Count > 0 ? Paths[0].Second : "/";
        return $"sftp://{User}@{hostPart}:{Port}{pathPart}";
    }
}

public sealed record PluginSlotStatus
{
    public PluginSlotStatus()
    {
        Incoming = [];
        Outgoing = [];
    }

    internal PluginSlotStatus(
        string name,
        string summary,
        bool enabled,
        bool healthy,
        bool desktopSupported,
        string requirement,
        IReadOnlyList<string> incoming,
        IReadOnlyList<string> outgoing,
        string? failureReason)
    {
        Name = name;
        Summary = summary;
        Enabled = enabled;
        Healthy = healthy;
        DesktopSupported = desktopSupported;
        Requirement = requirement;
        Incoming = incoming;
        Outgoing = outgoing;
        FailureReason = failureReason;
    }

    [JsonPropertyName("name")] public string Name { get; set; } = "";
    [JsonPropertyName("summary")] public string Summary { get; set; } = "";
    [JsonPropertyName("enabled")] public bool Enabled { get; set; }
    [JsonPropertyName("healthy")] public bool Healthy { get; set; }
    [JsonPropertyName("desktop_supported")] public bool DesktopSupported { get; set; }
    [JsonPropertyName("requirement")] public string Requirement { get; set; } = "none";
    [JsonPropertyName("incoming")] public IReadOnlyList<string> Incoming { get; set; }
    [JsonPropertyName("outgoing")] public IReadOnlyList<string> Outgoing { get; set; }
    [JsonPropertyName("failure_reason")] public string? FailureReason { get; set; }
}

// ---------------------------------------------------------------------------
// GUI preferences (gui.toml), live logs, service, firewall & updates
// ---------------------------------------------------------------------------

public sealed record GuiPrefs
{
    /// <summary><c>"dark"</c>, <c>"light"</c>, or <c>"system"</c>.</summary>
    [JsonPropertyName("theme")] public string Theme { get; set; } = "system";
    [JsonPropertyName("close_to_tray")] public bool CloseToTray { get; set; } = true;
    [JsonPropertyName("start_minimized")] public bool StartMinimized { get; set; } = false;
    [JsonPropertyName("auto_start_daemon")] public bool AutoStartDaemon { get; set; } = true;
    [JsonPropertyName("desktop_alerts")] public bool DesktopAlerts { get; set; } = true;
    [JsonPropertyName("poll_ms_visible")] public ulong PollMsVisible { get; set; } = 1000;
    [JsonPropertyName("poll_ms_hidden")] public ulong PollMsHidden { get; set; } = 3000;
    [JsonPropertyName("touchpad_sensitivity")] public float TouchpadSensitivity { get; set; } = 1.5f;
    [JsonPropertyName("advanced_mode")] public bool AdvancedMode { get; set; } = false;
}

public sealed record LogTailSnapshot
{
    [JsonPropertyName("entries")] public List<LogEntry> Entries { get; set; } = [];
    [JsonPropertyName("truncated")] public bool Truncated { get; set; }
    [JsonPropertyName("file_size")] public ulong FileSize { get; set; }
    [JsonPropertyName("path")] public string Path { get; set; } = "";
}

public sealed record LogEntry
{
    [JsonPropertyName("timestamp")] public string Timestamp { get; set; } = "";
    /// <summary><c>"ERROR"</c>, <c>"WARN"</c>, <c>"INFO"</c>, <c>"DEBUG"</c>, <c>"TRACE"</c>, or <c>"OTHER"</c>.</summary>
    [JsonPropertyName("level")] public string Level { get; set; } = "INFO";
    [JsonPropertyName("target")] public string Target { get; set; } = "";
    [JsonPropertyName("message")] public string Message { get; set; } = "";
    [JsonPropertyName("raw")] public string Raw { get; set; } = "";
}

public sealed record ServiceStatusInfo
{
    [JsonPropertyName("installed")] public bool Installed { get; set; }
    [JsonPropertyName("running")] public bool Running { get; set; }
    [JsonPropertyName("pid")] public uint? Pid { get; set; }
    [JsonPropertyName("uptime_secs")] public ulong? UptimeSecs { get; set; }
    [JsonPropertyName("summary")] public string Summary { get; set; } = "";
    [JsonPropertyName("firewall_ok")] public bool? FirewallOk { get; set; }
    [JsonPropertyName("firewall_commands")] public string FirewallCommands { get; set; } = "";
}

public sealed record UpdateCheckInfo
{
    [JsonPropertyName("current")] public string Current { get; set; } = "";
    [JsonPropertyName("latest")] public string Latest { get; set; } = "";
    [JsonPropertyName("asset")] public string Asset { get; set; } = "";
    [JsonPropertyName("asset_available")] public bool AssetAvailable { get; set; } = true;
    [JsonPropertyName("update_available")] public bool UpdateAvailable { get; set; }
    [JsonPropertyName("summary")] public string Summary { get; set; } = "";
}

public sealed record UpdateApplyInfo
{
    [JsonPropertyName("version")] public string Version { get; set; } = "";
    [JsonPropertyName("asset")] public string Asset { get; set; } = "";
    [JsonPropertyName("restarted")] public bool Restarted { get; set; }
    [JsonPropertyName("installer_launched")] public bool InstallerLaunched { get; set; }
    [JsonPropertyName("summary")] public string Summary { get; set; } = "";
}

public sealed record DoctorReport
{
    [JsonPropertyName("healthy")] public bool Healthy { get; set; }
    [JsonPropertyName("version")] public string? Version { get; set; }
    [JsonPropertyName("platform")] public string? Platform { get; set; }
    [JsonPropertyName("daemon_running")] public bool? DaemonRunning { get; set; }
    [JsonPropertyName("daemon_pid")] public uint? DaemonPid { get; set; }
    [JsonPropertyName("daemon_uptime_secs")] public ulong? DaemonUptimeSecs { get; set; }
    [JsonPropertyName("autostart_installed")] public bool? AutostartInstalled { get; set; }
    [JsonPropertyName("firewall_ok")] public bool? FirewallOk { get; set; }
    [JsonPropertyName("summary")] public string? Summary { get; set; }
    [JsonPropertyName("checks")] public List<DoctorCheckItem> Checks { get; set; } = [];
    [JsonPropertyName("store_stats")] public DoctorStoreStats? StoreStats { get; set; }
}

public sealed record DoctorCheckItem
{
    [JsonPropertyName("name")] public string Name { get; set; } = "";
    [JsonPropertyName("ok")] public bool? Ok { get; set; }
    [JsonPropertyName("status")] public string? Status { get; set; }
    [JsonPropertyName("detail")] public string? Detail { get; set; }
    [JsonPropertyName("message")] public string? Message { get; set; }

    public bool IsHealthy =>
        Ok ?? (string.IsNullOrEmpty(Status)
            || string.Equals(Status, "ok", StringComparison.OrdinalIgnoreCase)
            || string.Equals(Status, "pass", StringComparison.OrdinalIgnoreCase)
            || string.Equals(Status, "healthy", StringComparison.OrdinalIgnoreCase));

    public string EffectiveDetail =>
        !string.IsNullOrWhiteSpace(Detail) ? Detail : (Message ?? string.Empty);
}

public sealed record DoctorStoreStats
{
    [JsonPropertyName("file_bytes")] public ulong FileBytes { get; set; }
    [JsonPropertyName("device_count")] public ulong DeviceCount { get; set; }
    [JsonPropertyName("paired_count")] public ulong PairedCount { get; set; }
    [JsonPropertyName("plugin_override_count")] public ulong PluginOverrideCount { get; set; }
    [JsonPropertyName("setting_count")] public ulong SettingCount { get; set; }
    [JsonPropertyName("has_identity")] public bool HasIdentity { get; set; }
    [JsonPropertyName("compacted")] public bool Compacted { get; set; }
}

// ---------------------------------------------------------------------------
// Audited Rust Win32 System Tray models (driven through FFI)
// ---------------------------------------------------------------------------

public sealed record TrayDeviceDto
{
    [JsonPropertyName("device_id")] public string DeviceId { get; set; } = "";
    [JsonPropertyName("name")] public string Name { get; set; } = "";
    [JsonPropertyName("paired")] public bool Paired { get; set; }
    [JsonPropertyName("connected")] public bool Connected { get; set; }
    [JsonPropertyName("battery_charge")] public byte? BatteryCharge { get; set; }
    [JsonPropertyName("battery_charging")] public bool BatteryCharging { get; set; }
}

public sealed record TrayPendingPairingDto
{
    [JsonPropertyName("device_id")] public string DeviceId { get; set; } = "";
    [JsonPropertyName("name")] public string Name { get; set; } = "";
    [JsonPropertyName("fingerprint")] public string Fingerprint { get; set; } = "";
    [JsonPropertyName("verification_key")] public string VerificationKey { get; set; } = "";
}

public sealed record TraySnapshotDto
{
    /// <summary><c>"connected"</c>, <c>"idle"</c>, <c>"attention"</c>, or <c>"stopped"</c>.</summary>
    [JsonPropertyName("icon_state")] public string IconState { get; set; } = "idle";
    [JsonPropertyName("daemon_running")] public bool DaemonRunning { get; set; }
    [JsonPropertyName("window_visible")] public bool WindowVisible { get; set; }
    [JsonPropertyName("connected_count")] public int ConnectedCount { get; set; }
    [JsonPropertyName("devices")] public List<TrayDeviceDto> Devices { get; set; } = [];
    [JsonPropertyName("pending_pairings")] public List<TrayPendingPairingDto> PendingPairings { get; set; } = [];
    [JsonPropertyName("incoming_dir")] public string? IncomingDir { get; set; }

    /// <summary>Zero-allocation structural comparison replacing JSON double-serialization on tray syncs.</summary>
    public bool ContentEquals(TraySnapshotDto? other)
    {
        if (other is null) return false;
        if (ReferenceEquals(this, other)) return true;
        if (DaemonRunning != other.DaemonRunning
            || WindowVisible != other.WindowVisible
            || ConnectedCount != other.ConnectedCount
            || !string.Equals(IconState, other.IconState, StringComparison.Ordinal)
            || !string.Equals(IncomingDir, other.IncomingDir, StringComparison.Ordinal)
            || Devices.Count != other.Devices.Count
            || PendingPairings.Count != other.PendingPairings.Count)
        {
            return false;
        }

        for (int i = 0; i < Devices.Count; i++)
        {
            if (Devices[i] != other.Devices[i])
            {
                return false;
            }
        }

        for (int i = 0; i < PendingPairings.Count; i++)
        {
            if (PendingPairings[i] != other.PendingPairings[i])
            {
                return false;
            }
        }

        return true;
    }
}

public sealed record TrayWaitResult
{
    public static readonly TrayWaitResult Empty = new() { Events = [], Shutdown = false };
    public static readonly TrayWaitResult ShutDownResult = new() { Events = [], Shutdown = true };

    [JsonPropertyName("events")] public List<TrayEventDto> Events { get; set; } = [];
    [JsonPropertyName("shutdown")] public bool Shutdown { get; set; }
}

public enum RealtimePointerKind
{
    Move,
    Scroll,
    Presenter,
}

public sealed record TrayEventDto
{
    /// <summary>
    /// One of: <c>toggle_window</c>, <c>show_window</c>, <c>hide_window</c>,
    /// <c>start_daemon</c>, <c>stop_daemon</c>, <c>open_incoming</c>,
    /// <c>accept_pairing</c>, <c>reject_pairing</c>, <c>ping_device</c>,
    /// <c>ring_device</c>, <c>send_to_files</c>, <c>quit</c>.
    /// </summary>
    [JsonPropertyName("kind")] public string Kind { get; set; } = "";
    [JsonPropertyName("device_id")] public string? DeviceId { get; set; }
    [JsonPropertyName("fingerprint")] public string? Fingerprint { get; set; }
    [JsonPropertyName("paths")] public List<string>? Paths { get; set; }
}

// ---------------------------------------------------------------------------
// Zero-DOM Strongly-Typed PluginAction UTF-8 Writers (all 34 variants)
// ---------------------------------------------------------------------------

public enum RemoteClickButton
{
    Single,
    Double,
    Middle,
    Right,
    Press,
    Release,
}

public enum PluginActionKind : byte
{
    Ping = 0,
    FindMyPhone,
    ShareText,
    ShareUrl,
    MprisListPlayers,
    MprisRequestNowPlaying,
    MprisControl,
    MprisSetVolume,
    MprisSeek,
    MprisSetPosition,
    MprisSetLoopStatus,
    MprisSetShuffle,
    RemoteCommandRun,
    RemoteCommandsList,
    RemoteVolumeRequestSinks,
    RemoteVolumeSet,
    RemoteVolumeMute,
    SmsRequestConversations,
    SmsRequestConversation,
    SmsSend,
    SmsRequestAttachment,
    SftpStartBrowsing,
    NotificationDismiss,
    NotificationReply,
    NotificationAction,
    NotificationRequestActive,
    ContactsSync,
    RemoteMove,
    RemoteClick,
    RemoteScroll,
    RemoteKeyPress,
    RemoteLock,
    PresenterPointer,
    PresenterStop,
}

/// <summary>
/// Zero-heap-allocation value payload for <c>handfast_runtime::PluginAction</c>, writing
/// directly into a pooled <see cref="Utf8JsonWriter"/> without intermediate <c>JsonNode</c> trees.
/// </summary>
public readonly struct PluginActionPayload
{
    [ThreadStatic]
    private static ArrayBufferWriter<byte>? t_fmtBuf;

    [ThreadStatic]
    private static Utf8JsonWriter? t_fmtWriter;

    public PluginActionKind Kind { get; init; }
    internal string? Str1 { get; init; }
    internal string? Str2 { get; init; }
    internal IReadOnlyList<string>? StrList { get; init; }
    internal long Long1 { get; init; }
    internal long? OptLong1 { get; init; }
    internal long? OptLong2 { get; init; }
    internal int Int1 { get; init; }
    internal int Int2 { get; init; }
    internal int? OptInt1 { get; init; }
    internal byte Byte1 { get; init; }
    internal byte Flags { get; init; }

    public void WriteTo(Utf8JsonWriter w)
    {
        switch (Kind)
        {
            case PluginActionKind.Ping:
                w.WriteStartObject();
                w.WriteStartObject("Ping"u8);
                if (Str1 is not null) w.WriteString("message"u8, Str1);
                else w.WriteNull("message"u8);
                w.WriteEndObject();
                w.WriteEndObject();
                break;

            case PluginActionKind.FindMyPhone:
                w.WriteStringValue("FindMyPhone"u8);
                break;

            case PluginActionKind.ShareText:
                w.WriteStartObject();
                w.WriteStartObject("ShareText"u8);
                w.WriteString("text"u8, Str1 ?? string.Empty);
                w.WriteEndObject();
                w.WriteEndObject();
                break;

            case PluginActionKind.ShareUrl:
                w.WriteStartObject();
                w.WriteStartObject("ShareUrl"u8);
                w.WriteString("url"u8, Str1 ?? string.Empty);
                w.WriteEndObject();
                w.WriteEndObject();
                break;

            case PluginActionKind.MprisListPlayers:
                w.WriteStringValue("MprisListPlayers"u8);
                break;

            case PluginActionKind.MprisRequestNowPlaying:
                w.WriteStartObject();
                w.WriteStartObject("MprisRequestNowPlaying"u8);
                w.WriteString("player"u8, Str1 ?? string.Empty);
                w.WriteEndObject();
                w.WriteEndObject();
                break;

            case PluginActionKind.MprisControl:
                w.WriteStartObject();
                w.WriteStartObject("MprisControl"u8);
                w.WriteString("player"u8, Str1 ?? string.Empty);
                w.WriteString("action"u8, Str2 ?? string.Empty);
                w.WriteEndObject();
                w.WriteEndObject();
                break;

            case PluginActionKind.MprisSetVolume:
                w.WriteStartObject();
                w.WriteStartObject("MprisSetVolume"u8);
                w.WriteString("player"u8, Str1 ?? string.Empty);
                w.WriteNumber("volume"u8, Byte1);
                w.WriteEndObject();
                w.WriteEndObject();
                break;

            case PluginActionKind.MprisSeek:
                w.WriteStartObject();
                w.WriteStartObject("MprisSeek"u8);
                w.WriteString("player"u8, Str1 ?? string.Empty);
                w.WriteNumber("offset_ms"u8, Long1);
                w.WriteEndObject();
                w.WriteEndObject();
                break;

            case PluginActionKind.MprisSetPosition:
                w.WriteStartObject();
                w.WriteStartObject("MprisSetPosition"u8);
                w.WriteString("player"u8, Str1 ?? string.Empty);
                w.WriteNumber("position_ms"u8, Long1);
                w.WriteEndObject();
                w.WriteEndObject();
                break;

            case PluginActionKind.MprisSetLoopStatus:
                w.WriteStartObject();
                w.WriteStartObject("MprisSetLoopStatus"u8);
                w.WriteString("player"u8, Str1 ?? string.Empty);
                w.WriteString("loop_status"u8, Str2 ?? "None");
                w.WriteEndObject();
                w.WriteEndObject();
                break;

            case PluginActionKind.MprisSetShuffle:
                w.WriteStartObject();
                w.WriteStartObject("MprisSetShuffle"u8);
                w.WriteString("player"u8, Str1 ?? string.Empty);
                w.WriteBoolean("shuffle"u8, (Flags & 1) != 0);
                w.WriteEndObject();
                w.WriteEndObject();
                break;

            case PluginActionKind.RemoteCommandRun:
                w.WriteStartObject();
                w.WriteStartObject("RemoteCommandRun"u8);
                w.WriteString("key"u8, Str1 ?? string.Empty);
                w.WriteEndObject();
                w.WriteEndObject();
                break;

            case PluginActionKind.RemoteCommandsList:
                w.WriteStringValue("RemoteCommandsList"u8);
                break;

            case PluginActionKind.RemoteVolumeRequestSinks:
                w.WriteStringValue("RemoteVolumeRequestSinks"u8);
                break;

            case PluginActionKind.RemoteVolumeSet:
                w.WriteStartObject();
                w.WriteStartObject("RemoteVolumeSet"u8);
                w.WriteString("name"u8, Str1 ?? string.Empty);
                w.WriteNumber("volume"u8, Byte1);
                w.WriteEndObject();
                w.WriteEndObject();
                break;

            case PluginActionKind.RemoteVolumeMute:
                w.WriteStartObject();
                w.WriteStartObject("RemoteVolumeMute"u8);
                w.WriteString("name"u8, Str1 ?? string.Empty);
                w.WriteBoolean("muted"u8, (Flags & 1) != 0);
                w.WriteEndObject();
                w.WriteEndObject();
                break;

            case PluginActionKind.SmsRequestConversations:
                w.WriteStringValue("SmsRequestConversations"u8);
                break;

            case PluginActionKind.SmsRequestConversation:
                w.WriteStartObject();
                w.WriteStartObject("SmsRequestConversation"u8);
                w.WriteNumber("thread_id"u8, Long1);
                if (OptLong1.HasValue) w.WriteNumber("range_start_timestamp_ms"u8, OptLong1.Value);
                else w.WriteNull("range_start_timestamp_ms"u8);
                if (OptLong2.HasValue) w.WriteNumber("number_to_request"u8, OptLong2.Value);
                else w.WriteNull("number_to_request"u8);
                w.WriteEndObject();
                w.WriteEndObject();
                break;

            case PluginActionKind.SmsSend:
                w.WriteStartObject();
                w.WriteStartObject("SmsSend"u8);
                w.WriteStartArray("addresses"u8);
                if (StrList is not null)
                {
                    for (int i = 0; i < StrList.Count; i++)
                    {
                        w.WriteStringValue(StrList[i]);
                    }
                }
                w.WriteEndArray();
                w.WriteString("message_body"u8, Str1 ?? string.Empty);
                if (OptLong1.HasValue) w.WriteNumber("sub_id"u8, OptLong1.Value);
                else w.WriteNull("sub_id"u8);
                w.WriteEndObject();
                w.WriteEndObject();
                break;

            case PluginActionKind.SmsRequestAttachment:
                w.WriteStartObject();
                w.WriteStartObject("SmsRequestAttachment"u8);
                w.WriteNumber("part_id"u8, Long1);
                w.WriteString("unique_identifier"u8, Str1 ?? string.Empty);
                w.WriteEndObject();
                w.WriteEndObject();
                break;

            case PluginActionKind.SftpStartBrowsing:
                w.WriteStringValue("SftpStartBrowsing"u8);
                break;

            case PluginActionKind.NotificationDismiss:
                w.WriteStartObject();
                w.WriteStartObject("NotificationDismiss"u8);
                w.WriteString("id"u8, Str1 ?? string.Empty);
                w.WriteEndObject();
                w.WriteEndObject();
                break;

            case PluginActionKind.NotificationReply:
                w.WriteStartObject();
                w.WriteStartObject("NotificationReply"u8);
                w.WriteString("request_reply_id"u8, Str1 ?? string.Empty);
                w.WriteString("message"u8, Str2 ?? string.Empty);
                w.WriteEndObject();
                w.WriteEndObject();
                break;

            case PluginActionKind.NotificationAction:
                w.WriteStartObject();
                w.WriteStartObject("NotificationAction"u8);
                w.WriteString("key"u8, Str1 ?? string.Empty);
                w.WriteString("action"u8, Str2 ?? string.Empty);
                w.WriteEndObject();
                w.WriteEndObject();
                break;

            case PluginActionKind.NotificationRequestActive:
                w.WriteStringValue("NotificationRequestActive"u8);
                break;

            case PluginActionKind.ContactsSync:
                w.WriteStringValue("ContactsSync"u8);
                break;

            case PluginActionKind.RemoteMove:
                w.WriteStartObject();
                w.WriteStartObject("RemoteMove"u8);
                w.WriteNumber("dx"u8, Int1);
                w.WriteNumber("dy"u8, Int2);
                w.WriteEndObject();
                w.WriteEndObject();
                break;

            case PluginActionKind.RemoteClick:
                w.WriteStartObject();
                w.WriteStartObject("RemoteClick"u8);
                w.WriteString("button"u8, ((RemoteClickButton)Byte1) switch
                {
                    RemoteClickButton.Double => "Double"u8,
                    RemoteClickButton.Middle => "Middle"u8,
                    RemoteClickButton.Right => "Right"u8,
                    RemoteClickButton.Press => "Press"u8,
                    RemoteClickButton.Release => "Release"u8,
                    _ => "Single"u8,
                });
                w.WriteEndObject();
                w.WriteEndObject();
                break;

            case PluginActionKind.RemoteScroll:
                w.WriteStartObject();
                w.WriteStartObject("RemoteScroll"u8);
                w.WriteNumber("dx"u8, Int1);
                w.WriteNumber("dy"u8, Int2);
                w.WriteEndObject();
                w.WriteEndObject();
                break;

            case PluginActionKind.RemoteKeyPress:
                w.WriteStartObject();
                w.WriteStartObject("RemoteKeyPress"u8);
                w.WriteString("key"u8, Str1 ?? string.Empty);
                if (OptInt1.HasValue) w.WriteNumber("special_key"u8, OptInt1.Value);
                else w.WriteNull("special_key"u8);
                w.WriteBoolean("shift"u8, (Flags & 1) != 0);
                w.WriteBoolean("ctrl"u8, (Flags & 2) != 0);
                w.WriteBoolean("alt"u8, (Flags & 4) != 0);
                w.WriteBoolean("super_key"u8, (Flags & 8) != 0);
                w.WriteEndObject();
                w.WriteEndObject();
                break;

            case PluginActionKind.RemoteLock:
                w.WriteStartObject();
                w.WriteStartObject("RemoteLock"u8);
                w.WriteBoolean("lock"u8, (Flags & 1) != 0);
                w.WriteEndObject();
                w.WriteEndObject();
                break;

            case PluginActionKind.PresenterPointer:
                w.WriteStartObject();
                w.WriteStartObject("PresenterPointer"u8);
                w.WriteNumber("dx_milli"u8, Int1);
                w.WriteNumber("dy_milli"u8, Int2);
                w.WriteEndObject();
                w.WriteEndObject();
                break;

            case PluginActionKind.PresenterStop:
                w.WriteStringValue("PresenterStop"u8);
                break;
        }
    }

    public string ToJsonString()
    {
        ArrayBufferWriter<byte> buf = t_fmtBuf ??= new ArrayBufferWriter<byte>(256);
        buf.Clear();
        Utf8JsonWriter writer = t_fmtWriter ??= new Utf8JsonWriter(buf);
        writer.Reset(buf);
        WriteTo(writer);
        writer.Flush();
        return Encoding.UTF8.GetString(buf.WrittenSpan);
    }
}

/// <summary>
/// Builds zero-DOM <see cref="PluginActionPayload"/> values for every <c>handfast_runtime::PluginAction</c> variant.
/// </summary>
public static class PluginActions
{
    public static PluginActionPayload Ping(string? message = null) =>
        new() { Kind = PluginActionKind.Ping, Str1 = message };

    public static PluginActionPayload FindMyPhone() =>
        new() { Kind = PluginActionKind.FindMyPhone };

    public static PluginActionPayload ShareText(string text) =>
        new() { Kind = PluginActionKind.ShareText, Str1 = text };

    public static PluginActionPayload ShareUrl(string url) =>
        new() { Kind = PluginActionKind.ShareUrl, Str1 = url };

    public static PluginActionPayload MprisListPlayers() =>
        new() { Kind = PluginActionKind.MprisListPlayers };

    public static PluginActionPayload MprisRequestNowPlaying(string player) =>
        new() { Kind = PluginActionKind.MprisRequestNowPlaying, Str1 = player };

    public static PluginActionPayload MprisControl(string player, string action) =>
        new() { Kind = PluginActionKind.MprisControl, Str1 = player, Str2 = action };

    public static PluginActionPayload MprisSetVolume(string player, byte volume) =>
        new() { Kind = PluginActionKind.MprisSetVolume, Str1 = player, Byte1 = volume };

    public static PluginActionPayload MprisSeek(string player, long offsetMs) =>
        new() { Kind = PluginActionKind.MprisSeek, Str1 = player, Long1 = offsetMs };

    public static PluginActionPayload MprisSetPosition(string player, long positionMs) =>
        new() { Kind = PluginActionKind.MprisSetPosition, Str1 = player, Long1 = positionMs };

    public static PluginActionPayload MprisSetLoopStatus(string player, string loopStatus) =>
        new() { Kind = PluginActionKind.MprisSetLoopStatus, Str1 = player, Str2 = loopStatus };

    public static PluginActionPayload MprisSetShuffle(string player, bool shuffle) =>
        new() { Kind = PluginActionKind.MprisSetShuffle, Str1 = player, Flags = shuffle ? (byte)1 : (byte)0 };

    public static PluginActionPayload RemoteCommandRun(string key) =>
        new() { Kind = PluginActionKind.RemoteCommandRun, Str1 = key };

    public static PluginActionPayload RemoteCommandsList() =>
        new() { Kind = PluginActionKind.RemoteCommandsList };

    public static PluginActionPayload RemoteVolumeRequestSinks() =>
        new() { Kind = PluginActionKind.RemoteVolumeRequestSinks };

    public static PluginActionPayload RemoteVolumeSet(string name, byte volume) =>
        new() { Kind = PluginActionKind.RemoteVolumeSet, Str1 = name, Byte1 = volume };

    public static PluginActionPayload RemoteVolumeMute(string name, bool muted) =>
        new() { Kind = PluginActionKind.RemoteVolumeMute, Str1 = name, Flags = muted ? (byte)1 : (byte)0 };

    public static PluginActionPayload SmsRequestConversations() =>
        new() { Kind = PluginActionKind.SmsRequestConversations };

    public static PluginActionPayload SmsRequestConversation(
        long threadId,
        long? rangeStartTimestampMs = null,
        long? numberToRequest = null) =>
        new()
        {
            Kind = PluginActionKind.SmsRequestConversation,
            Long1 = threadId,
            OptLong1 = rangeStartTimestampMs,
            OptLong2 = numberToRequest,
        };

    public static PluginActionPayload SmsSend(IReadOnlyList<string> addresses, string messageBody, long? subId = null) =>
        new()
        {
            Kind = PluginActionKind.SmsSend,
            StrList = addresses,
            Str1 = messageBody,
            OptLong1 = subId,
        };

    public static PluginActionPayload SmsRequestAttachment(long partId, string uniqueIdentifier) =>
        new()
        {
            Kind = PluginActionKind.SmsRequestAttachment,
            Long1 = partId,
            Str1 = uniqueIdentifier,
        };

    public static PluginActionPayload SftpStartBrowsing() =>
        new() { Kind = PluginActionKind.SftpStartBrowsing };

    public static PluginActionPayload NotificationDismiss(string id) =>
        new() { Kind = PluginActionKind.NotificationDismiss, Str1 = id };

    public static PluginActionPayload NotificationReply(string requestReplyId, string message) =>
        new() { Kind = PluginActionKind.NotificationReply, Str1 = requestReplyId, Str2 = message };

    public static PluginActionPayload NotificationAction(string key, string action) =>
        new() { Kind = PluginActionKind.NotificationAction, Str1 = key, Str2 = action };

    public static PluginActionPayload NotificationRequestActive() =>
        new() { Kind = PluginActionKind.NotificationRequestActive };

    public static PluginActionPayload ContactsSync() =>
        new() { Kind = PluginActionKind.ContactsSync };

    public static PluginActionPayload RemoteMove(int dx, int dy) =>
        new() { Kind = PluginActionKind.RemoteMove, Int1 = dx, Int2 = dy };

    public static PluginActionPayload RemoteClick(RemoteClickButton button) =>
        new() { Kind = PluginActionKind.RemoteClick, Byte1 = (byte)button };

    public static PluginActionPayload RemoteScroll(int dx, int dy) =>
        new() { Kind = PluginActionKind.RemoteScroll, Int1 = dx, Int2 = dy };

    public static PluginActionPayload RemoteKeyPress(
        string key,
        int? specialKey = null,
        bool shift = false,
        bool ctrl = false,
        bool alt = false,
        bool superKey = false)
    {
        byte flags = 0;
        if (shift) flags |= 1;
        if (ctrl) flags |= 2;
        if (alt) flags |= 4;
        if (superKey) flags |= 8;
        return new PluginActionPayload
        {
            Kind = PluginActionKind.RemoteKeyPress,
            Str1 = key,
            OptInt1 = specialKey,
            Flags = flags,
        };
    }

    public static PluginActionPayload RemoteLock(bool locked) =>
        new() { Kind = PluginActionKind.RemoteLock, Flags = locked ? (byte)1 : (byte)0 };

    public static PluginActionPayload PresenterPointer(int dxMilli, int dyMilli) =>
        new() { Kind = PluginActionKind.PresenterPointer, Int1 = dxMilli, Int2 = dyMilli };

    public static PluginActionPayload PresenterStop() =>
        new() { Kind = PluginActionKind.PresenterStop };
}
