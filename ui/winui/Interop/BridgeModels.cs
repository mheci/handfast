using System.Text.Json;
using System.Text.Json.Nodes;
using System.Text.Json.Serialization;

namespace Handfast.WinUI.Interop;

/// <summary>
/// Shared JSON serializer options matching Rust <c>serde_json</c> wire encoding.
/// </summary>
public static class BridgeJson
{
    public static readonly JsonSerializerOptions Options = new()
    {
        PropertyNameCaseInsensitive = true,
        DefaultIgnoreCondition = JsonIgnoreCondition.Never,
        Converters =
        {
            new PairConverter<string, string>(),
            new PairConverter<string, bool>(),
            new PairConverter<string, DeviceTelemetry>(),
            new PairConverter<string, List<Pair<string, bool>>>(),
        },
    };
}

/// <summary>
/// Strongly-typed representation of a Rust 2-tuple <c>(TFirst, TSecond)</c>,
/// serialized by <c>serde_json</c> as a 2-element JSON array <c>[first, second]</c>.
/// </summary>
public sealed record Pair<TFirst, TSecond>(TFirst First, TSecond Second);

internal sealed class PairConverter<TFirst, TSecond> : JsonConverter<Pair<TFirst, TSecond>>
{
    public override Pair<TFirst, TSecond> Read(
        ref Utf8JsonReader reader,
        Type typeToConvert,
        JsonSerializerOptions options)
    {
        if (reader.TokenType != JsonTokenType.StartArray)
        {
            throw new JsonException("Expected 2-element JSON array for Rust tuple.");
        }
        reader.Read();
        TFirst first = JsonSerializer.Deserialize<TFirst>(ref reader, options)!;
        reader.Read();
        TSecond second = JsonSerializer.Deserialize<TSecond>(ref reader, options)!;
        reader.Read();
        if (reader.TokenType != JsonTokenType.EndArray)
        {
            throw new JsonException("Expected end of 2-element JSON array.");
        }
        return new Pair<TFirst, TSecond>(first, second);
    }

    public override void Write(
        Utf8JsonWriter writer,
        Pair<TFirst, TSecond> value,
        JsonSerializerOptions options)
    {
        writer.WriteStartArray();
        JsonSerializer.Serialize(writer, value.First, options);
        JsonSerializer.Serialize(writer, value.Second, options);
        writer.WriteEndArray();
    }
}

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
    [JsonPropertyName("daemon_state")] public string DaemonState { get; init; } = "stopped";
    [JsonPropertyName("error")] public string? Error { get; init; }
    [JsonPropertyName("snapshot")] public GuiSnapshot? Snapshot { get; init; }
    /// <summary>True if the running daemon only answered legacy <c>Status</c> (no enriched telemetry).</summary>
    [JsonPropertyName("legacy_fallback")] public bool LegacyFallback { get; init; }
}

public sealed record GuiSnapshot
{
    [JsonPropertyName("status")] public DaemonStatus Status { get; init; } = new();
    [JsonPropertyName("telemetry")] public List<Pair<string, DeviceTelemetry>> Telemetry { get; init; } = [];
    [JsonPropertyName("roster_plugins")] public List<PluginSlotStatus> RosterPlugins { get; init; } = [];
    [JsonPropertyName("global_plugin_overrides")] public List<Pair<string, bool>> GlobalPluginOverrides { get; init; } = [];
    [JsonPropertyName("device_plugin_overrides")] public List<Pair<string, List<Pair<string, bool>>>> DevicePluginOverrides { get; init; } = [];
    [JsonPropertyName("config")] public DaemonConfigSnapshot Config { get; init; } = new();

    public DeviceTelemetry? TelemetryFor(string? deviceId)
    {
        if (string.IsNullOrEmpty(deviceId)) return null;
        foreach (var pair in Telemetry)
        {
            if (string.Equals(pair.First, deviceId, StringComparison.Ordinal))
            {
                return pair.Second;
            }
        }
        return null;
    }

    public bool? GlobalOverrideFor(string pluginName)
    {
        foreach (var pair in GlobalPluginOverrides)
        {
            if (string.Equals(pair.First, pluginName, StringComparison.Ordinal))
            {
                return pair.Second;
            }
        }
        return null;
    }

    public bool? DeviceOverrideFor(string deviceId, string pluginName)
    {
        foreach (var dev in DevicePluginOverrides)
        {
            if (!string.Equals(dev.First, deviceId, StringComparison.Ordinal)) continue;
            foreach (var ov in dev.Second)
            {
                if (string.Equals(ov.First, pluginName, StringComparison.Ordinal))
                {
                    return ov.Second;
                }
            }
        }
        return null;
    }
}

public sealed record DaemonStatus
{
    [JsonPropertyName("version")] public string Version { get; init; } = "";
    [JsonPropertyName("pid")] public uint Pid { get; init; }
    [JsonPropertyName("uptime_secs")] public ulong UptimeSecs { get; init; }
    [JsonPropertyName("identity")] public IdentitySummary Identity { get; init; } = new();
    [JsonPropertyName("incoming_dir")] public string IncomingDir { get; init; } = "";
    [JsonPropertyName("connected")] public List<DeviceSummary> Connected { get; init; } = [];
    [JsonPropertyName("paired")] public List<PairedDevice> Paired { get; init; } = [];
    [JsonPropertyName("pending_pairings")] public List<PairingSummary> PendingPairings { get; init; } = [];
    [JsonPropertyName("transfers")] public List<TransferSummary> Transfers { get; init; } = [];
    [JsonPropertyName("truncated")] public bool Truncated { get; init; }
}

public sealed record IdentitySummary
{
    [JsonPropertyName("device_id")] public string DeviceId { get; init; } = "";
    [JsonPropertyName("device_name")] public string DeviceName { get; init; } = "";
    [JsonPropertyName("device_type")] public string DeviceType { get; init; } = "desktop";
    [JsonPropertyName("fingerprint")] public string Fingerprint { get; init; } = "";
    [JsonPropertyName("tcp_port")] public ushort TcpPort { get; init; }
}

public sealed record DeviceSummary
{
    [JsonPropertyName("device_id")] public string DeviceId { get; init; } = "";
    [JsonPropertyName("device_name")] public string DeviceName { get; init; } = "";
    [JsonPropertyName("device_type")] public string DeviceType { get; init; } = "";
    [JsonPropertyName("connected")] public bool Connected { get; init; }
}

public sealed record PairedDevice
{
    [JsonPropertyName("device_id")] public string DeviceId { get; init; } = "";
    [JsonPropertyName("device_name")] public string DeviceName { get; init; } = "";
    [JsonPropertyName("device_type")] public string DeviceType { get; init; } = "";
    [JsonPropertyName("connected")] public bool Connected { get; init; }
}

public sealed record PairingSummary
{
    [JsonPropertyName("device_id")] public string DeviceId { get; init; } = "";
    [JsonPropertyName("device_name")] public string DeviceName { get; init; } = "";
    [JsonPropertyName("fingerprint")] public string Fingerprint { get; init; } = "";
    [JsonPropertyName("verification_key")] public string? VerificationKey { get; init; }
}

public sealed record TransferSummary
{
    [JsonPropertyName("device_id")] public string DeviceId { get; init; } = "";
    [JsonPropertyName("transfer_id")] public ulong TransferId { get; init; }
    [JsonPropertyName("bytes")] public ulong Bytes { get; init; }
    [JsonPropertyName("total")] public ulong? Total { get; init; }
}

public sealed record RunCommandEntry
{
    [JsonPropertyName("key")] public string Key { get; init; } = "";
    [JsonPropertyName("name")] public string Name { get; init; } = "";
    [JsonPropertyName("command")] public string Command { get; init; } = "";
}

public sealed record DaemonConfigSnapshot
{
    [JsonPropertyName("configured_device_name")] public string? ConfiguredDeviceName { get; init; }
    [JsonPropertyName("configured_incoming_dir")] public string? ConfiguredIncomingDir { get; init; }
    [JsonPropertyName("run_commands")] public List<RunCommandEntry> RunCommands { get; init; } = [];
    [JsonPropertyName("send_notifications_apps")] public List<string> SendNotificationsApps { get; init; } = [];
    [JsonPropertyName("contacts_directory")] public string? ContactsDirectory { get; init; }
    [JsonPropertyName("mmtelephony_enabled")] public bool MmTelephonyEnabled { get; init; }
    [JsonPropertyName("config_file")] public string ConfigFile { get; init; } = "";
    [JsonPropertyName("log_file")] public string LogFile { get; init; } = "";
}

public sealed record SaveConfigRequest
{
    [JsonPropertyName("device_name")] public string? DeviceName { get; init; }
    [JsonPropertyName("incoming_dir")] public string? IncomingDir { get; init; }
    [JsonPropertyName("run_commands")] public List<RunCommandEntry> RunCommands { get; init; } = [];
    [JsonPropertyName("send_notifications_apps")] public List<string> SendNotificationsApps { get; init; } = [];
    [JsonPropertyName("contacts_directory")] public string? ContactsDirectory { get; init; }
    [JsonPropertyName("mmtelephony_enabled")] public bool MmTelephonyEnabled { get; init; }
}

// ---------------------------------------------------------------------------
// Per-device live telemetry & 31-plugin status (handfast-runtime::telemetry)
// ---------------------------------------------------------------------------

public sealed record DeviceTelemetry
{
    [JsonPropertyName("battery")] public BatteryTelemetry? Battery { get; init; }
    [JsonPropertyName("connectivity")] public ConnectivityTelemetry? Connectivity { get; init; }
    [JsonPropertyName("players")] public List<RemotePlayerTelemetry> Players { get; init; } = [];
    [JsonPropertyName("sinks")] public List<RemoteSinkTelemetry> Sinks { get; init; } = [];
    [JsonPropertyName("commands")] public List<RemoteCommandItem> Commands { get; init; } = [];
    [JsonPropertyName("notifications")] public List<NotificationTelemetry> Notifications { get; init; } = [];
    [JsonPropertyName("sms")] public SmsTelemetry Sms { get; init; } = new();
    [JsonPropertyName("contacts")] public ContactsTelemetry Contacts { get; init; } = new();
    [JsonPropertyName("sftp")] public SftpTelemetry Sftp { get; init; } = new();
    [JsonPropertyName("peer_locked")] public bool? PeerLocked { get; init; }
    [JsonPropertyName("remote_keyboard_ready")] public bool RemoteKeyboardReady { get; init; }
    [JsonPropertyName("input_share_granted")] public bool InputShareGranted { get; init; }
    [JsonPropertyName("plugins")] public List<PluginSlotStatus> Plugins { get; init; } = [];
}

public sealed record BatteryTelemetry
{
    [JsonPropertyName("charge")] public int? Charge { get; init; }
    [JsonPropertyName("charging")] public bool Charging { get; init; }
    [JsonPropertyName("threshold_event")] public int ThresholdEvent { get; init; }
}

public sealed record ConnectivityTelemetry
{
    [JsonPropertyName("subscriptions")] public List<SignalSubscription> Subscriptions { get; init; } = [];
}

public sealed record SignalSubscription
{
    [JsonPropertyName("slot_id")] public string SlotId { get; init; } = "";
    [JsonPropertyName("network_type")] public string NetworkType { get; init; } = "";
    [JsonPropertyName("signal_strength")] public byte SignalStrength { get; init; }
}

public sealed record RemotePlayerTelemetry
{
    [JsonPropertyName("player")] public string Player { get; init; } = "";
    [JsonPropertyName("title")] public string? Title { get; init; }
    [JsonPropertyName("artist")] public string? Artist { get; init; }
    [JsonPropertyName("album")] public string? Album { get; init; }
    [JsonPropertyName("is_playing")] public bool IsPlaying { get; init; }
    [JsonPropertyName("pos_ms")] public long PosMs { get; init; }
    [JsonPropertyName("length_ms")] public long LengthMs { get; init; }
    [JsonPropertyName("volume")] public byte? Volume { get; init; }
    [JsonPropertyName("can_play")] public bool CanPlay { get; init; }
    [JsonPropertyName("can_pause")] public bool CanPause { get; init; }
    [JsonPropertyName("can_go_next")] public bool CanGoNext { get; init; }
    [JsonPropertyName("can_go_previous")] public bool CanGoPrevious { get; init; }
    [JsonPropertyName("can_seek")] public bool CanSeek { get; init; }
}

public sealed record RemoteSinkTelemetry
{
    [JsonPropertyName("name")] public string Name { get; init; } = "";
    [JsonPropertyName("description")] public string? Description { get; init; }
    [JsonPropertyName("volume")] public byte? Volume { get; init; }
    [JsonPropertyName("max_volume")] public uint MaxVolume { get; init; } = 100;
    [JsonPropertyName("muted")] public bool Muted { get; init; }
    [JsonPropertyName("enabled")] public bool Enabled { get; init; }
}

public sealed record RemoteCommandItem
{
    [JsonPropertyName("key")] public string Key { get; init; } = "";
    [JsonPropertyName("name")] public string Name { get; init; } = "";
    [JsonPropertyName("command")] public string Command { get; init; } = "";
}

public sealed record NotificationTelemetry
{
    [JsonPropertyName("id")] public string Id { get; init; } = "";
    [JsonPropertyName("app_name")] public string AppName { get; init; } = "";
    [JsonPropertyName("title")] public string Title { get; init; } = "";
    [JsonPropertyName("text")] public string Text { get; init; } = "";
    [JsonPropertyName("dismissable")] public bool Dismissable { get; init; }
    [JsonPropertyName("reply_id")] public string? ReplyId { get; init; }
    [JsonPropertyName("actions")] public List<string> Actions { get; init; } = [];
    [JsonPropertyName("silent")] public bool Silent { get; init; }
}

public sealed record SmsTelemetry
{
    [JsonPropertyName("conversations")] public List<SmsConversationSummary> Conversations { get; init; } = [];
    [JsonPropertyName("messages")] public List<SmsMessageItem> Messages { get; init; } = [];
}

public sealed record SmsConversationSummary
{
    [JsonPropertyName("thread_id")] public long ThreadId { get; init; }
    [JsonPropertyName("addresses")] public List<string> Addresses { get; init; } = [];
    [JsonPropertyName("last_message_id")] public long? LastMessageId { get; init; }
    [JsonPropertyName("snippet")] public string? Snippet { get; init; }
    [JsonPropertyName("timestamp_ms")] public long? TimestampMs { get; init; }
    [JsonPropertyName("unread")] public long? Unread { get; init; }
}

public sealed record SmsMessageItem
{
    [JsonPropertyName("id")] public long? Id { get; init; }
    [JsonPropertyName("thread_id")] public long ThreadId { get; init; }
    [JsonPropertyName("address")] public string? Address { get; init; }
    [JsonPropertyName("addresses")] public List<string> Addresses { get; init; } = [];
    [JsonPropertyName("body")] public string Body { get; init; } = "";
    [JsonPropertyName("date_ms")] public long? DateMs { get; init; }
    [JsonPropertyName("sent")] public bool Sent { get; init; }
    [JsonPropertyName("attachments")] public List<SmsAttachmentTelemetry> Attachments { get; init; } = [];
}

public sealed record SmsAttachmentTelemetry
{
    [JsonPropertyName("part_id")] public long PartId { get; init; }
    [JsonPropertyName("mime_type")] public string? MimeType { get; init; }
    [JsonPropertyName("unique_identifier")] public string UniqueIdentifier { get; init; } = "";
}

public sealed record ContactsTelemetry
{
    [JsonPropertyName("total_reported")] public int TotalReported { get; init; }
    [JsonPropertyName("contacts")] public List<ContactSummary> Contacts { get; init; } = [];
}

public sealed record ContactSummary
{
    [JsonPropertyName("uid")] public string Uid { get; init; } = "";
    [JsonPropertyName("full_name")] public string FullName { get; init; } = "";
    [JsonPropertyName("phones")] public List<string> Phones { get; init; } = [];
    [JsonPropertyName("emails")] public List<string> Emails { get; init; } = [];
}

public sealed record SftpTelemetry
{
    [JsonPropertyName("running")] public bool Running { get; init; }
    [JsonPropertyName("host")] public string? Host { get; init; }
    [JsonPropertyName("port")] public ushort? Port { get; init; }
    [JsonPropertyName("user")] public string? User { get; init; }
    [JsonPropertyName("paths")] public List<Pair<string, string>> Paths { get; init; } = [];
    [JsonPropertyName("last_error")] public string? LastError { get; init; }
}

public sealed record SftpCredentials
{
    [JsonPropertyName("host")] public string? Host { get; init; }
    [JsonPropertyName("port")] public ushort Port { get; init; }
    [JsonPropertyName("user")] public string User { get; init; } = "";
    [JsonPropertyName("password")] public string Password { get; init; } = "";
    [JsonPropertyName("paths")] public List<Pair<string, string>> Paths { get; init; } = [];

    public string BuildSftpUri()
    {
        string hostPart = string.IsNullOrWhiteSpace(Host) ? "127.0.0.1" : Host;
        string pathPart = Paths.Count > 0 ? Paths[0].Second : "/";
        return $"sftp://{User}@{hostPart}:{Port}{pathPart}";
    }
}

public sealed record PluginSlotStatus
{
    [JsonPropertyName("name")] public string Name { get; init; } = "";
    [JsonPropertyName("summary")] public string Summary { get; init; } = "";
    [JsonPropertyName("enabled")] public bool Enabled { get; init; }
    [JsonPropertyName("healthy")] public bool Healthy { get; init; }
    [JsonPropertyName("desktop_supported")] public bool DesktopSupported { get; init; }
    [JsonPropertyName("requirement")] public string Requirement { get; init; } = "none";
    [JsonPropertyName("incoming")] public List<string> Incoming { get; init; } = [];
    [JsonPropertyName("outgoing")] public List<string> Outgoing { get; init; } = [];
    [JsonPropertyName("failure_reason")] public string? FailureReason { get; init; }
}

// ---------------------------------------------------------------------------
// GUI preferences (gui.toml), live logs, service, firewall & updates
// ---------------------------------------------------------------------------

public sealed record GuiPrefs
{
    /// <summary><c>"dark"</c>, <c>"light"</c>, or <c>"system"</c>.</summary>
    [JsonPropertyName("theme")] public string Theme { get; init; } = "system";
    [JsonPropertyName("close_to_tray")] public bool CloseToTray { get; init; } = true;
    [JsonPropertyName("start_minimized")] public bool StartMinimized { get; init; } = false;
    [JsonPropertyName("auto_start_daemon")] public bool AutoStartDaemon { get; init; } = false;
    [JsonPropertyName("desktop_alerts")] public bool DesktopAlerts { get; init; } = true;
    [JsonPropertyName("poll_ms_visible")] public ulong PollMsVisible { get; init; } = 1000;
    [JsonPropertyName("poll_ms_hidden")] public ulong PollMsHidden { get; init; } = 3000;
    [JsonPropertyName("touchpad_sensitivity")] public float TouchpadSensitivity { get; init; } = 1.5f;
    [JsonPropertyName("advanced_mode")] public bool AdvancedMode { get; init; } = false;
}

public sealed record LogTailSnapshot
{
    [JsonPropertyName("entries")] public List<LogEntry> Entries { get; init; } = [];
    [JsonPropertyName("truncated")] public bool Truncated { get; init; }
    [JsonPropertyName("file_size")] public ulong FileSize { get; init; }
    [JsonPropertyName("path")] public string Path { get; init; } = "";
}

public sealed record LogEntry
{
    [JsonPropertyName("timestamp")] public string Timestamp { get; init; } = "";
    /// <summary><c>"ERROR"</c>, <c>"WARN"</c>, <c>"INFO"</c>, <c>"DEBUG"</c>, <c>"TRACE"</c>, or <c>"OTHER"</c>.</summary>
    [JsonPropertyName("level")] public string Level { get; init; } = "INFO";
    [JsonPropertyName("target")] public string Target { get; init; } = "";
    [JsonPropertyName("message")] public string Message { get; init; } = "";
    [JsonPropertyName("raw")] public string Raw { get; init; } = "";
}

public sealed record ServiceStatusInfo
{
    [JsonPropertyName("installed")] public bool Installed { get; init; }
    [JsonPropertyName("running")] public bool Running { get; init; }
    [JsonPropertyName("pid")] public uint? Pid { get; init; }
    [JsonPropertyName("uptime_secs")] public ulong? UptimeSecs { get; init; }
    [JsonPropertyName("summary")] public string Summary { get; init; } = "";
    [JsonPropertyName("firewall_ok")] public bool? FirewallOk { get; init; }
    [JsonPropertyName("firewall_commands")] public string FirewallCommands { get; init; } = "";
}

public sealed record UpdateCheckInfo
{
    [JsonPropertyName("current")] public string Current { get; init; } = "";
    [JsonPropertyName("latest")] public string Latest { get; init; } = "";
    [JsonPropertyName("asset")] public string Asset { get; init; } = "";
    [JsonPropertyName("update_available")] public bool UpdateAvailable { get; init; }
    [JsonPropertyName("summary")] public string Summary { get; init; } = "";
}

public sealed record UpdateApplyInfo
{
    [JsonPropertyName("version")] public string Version { get; init; } = "";
    [JsonPropertyName("asset")] public string Asset { get; init; } = "";
    [JsonPropertyName("restarted")] public bool Restarted { get; init; }
    [JsonPropertyName("summary")] public string Summary { get; init; } = "";
}

// ---------------------------------------------------------------------------
// Audited Rust Win32 System Tray models (driven through FFI)
// ---------------------------------------------------------------------------

public sealed record TrayDeviceDto
{
    [JsonPropertyName("device_id")] public string DeviceId { get; init; } = "";
    [JsonPropertyName("name")] public string Name { get; init; } = "";
    [JsonPropertyName("paired")] public bool Paired { get; init; }
    [JsonPropertyName("connected")] public bool Connected { get; init; }
    [JsonPropertyName("battery_charge")] public byte? BatteryCharge { get; init; }
    [JsonPropertyName("battery_charging")] public bool BatteryCharging { get; init; }
}

public sealed record TrayPendingPairingDto
{
    [JsonPropertyName("device_id")] public string DeviceId { get; init; } = "";
    [JsonPropertyName("name")] public string Name { get; init; } = "";
    [JsonPropertyName("fingerprint")] public string Fingerprint { get; init; } = "";
    [JsonPropertyName("verification_key")] public string VerificationKey { get; init; } = "";
}

public sealed record TraySnapshotDto
{
    /// <summary><c>"connected"</c>, <c>"idle"</c>, <c>"attention"</c>, or <c>"stopped"</c>.</summary>
    [JsonPropertyName("icon_state")] public string IconState { get; init; } = "idle";
    [JsonPropertyName("daemon_running")] public bool DaemonRunning { get; init; }
    [JsonPropertyName("window_visible")] public bool WindowVisible { get; init; }
    [JsonPropertyName("connected_count")] public int ConnectedCount { get; init; }
    [JsonPropertyName("devices")] public List<TrayDeviceDto> Devices { get; init; } = [];
    [JsonPropertyName("pending_pairings")] public List<TrayPendingPairingDto> PendingPairings { get; init; } = [];
    [JsonPropertyName("incoming_dir")] public string? IncomingDir { get; init; }
}

public sealed record TrayEventDto
{
    /// <summary>
    /// One of: <c>toggle_window</c>, <c>show_window</c>, <c>hide_window</c>,
    /// <c>start_daemon</c>, <c>stop_daemon</c>, <c>open_incoming</c>,
    /// <c>accept_pairing</c>, <c>reject_pairing</c>, <c>ping_device</c>,
    /// <c>ring_device</c>, <c>quit</c>.
    /// </summary>
    [JsonPropertyName("kind")] public string Kind { get; init; } = "";
    [JsonPropertyName("device_id")] public string? DeviceId { get; init; }
    [JsonPropertyName("fingerprint")] public string? Fingerprint { get; init; }
}

// ---------------------------------------------------------------------------
// Strongly-typed PluginAction JSON builders (all 30 variants in handfast-runtime)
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

/// <summary>
/// Builds exact <c>serde_json</c> payloads for every <c>handfast_runtime::PluginAction</c> variant.
/// </summary>
public static class PluginActions
{
    public static JsonNode Ping(string? message = null) =>
        new JsonObject { ["Ping"] = new JsonObject { ["message"] = message } };

    public static JsonNode FindMyPhone() => JsonValue.Create("FindMyPhone")!;

    public static JsonNode ShareText(string text) =>
        new JsonObject { ["ShareText"] = new JsonObject { ["text"] = text } };

    public static JsonNode ShareUrl(string url) =>
        new JsonObject { ["ShareUrl"] = new JsonObject { ["url"] = url } };

    public static JsonNode MprisListPlayers() => JsonValue.Create("MprisListPlayers")!;

    public static JsonNode MprisRequestNowPlaying(string player) =>
        new JsonObject { ["MprisRequestNowPlaying"] = new JsonObject { ["player"] = player } };

    public static JsonNode MprisControl(string player, string action) =>
        new JsonObject
        {
            ["MprisControl"] = new JsonObject { ["player"] = player, ["action"] = action },
        };

    public static JsonNode MprisSetVolume(string player, byte volume) =>
        new JsonObject
        {
            ["MprisSetVolume"] = new JsonObject { ["player"] = player, ["volume"] = volume },
        };

    public static JsonNode MprisSeek(string player, long offsetMs) =>
        new JsonObject
        {
            ["MprisSeek"] = new JsonObject { ["player"] = player, ["offset_ms"] = offsetMs },
        };

    public static JsonNode RemoteCommandRun(string key) =>
        new JsonObject { ["RemoteCommandRun"] = new JsonObject { ["key"] = key } };

    public static JsonNode RemoteCommandsList() => JsonValue.Create("RemoteCommandsList")!;

    public static JsonNode RemoteVolumeRequestSinks() => JsonValue.Create("RemoteVolumeRequestSinks")!;

    public static JsonNode RemoteVolumeSet(string name, byte volume) =>
        new JsonObject
        {
            ["RemoteVolumeSet"] = new JsonObject { ["name"] = name, ["volume"] = volume },
        };

    public static JsonNode RemoteVolumeMute(string name, bool muted) =>
        new JsonObject
        {
            ["RemoteVolumeMute"] = new JsonObject { ["name"] = name, ["muted"] = muted },
        };

    public static JsonNode SmsRequestConversations() => JsonValue.Create("SmsRequestConversations")!;

    public static JsonNode SmsRequestConversation(
        long threadId,
        long? rangeStartTimestampMs = null,
        long? numberToRequest = null) =>
        new JsonObject
        {
            ["SmsRequestConversation"] = new JsonObject
            {
                ["thread_id"] = threadId,
                ["range_start_timestamp_ms"] = rangeStartTimestampMs,
                ["number_to_request"] = numberToRequest,
            },
        };

    public static JsonNode SmsSend(IEnumerable<string> addresses, string messageBody, long? subId = null)
    {
        var arr = new JsonArray();
        foreach (string addr in addresses)
        {
            arr.Add(addr);
        }
        return new JsonObject
        {
            ["SmsSend"] = new JsonObject
            {
                ["addresses"] = arr,
                ["message_body"] = messageBody,
                ["sub_id"] = subId,
            },
        };
    }

    public static JsonNode SmsRequestAttachment(long partId, string uniqueIdentifier) =>
        new JsonObject
        {
            ["SmsRequestAttachment"] = new JsonObject
            {
                ["part_id"] = partId,
                ["unique_identifier"] = uniqueIdentifier,
            },
        };

    public static JsonNode SftpStartBrowsing() => JsonValue.Create("SftpStartBrowsing")!;

    public static JsonNode NotificationDismiss(string id) =>
        new JsonObject { ["NotificationDismiss"] = new JsonObject { ["id"] = id } };

    public static JsonNode NotificationReply(string requestReplyId, string message) =>
        new JsonObject
        {
            ["NotificationReply"] = new JsonObject
            {
                ["request_reply_id"] = requestReplyId,
                ["message"] = message,
            },
        };

    public static JsonNode NotificationAction(string key, string action) =>
        new JsonObject
        {
            ["NotificationAction"] = new JsonObject { ["key"] = key, ["action"] = action },
        };

    public static JsonNode NotificationRequestActive() => JsonValue.Create("NotificationRequestActive")!;

    public static JsonNode ContactsSync() => JsonValue.Create("ContactsSync")!;

    public static JsonNode RemoteMove(int dx, int dy) =>
        new JsonObject { ["RemoteMove"] = new JsonObject { ["dx"] = dx, ["dy"] = dy } };

    public static JsonNode RemoteClick(RemoteClickButton button) =>
        new JsonObject { ["RemoteClick"] = new JsonObject { ["button"] = button.ToString() } };

    public static JsonNode RemoteScroll(int dx, int dy) =>
        new JsonObject { ["RemoteScroll"] = new JsonObject { ["dx"] = dx, ["dy"] = dy } };

    public static JsonNode RemoteKeyPress(
        string key,
        int? specialKey = null,
        bool shift = false,
        bool ctrl = false,
        bool alt = false,
        bool superKey = false) =>
        new JsonObject
        {
            ["RemoteKeyPress"] = new JsonObject
            {
                ["key"] = key,
                ["special_key"] = specialKey,
                ["shift"] = shift,
                ["ctrl"] = ctrl,
                ["alt"] = alt,
                ["super_key"] = superKey,
            },
        };

    public static JsonNode RemoteLock(bool locked) =>
        new JsonObject { ["RemoteLock"] = new JsonObject { ["lock"] = locked } };

    public static JsonNode PresenterPointer(int dxMilli, int dyMilli) =>
        new JsonObject
        {
            ["PresenterPointer"] = new JsonObject { ["dx_milli"] = dxMilli, ["dy_milli"] = dyMilli },
        };

    public static JsonNode PresenterStop() => JsonValue.Create("PresenterStop")!;
}
