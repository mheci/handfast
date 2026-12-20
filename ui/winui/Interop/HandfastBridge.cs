using System.Buffers;
using System.IO;
using System.Reflection;
using System.Runtime.InteropServices;
using System.Text.Json;
using System.Text.Json.Serialization.Metadata;

namespace Handfast.WinUI.Interop;

/// <summary>
/// Thread-safe, zero-copy P/Invoke bridge into the native Rust <c>handfast_daemon.dll</c>
/// C-ABI JSON entrypoint (<c>handfast_ffi_call</c> / <c>handfast_ffi_free</c>), powered by
/// pooled UTF-8 writers and source-generated <see cref="BridgeJsonContext"/> span deserialization.
/// </summary>
public static class HandfastBridge
{
    private const string NativeDllName = "handfast_daemon";
    private const int InitialRequestBufferCapacity = 512;
    private const int MaxRetainedRequestBufferCapacity = 65_536;

    private delegate void RequestWriter<in TState>(Utf8JsonWriter writer, TState state);

    [ThreadStatic]
    private static ArrayBufferWriter<byte>? t_requestBuffer;

    [ThreadStatic]
    private static Utf8JsonWriter? t_jsonWriter;

    private static volatile string? s_cachedDefaultDataDir;
    private static volatile bool s_legacySnapshotIfChangedFallback;
    private static volatile bool s_legacyTrayWaitFallback;

    static HandfastBridge()
    {
        NativeLibrary.SetDllImportResolver(typeof(HandfastBridge).Assembly, ResolveNativeLibrary);
    }

    /// <summary>Resolve the effective state directory (<c>--data-dir</c> or <c>%LOCALAPPDATA%\handfast</c>).</summary>
    public static string EffectiveDataDir(string? overrideDir = null)
    {
        if (!string.IsNullOrWhiteSpace(overrideDir))
        {
            return overrideDir;
        }
        string? cliDir = LaunchOptions.Current.DataDir;
        if (!string.IsNullOrWhiteSpace(cliDir))
        {
            return cliDir;
        }
        string? cached = s_cachedDefaultDataDir;
        if (cached is not null)
        {
            return cached;
        }
        string localAppData = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
        string resolved = string.IsNullOrWhiteSpace(localAppData)
            ? Path.Combine(AppContext.BaseDirectory, "handfast-data")
            : Path.Combine(localAppData, "handfast");
        s_cachedDefaultDataDir = resolved;
        return resolved;
    }

    // -----------------------------------------------------------------------
    // Single-instance, System Tray & Realtime Input (synchronous fast paths)
    // -----------------------------------------------------------------------

    /// <summary>
    /// Acquire the per-<c>data_dir</c> GUI single-instance guard. Returns <c>true</c>
    /// if this process is primary, or <c>false</c> after signaling an existing instance.
    /// </summary>
    public static bool SingleInstanceAcquire(string? dataDir = null)
    {
        SingleInstancePayload payload = CallBridge(
            EffectiveDataDir(dataDir),
            static (w, dir) =>
            {
                w.WriteStartObject();
                w.WriteString("op"u8, "single_instance_acquire"u8);
                w.WriteString("data_dir"u8, dir);
                w.WriteEndObject();
            },
            BridgeJsonContext.Default.SingleInstanceEnvelope);
        return payload.IsPrimary;
    }

    /// <summary>Start the audited Rust Win32 <c>Shell_NotifyIconW</c> tray thread.</summary>
    public static bool TrayStart(TraySnapshotDto snapshot, string? dataDir = null)
    {
        TrayStartPayload payload = CallBridge(
            (Dir: EffectiveDataDir(dataDir), Snapshot: snapshot),
            static (w, s) =>
            {
                w.WriteStartObject();
                w.WriteString("op"u8, "tray_start"u8);
                w.WriteString("data_dir"u8, s.Dir);
                w.WritePropertyName("snapshot"u8);
                JsonSerializer.Serialize(w, s.Snapshot, BridgeJsonContext.Default.TraySnapshotDto);
                w.WriteEndObject();
            },
            BridgeJsonContext.Default.TrayStartEnvelope);
        return payload.Supported;
    }

    /// <summary>Update tray icon badge, tooltip, and dynamic context menu.</summary>
    public static void TrayUpdate(TraySnapshotDto snapshot, string? dataDir = null) =>
        CallBridgeAck(
            (Dir: EffectiveDataDir(dataDir), Snapshot: snapshot),
            static (w, s) =>
            {
                w.WriteStartObject();
                w.WriteString("op"u8, "tray_update"u8);
                w.WriteString("data_dir"u8, s.Dir);
                w.WritePropertyName("snapshot"u8);
                JsonSerializer.Serialize(w, s.Snapshot, BridgeJsonContext.Default.TraySnapshotDto);
                w.WriteEndObject();
            });

    /// <summary>Drain all queued tray and single-instance wakeup events without blocking.</summary>
    public static List<TrayEventDto> TrayDrainEvents(string? dataDir = null)
    {
        TrayDrainPayload payload = CallBridge(
            EffectiveDataDir(dataDir),
            static (w, dir) =>
            {
                w.WriteStartObject();
                w.WriteString("op"u8, "tray_drain_events"u8);
                w.WriteString("data_dir"u8, dir);
                w.WriteEndObject();
            },
            BridgeJsonContext.Default.TrayDrainEnvelope);
        return payload.Events ?? [];
    }

    /// <summary>
    /// Block on the Rust <c>Condvar</c> at 0% CPU until at least one tray or single-instance
    /// wakeup event arrives, <c>tray_shutdown</c> is invoked, or <paramref name="timeoutMs"/> elapses.
    /// </summary>
    public static TrayWaitResult TrayWaitEvents(ulong timeoutMs = 30_000, string? dataDir = null)
    {
        string dir = EffectiveDataDir(dataDir);
        if (!s_legacyTrayWaitFallback)
        {
            try
            {
                return CallBridgeSpan(
                    (Dir: dir, TimeoutMs: timeoutMs),
                    static (w, s) =>
                    {
                        w.WriteStartObject();
                        w.WriteString("op"u8, "tray_wait_events"u8);
                        w.WriteString("data_dir"u8, s.Dir);
                        w.WriteNumber("timeout_ms"u8, s.TimeoutMs);
                        w.WriteEndObject();
                    },
                    ParseTrayWaitEnvelope);
            }
            catch (HandfastBridgeException ex) when (IsUnknownBridgeOpError(ex.Message))
            {
                s_legacyTrayWaitFallback = true;
            }
        }

        Thread.Sleep((int)Math.Clamp(timeoutMs, 50UL, 250UL));
        return new TrayWaitResult
        {
            Events = TrayDrainEvents(dir),
            Shutdown = false,
        };
    }

    /// <summary>Shut down the Rust tray thread cleanly (<c>NIM_DELETE</c>).</summary>
    public static void TrayShutdown(string? dataDir = null)
    {
        try
        {
            CallBridgeAck(
                EffectiveDataDir(dataDir),
                static (w, dir) =>
                {
                    w.WriteStartObject();
                    w.WriteString("op"u8, "tray_shutdown"u8);
                    w.WriteString("data_dir"u8, dir);
                    w.WriteEndObject();
                });
        }
        catch
        {
            // Best-effort cleanup during exit.
        }
    }

    /// <summary>
    /// Zero-allocation synchronous realtime pointer/scroll/presenter delta dispatch for
    /// <see cref="State.AppController"/>'s dedicated realtime input pump thread.
    /// </summary>
    public static void SendRealtimePointer(
        string deviceId,
        RealtimePointerKind kind,
        int dx,
        int dy,
        string? dataDir = null) =>
        CallBridgeAck(
            (Dir: EffectiveDataDir(dataDir), DeviceId: deviceId, Kind: kind, Dx: dx, Dy: dy),
            static (w, s) =>
            {
                w.WriteStartObject();
                w.WriteString("op"u8, "plugin_action"u8);
                w.WriteString("data_dir"u8, s.Dir);
                w.WriteString("device_id"u8, s.DeviceId);
                w.WriteStartObject("action"u8);
                switch (s.Kind)
                {
                    case RealtimePointerKind.Scroll:
                        w.WriteStartObject("RemoteScroll"u8);
                        w.WriteNumber("dx"u8, s.Dx);
                        w.WriteNumber("dy"u8, s.Dy);
                        w.WriteEndObject();
                        break;
                    case RealtimePointerKind.Presenter:
                        w.WriteStartObject("PresenterPointer"u8);
                        w.WriteNumber("dx_milli"u8, s.Dx);
                        w.WriteNumber("dy_milli"u8, s.Dy);
                        w.WriteEndObject();
                        break;
                    default:
                        w.WriteStartObject("RemoteMove"u8);
                        w.WriteNumber("dx"u8, s.Dx);
                        w.WriteNumber("dy"u8, s.Dy);
                        w.WriteEndObject();
                        break;
                }
                w.WriteEndObject();
                w.WriteEndObject();
            });

    // -----------------------------------------------------------------------
    // Async daemon control, telemetry, actions, config, prefs, service & update
    // -----------------------------------------------------------------------

    public static Task<GuiSnapshotResult> GetGuiSnapshotAsync(string? dataDir = null, CancellationToken ct = default) =>
        RunAsync(() => GetGuiSnapshotSync(EffectiveDataDir(dataDir)), ct);

    public static GuiSnapshotIfChangedResult GetGuiSnapshotIfChanged(
        ulong? sinceRevision,
        string? dataDir = null) =>
        GetGuiSnapshotIfChangedSync(sinceRevision, EffectiveDataDir(dataDir));

    public static Task<GuiSnapshotIfChangedResult> GetGuiSnapshotIfChangedAsync(
        ulong? sinceRevision,
        string? dataDir = null,
        CancellationToken ct = default) =>
        RunAsync(() => GetGuiSnapshotIfChangedSync(sinceRevision, EffectiveDataDir(dataDir)), ct);

    private static GuiSnapshotResult GetGuiSnapshotSync(string dir) =>
        CallBridge(
            dir,
            static (w, d) =>
            {
                w.WriteStartObject();
                w.WriteString("op"u8, "gui_snapshot"u8);
                w.WriteString("data_dir"u8, d);
                w.WriteEndObject();
            },
            BridgeJsonContext.Default.GuiSnapshotEnvelope);

    private static GuiSnapshotIfChangedResult GetGuiSnapshotIfChangedSync(ulong? sinceRevision, string dir)
    {
        if (!s_legacySnapshotIfChangedFallback)
        {
            try
            {
                return CallBridgeSpan(
                    (Dir: dir, SinceRevision: sinceRevision),
                    static (w, s) => WriteGuiSnapshotIfChangedRequestJson(w, s.Dir, s.SinceRevision),
                    ParseGuiSnapshotIfChangedEnvelope);
            }
            catch (HandfastBridgeException ex) when (IsUnknownBridgeOpError(ex.Message))
            {
                s_legacySnapshotIfChangedFallback = true;
            }
        }

        GuiSnapshotResult legacy = GetGuiSnapshotSync(dir);
        return new GuiSnapshotIfChangedResult
        {
            DaemonState = legacy.DaemonState,
            Error = legacy.Error,
            Revision = legacy.Snapshot?.Revision ?? 0,
            UptimeSecs = legacy.Snapshot?.Status.UptimeSecs ?? 0,
            Changed = true,
            Snapshot = legacy.Snapshot,
            LegacyFallback = legacy.LegacyFallback,
        };
    }

    public static Task StartDaemonAsync(string? dataDir = null, CancellationToken ct = default) =>
        RunAsync(() => CallSimpleOpAck("start_daemon"u8, EffectiveDataDir(dataDir)), ct);

    public static Task StopDaemonAsync(string? dataDir = null, CancellationToken ct = default) =>
        RunAsync(() => CallSimpleOpAck("stop_daemon"u8, EffectiveDataDir(dataDir)), ct);

    public static Task RestartDaemonAsync(string? dataDir = null, CancellationToken ct = default) =>
        RunAsync(() => CallSimpleOpAck("restart_daemon"u8, EffectiveDataDir(dataDir)), ct);

    public static Task<string> PairRequestAsync(string deviceId, string? dataDir = null, CancellationToken ct = default) =>
        RunAsync(() =>
        {
            PairRequestPayload payload = CallBridge(
                (Dir: EffectiveDataDir(dataDir), DeviceId: deviceId),
                static (w, s) =>
                {
                    w.WriteStartObject();
                    w.WriteString("op"u8, "pair_request"u8);
                    w.WriteString("data_dir"u8, s.Dir);
                    w.WriteString("device_id"u8, s.DeviceId);
                    w.WriteEndObject();
                },
                BridgeJsonContext.Default.PairRequestEnvelope);
            return payload.VerificationKey ?? "";
        }, ct);

    public static Task PairingDecisionAsync(
        string deviceId,
        bool accept,
        string fingerprint,
        string? dataDir = null,
        CancellationToken ct = default) =>
        RunAsync(() =>
        {
            CallBridgeAck(
                (Dir: EffectiveDataDir(dataDir), DeviceId: deviceId, Accept: accept, Fingerprint: fingerprint),
                static (w, s) =>
                {
                    w.WriteStartObject();
                    w.WriteString("op"u8, "pairing_decision"u8);
                    w.WriteString("data_dir"u8, s.Dir);
                    w.WriteString("device_id"u8, s.DeviceId);
                    w.WriteBoolean("accept"u8, s.Accept);
                    w.WriteString("fingerprint"u8, s.Fingerprint);
                    w.WriteEndObject();
                });
        }, ct);

    public static Task UnpairAsync(string deviceId, string? dataDir = null, CancellationToken ct = default) =>
        RunAsync(() =>
        {
            CallBridgeAck(
                (Dir: EffectiveDataDir(dataDir), DeviceId: deviceId),
                static (w, s) =>
                {
                    w.WriteStartObject();
                    w.WriteString("op"u8, "unpair"u8);
                    w.WriteString("data_dir"u8, s.Dir);
                    w.WriteString("device_id"u8, s.DeviceId);
                    w.WriteEndObject();
                });
        }, ct);

    public static Task PluginActionAsync(
        string deviceId,
        PluginActionPayload action,
        string? dataDir = null,
        CancellationToken ct = default) =>
        RunAsync(() =>
        {
            CallBridgeAck(
                (Dir: EffectiveDataDir(dataDir), DeviceId: deviceId, Action: action),
                static (w, s) =>
                {
                    w.WriteStartObject();
                    w.WriteString("op"u8, "plugin_action"u8);
                    w.WriteString("data_dir"u8, s.Dir);
                    w.WriteString("device_id"u8, s.DeviceId);
                    w.WritePropertyName("action"u8);
                    s.Action.WriteTo(w);
                    w.WriteEndObject();
                });
        }, ct);

    public static Task CancelTransferAsync(
        string deviceId,
        ulong transferId,
        string? dataDir = null,
        CancellationToken ct = default) =>
        RunAsync(() =>
        {
            CallBridgeAck(
                (Dir: EffectiveDataDir(dataDir), DeviceId: deviceId, TransferId: transferId),
                static (w, s) =>
                {
                    w.WriteStartObject();
                    w.WriteString("op"u8, "cancel_transfer"u8);
                    w.WriteString("data_dir"u8, s.Dir);
                    w.WriteString("device_id"u8, s.DeviceId);
                    w.WriteNumber("transfer_id"u8, s.TransferId);
                    w.WriteEndObject();
                });
        }, ct);

    public static Task<ulong> ShareFileAsync(
        string deviceId,
        string path,
        string? dataDir = null,
        CancellationToken ct = default) =>
        RunAsync(() =>
        {
            ShareFilePayload payload = CallBridge(
                (Dir: EffectiveDataDir(dataDir), DeviceId: deviceId, Path: path),
                static (w, s) =>
                {
                    w.WriteStartObject();
                    w.WriteString("op"u8, "share_file"u8);
                    w.WriteString("data_dir"u8, s.Dir);
                    w.WriteString("device_id"u8, s.DeviceId);
                    w.WriteString("path"u8, s.Path);
                    w.WriteEndObject();
                },
                BridgeJsonContext.Default.ShareFileEnvelope);
            return payload.Bytes;
        }, ct);

    public static Task SetGlobalPluginEnabledAsync(
        string plugin,
        bool? enabled,
        string? dataDir = null,
        CancellationToken ct = default) =>
        RunAsync(() =>
        {
            CallBridgeAck(
                (Dir: EffectiveDataDir(dataDir), Plugin: plugin, Enabled: enabled),
                static (w, s) =>
                {
                    w.WriteStartObject();
                    w.WriteString("op"u8, "set_global_plugin_enabled"u8);
                    w.WriteString("data_dir"u8, s.Dir);
                    w.WriteString("plugin"u8, s.Plugin);
                    if (s.Enabled.HasValue)
                    {
                        w.WriteBoolean("enabled"u8, s.Enabled.Value);
                    }
                    else
                    {
                        w.WriteNull("enabled"u8);
                    }
                    w.WriteEndObject();
                });
        }, ct);

    public static Task SetDevicePluginEnabledAsync(
        string deviceId,
        string plugin,
        bool? enabled,
        string? dataDir = null,
        CancellationToken ct = default) =>
        RunAsync(() =>
        {
            CallBridgeAck(
                (Dir: EffectiveDataDir(dataDir), DeviceId: deviceId, Plugin: plugin, Enabled: enabled),
                static (w, s) =>
                {
                    w.WriteStartObject();
                    w.WriteString("op"u8, "set_device_plugin_enabled"u8);
                    w.WriteString("data_dir"u8, s.Dir);
                    w.WriteString("device_id"u8, s.DeviceId);
                    w.WriteString("plugin"u8, s.Plugin);
                    if (s.Enabled.HasValue)
                    {
                        w.WriteBoolean("enabled"u8, s.Enabled.Value);
                    }
                    else
                    {
                        w.WriteNull("enabled"u8);
                    }
                    w.WriteEndObject();
                });
        }, ct);

    public static Task<bool> SaveConfigAsync(
        SaveConfigRequest config,
        string? dataDir = null,
        CancellationToken ct = default) =>
        RunAsync(() =>
        {
            SaveConfigPayload payload = CallBridge(
                (Dir: EffectiveDataDir(dataDir), Config: config),
                static (w, s) =>
                {
                    w.WriteStartObject();
                    w.WriteString("op"u8, "save_config"u8);
                    w.WriteString("data_dir"u8, s.Dir);
                    w.WritePropertyName("config"u8);
                    JsonSerializer.Serialize(w, s.Config, BridgeJsonContext.Default.SaveConfigRequest);
                    w.WriteEndObject();
                },
                BridgeJsonContext.Default.SaveConfigEnvelope,
                scrubRequestBuffer: true);
            return payload.RestartRequired;
        }, ct);

    public static Task<SftpCredentials?> GetSftpCredentialsAsync(
        string deviceId,
        string? dataDir = null,
        CancellationToken ct = default) =>
        RunAsync(() =>
        {
            SftpCredentialsPayload payload = CallBridge(
                (Dir: EffectiveDataDir(dataDir), DeviceId: deviceId),
                static (w, s) =>
                {
                    w.WriteStartObject();
                    w.WriteString("op"u8, "get_sftp_credentials"u8);
                    w.WriteString("data_dir"u8, s.Dir);
                    w.WriteString("device_id"u8, s.DeviceId);
                    w.WriteEndObject();
                },
                BridgeJsonContext.Default.SftpCredentialsEnvelope);
            return payload.Credentials;
        }, ct);

    public static Task<GuiPrefs> LoadGuiPrefsAsync(string? dataDir = null, CancellationToken ct = default) =>
        RunAsync(() =>
        {
            LoadGuiPrefsPayload payload = CallBridge(
                EffectiveDataDir(dataDir),
                static (w, dir) =>
                {
                    w.WriteStartObject();
                    w.WriteString("op"u8, "load_gui_prefs"u8);
                    w.WriteString("data_dir"u8, dir);
                    w.WriteEndObject();
                },
                BridgeJsonContext.Default.LoadGuiPrefsEnvelope);
            return payload.Prefs ?? new GuiPrefs();
        }, ct);

    public static Task SaveGuiPrefsAsync(GuiPrefs prefs, string? dataDir = null, CancellationToken ct = default) =>
        RunAsync(() =>
        {
            CallBridgeAck(
                (Dir: EffectiveDataDir(dataDir), Prefs: prefs),
                static (w, s) =>
                {
                    w.WriteStartObject();
                    w.WriteString("op"u8, "save_gui_prefs"u8);
                    w.WriteString("data_dir"u8, s.Dir);
                    w.WritePropertyName("prefs"u8);
                    JsonSerializer.Serialize(w, s.Prefs, BridgeJsonContext.Default.GuiPrefs);
                    w.WriteEndObject();
                });
        }, ct);

    public static Task<LogTailSnapshot> ReadLogTailAsync(
        ulong maxBytes = 65536,
        int maxLines = 400,
        string? dataDir = null,
        CancellationToken ct = default) =>
        RunAsync(() =>
            CallBridge(
                (Dir: EffectiveDataDir(dataDir), MaxBytes: maxBytes, MaxLines: maxLines),
                static (w, s) =>
                {
                    w.WriteStartObject();
                    w.WriteString("op"u8, "read_log_tail"u8);
                    w.WriteString("data_dir"u8, s.Dir);
                    w.WriteNumber("max_bytes"u8, s.MaxBytes);
                    w.WriteNumber("max_lines"u8, s.MaxLines);
                    w.WriteEndObject();
                },
                BridgeJsonContext.Default.LogTailEnvelope),
            ct);

    public static Task<ServiceStatusInfo> QueryServiceAsync(string? dataDir = null, CancellationToken ct = default) =>
        RunAsync(() =>
            CallBridge(
                EffectiveDataDir(dataDir),
                static (w, dir) =>
                {
                    w.WriteStartObject();
                    w.WriteString("op"u8, "query_service"u8);
                    w.WriteString("data_dir"u8, dir);
                    w.WriteEndObject();
                },
                BridgeJsonContext.Default.ServiceStatusEnvelope),
            ct);

    public static Task<List<string>> InstallServiceAsync(string? dataDir = null, CancellationToken ct = default) =>
        RunAsync(() =>
        {
            InstallServicePayload payload = CallBridge(
                EffectiveDataDir(dataDir),
                static (w, dir) =>
                {
                    w.WriteStartObject();
                    w.WriteString("op"u8, "install_service"u8);
                    w.WriteString("data_dir"u8, dir);
                    w.WriteEndObject();
                },
                BridgeJsonContext.Default.InstallServiceEnvelope);
            return payload.Notes ?? [];
        }, ct);

    public static Task UninstallServiceAsync(string? dataDir = null, CancellationToken ct = default) =>
        RunAsync(() => CallSimpleOpAck("uninstall_service"u8, EffectiveDataDir(dataDir)), ct);

    public static Task<UpdateCheckInfo> CheckUpdatesAsync(string? dataDir = null, CancellationToken ct = default) =>
        RunAsync(() =>
            CallBridge(
                EffectiveDataDir(dataDir),
                static (w, dir) =>
                {
                    w.WriteStartObject();
                    w.WriteString("op"u8, "check_updates"u8);
                    w.WriteString("data_dir"u8, dir);
                    w.WriteEndObject();
                },
                BridgeJsonContext.Default.UpdateCheckEnvelope),
            ct);

    public static Task<UpdateApplyInfo> ApplyUpdateAsync(string? dataDir = null, CancellationToken ct = default) =>
        RunAsync(() =>
            CallBridge(
                EffectiveDataDir(dataDir),
                static (w, dir) =>
                {
                    w.WriteStartObject();
                    w.WriteString("op"u8, "apply_update"u8);
                    w.WriteString("data_dir"u8, dir);
                    w.WriteEndObject();
                },
                BridgeJsonContext.Default.UpdateApplyEnvelope),
            ct);

    public static Task<DoctorReport> RunDoctorAsync(string? dataDir = null, CancellationToken ct = default) =>
        RunAsync(() =>
            CallBridge(
                EffectiveDataDir(dataDir),
                static (w, dir) =>
                {
                    w.WriteStartObject();
                    w.WriteString("op"u8, "run_doctor"u8);
                    w.WriteString("data_dir"u8, dir);
                    w.WriteEndObject();
                },
                BridgeJsonContext.Default.DoctorReportEnvelope),
            ct);

    public static Task WriteBrandIcoAsync(string path, string? dataDir = null, CancellationToken ct = default) =>
        RunAsync(() =>
        {
            CallBridgeAck(
                (Dir: EffectiveDataDir(dataDir), Path: path),
                static (w, s) =>
                {
                    w.WriteStartObject();
                    w.WriteString("op"u8, "write_brand_ico"u8);
                    w.WriteString("data_dir"u8, s.Dir);
                    w.WriteString("path"u8, s.Path);
                    w.WriteEndObject();
                });
        }, ct);

    // -----------------------------------------------------------------------
    // Zero-copy span helpers for benchmark & protocol envelope verification
    // -----------------------------------------------------------------------

    public static byte[] SerializeGuiSnapshotEnvelopeUtf8(GuiSnapshotResult result) =>
        JsonSerializer.SerializeToUtf8Bytes(
            new BridgeEnvelope<GuiSnapshotResult> { Ok = true, Data = result },
            BridgeJsonContext.Default.GuiSnapshotEnvelope);

    public static GuiSnapshotResult ParseGuiSnapshotEnvelope(ReadOnlySpan<byte> utf8Envelope) =>
        UnwrapEnvelope(
            JsonSerializer.Deserialize(utf8Envelope, BridgeJsonContext.Default.GuiSnapshotEnvelope));

    public static DoctorReport ParseDoctorReportEnvelope(ReadOnlySpan<byte> utf8Envelope) =>
        UnwrapEnvelope(
            JsonSerializer.Deserialize(utf8Envelope, BridgeJsonContext.Default.DoctorReportEnvelope));

    /// <summary>
    /// Zero-heap-allocation <see cref="Utf8JsonReader"/> fast path for conditional snapshot polls:
    /// allocates 0 bytes when <c>changed == false</c> (skipping <c>ReadStack</c> and <c>GuiSnapshot</c>
    /// entirely), and seamlessly streams into source-generated <c>GuiSnapshot</c> when <c>changed == true</c>.
    /// </summary>
    public static GuiSnapshotIfChangedResult ParseGuiSnapshotIfChangedEnvelope(ReadOnlySpan<byte> utf8Envelope)
    {
        var reader = new Utf8JsonReader(utf8Envelope);
        if (!reader.Read() || reader.TokenType != JsonTokenType.StartObject)
        {
            throw new JsonException("Expected JSON object envelope.");
        }

        bool ok = false;
        bool sawData = false;
        string? envelopeError = null;

        string daemonState = "stopped";
        string? dataError = null;
        ulong revision = 0;
        ulong uptimeSecs = 0;
        bool changed = true;
        GuiSnapshot? snapshot = null;
        bool legacyFallback = false;

        while (reader.Read() && reader.TokenType != JsonTokenType.EndObject)
        {
            if (reader.TokenType != JsonTokenType.PropertyName)
            {
                continue;
            }
            if (reader.ValueTextEquals("ok"u8))
            {
                reader.Read();
                ok = reader.GetBoolean();
            }
            else if (reader.ValueTextEquals("error"u8))
            {
                reader.Read();
                envelopeError = reader.TokenType == JsonTokenType.Null ? null : reader.GetString();
            }
            else if (reader.ValueTextEquals("data"u8))
            {
                reader.Read();
                if (reader.TokenType == JsonTokenType.StartObject)
                {
                    sawData = true;
                    while (reader.Read() && reader.TokenType != JsonTokenType.EndObject)
                    {
                        if (reader.TokenType != JsonTokenType.PropertyName)
                        {
                            continue;
                        }
                        if (reader.ValueTextEquals("daemon_state"u8))
                        {
                            reader.Read();
                            if (reader.TokenType == JsonTokenType.String)
                            {
                                daemonState = reader.ValueTextEquals("running"u8)
                                    ? "running"
                                    : (reader.ValueTextEquals("stopped"u8)
                                        ? "stopped"
                                        : (reader.ValueTextEquals("unreachable"u8)
                                            ? "unreachable"
                                            : (reader.GetString() ?? "stopped")));
                            }
                        }
                        else if (reader.ValueTextEquals("error"u8))
                        {
                            reader.Read();
                            dataError = reader.TokenType == JsonTokenType.Null ? null : reader.GetString();
                        }
                        else if (reader.ValueTextEquals("revision"u8))
                        {
                            reader.Read();
                            if (reader.TokenType == JsonTokenType.Number)
                            {
                                revision = reader.GetUInt64();
                            }
                        }
                        else if (reader.ValueTextEquals("uptime_secs"u8))
                        {
                            reader.Read();
                            if (reader.TokenType == JsonTokenType.Number)
                            {
                                uptimeSecs = reader.GetUInt64();
                            }
                        }
                        else if (reader.ValueTextEquals("changed"u8))
                        {
                            reader.Read();
                            changed = reader.GetBoolean();
                        }
                        else if (reader.ValueTextEquals("legacy_fallback"u8))
                        {
                            reader.Read();
                            legacyFallback = reader.GetBoolean();
                        }
                        else if (reader.ValueTextEquals("snapshot"u8))
                        {
                            reader.Read();
                            if (reader.TokenType == JsonTokenType.StartObject)
                            {
                                snapshot = JsonSerializer.Deserialize(ref reader, BridgeJsonContext.Default.GuiSnapshot);
                            }
                            else if (reader.TokenType != JsonTokenType.Null)
                            {
                                reader.Skip();
                            }
                        }
                        else
                        {
                            reader.Read();
                            reader.Skip();
                        }
                    }
                }
                else
                {
                    reader.Skip();
                }
            }
            else
            {
                reader.Read();
                reader.Skip();
            }
        }

        if (!ok)
        {
            throw new HandfastBridgeException(envelopeError ?? "Bridge operation failed.");
        }
        if (!sawData)
        {
            throw new HandfastBridgeException("Native bridge returned null payload data.");
        }

        return new GuiSnapshotIfChangedResult
        {
            DaemonState = daemonState,
            Error = dataError,
            Revision = revision,
            UptimeSecs = uptimeSecs,
            Changed = changed,
            Snapshot = snapshot,
            LegacyFallback = legacyFallback,
        };
    }

    /// <summary>
    /// Zero-heap-allocation <see cref="Utf8JsonReader"/> fast path for <c>tray_wait_events</c>:
    /// returns cached singletons when <c>events</c> is empty.
    /// </summary>
    public static TrayWaitResult ParseTrayWaitEnvelope(ReadOnlySpan<byte> utf8Envelope)
    {
        var reader = new Utf8JsonReader(utf8Envelope);
        if (!reader.Read() || reader.TokenType != JsonTokenType.StartObject)
        {
            throw new JsonException("Expected JSON object envelope.");
        }

        bool ok = false;
        bool sawData = false;
        string? envelopeError = null;
        List<TrayEventDto>? events = null;
        bool shutdown = false;

        while (reader.Read() && reader.TokenType != JsonTokenType.EndObject)
        {
            if (reader.TokenType != JsonTokenType.PropertyName)
            {
                continue;
            }
            if (reader.ValueTextEquals("ok"u8))
            {
                reader.Read();
                ok = reader.GetBoolean();
            }
            else if (reader.ValueTextEquals("error"u8))
            {
                reader.Read();
                envelopeError = reader.TokenType == JsonTokenType.Null ? null : reader.GetString();
            }
            else if (reader.ValueTextEquals("data"u8))
            {
                reader.Read();
                if (reader.TokenType == JsonTokenType.StartObject)
                {
                    sawData = true;
                    while (reader.Read() && reader.TokenType != JsonTokenType.EndObject)
                    {
                        if (reader.TokenType != JsonTokenType.PropertyName)
                        {
                            continue;
                        }
                        if (reader.ValueTextEquals("shutdown"u8))
                        {
                            reader.Read();
                            shutdown = reader.GetBoolean();
                        }
                        else if (reader.ValueTextEquals("events"u8))
                        {
                            reader.Read();
                            if (reader.TokenType == JsonTokenType.StartArray)
                            {
                                Utf8JsonReader peek = reader;
                                if (peek.Read() && peek.TokenType == JsonTokenType.EndArray)
                                {
                                    reader = peek;
                                }
                                else
                                {
                                    events = JsonSerializer.Deserialize(ref reader, BridgeJsonContext.Default.ListTrayEventDto);
                                }
                            }
                            else
                            {
                                reader.Skip();
                            }
                        }
                        else
                        {
                            reader.Read();
                            reader.Skip();
                        }
                    }
                }
                else
                {
                    reader.Skip();
                }
            }
            else
            {
                reader.Read();
                reader.Skip();
            }
        }

        if (!ok)
        {
            throw new HandfastBridgeException(envelopeError ?? "Bridge operation failed.");
        }
        if (!sawData)
        {
            throw new HandfastBridgeException("Native bridge returned null payload data.");
        }
        if (events is null || events.Count == 0)
        {
            return shutdown ? TrayWaitResult.ShutDownResult : TrayWaitResult.Empty;
        }
        return new TrayWaitResult { Events = events, Shutdown = shutdown };
    }

    public static int FormatGuiSnapshotIfChangedRequestUtf8(string dataDir, ulong? sinceRevision)
    {
        (ArrayBufferWriter<byte> buffer, Utf8JsonWriter writer) = RentThreadWriter();
        try
        {
            WriteGuiSnapshotIfChangedRequestJson(writer, dataDir, sinceRevision);
            writer.Flush();
            return buffer.WrittenCount;
        }
        finally
        {
            ReturnThreadWriter(buffer, scrub: false);
        }
    }

    public static int FormatPluginActionRequestUtf8(string dataDir, string deviceId, PluginActionPayload action)
    {
        (ArrayBufferWriter<byte> buffer, Utf8JsonWriter writer) = RentThreadWriter();
        try
        {
            writer.WriteStartObject();
            writer.WriteString("op"u8, "plugin_action"u8);
            writer.WriteString("data_dir"u8, dataDir);
            writer.WriteString("device_id"u8, deviceId);
            writer.WritePropertyName("action"u8);
            action.WriteTo(writer);
            writer.WriteEndObject();
            writer.Flush();
            return buffer.WrittenCount;
        }
        finally
        {
            ReturnThreadWriter(buffer, scrub: false);
        }
    }

    public static int FormatTrayWaitRequestUtf8(string dataDir, ulong timeoutMs)
    {
        (ArrayBufferWriter<byte> buffer, Utf8JsonWriter writer) = RentThreadWriter();
        try
        {
            writer.WriteStartObject();
            writer.WriteString("op"u8, "tray_wait_events"u8);
            writer.WriteString("data_dir"u8, dataDir);
            writer.WriteNumber("timeout_ms"u8, timeoutMs);
            writer.WriteEndObject();
            writer.Flush();
            return buffer.WrittenCount;
        }
        finally
        {
            ReturnThreadWriter(buffer, scrub: false);
        }
    }

    private static void WriteGuiSnapshotIfChangedRequestJson(
        Utf8JsonWriter writer,
        string dir,
        ulong? sinceRevision)
    {
        writer.WriteStartObject();
        writer.WriteString("op"u8, "gui_snapshot_if_changed"u8);
        writer.WriteString("data_dir"u8, dir);
        if (sinceRevision.HasValue)
        {
            writer.WriteNumber("since_revision"u8, sinceRevision.Value);
        }
        writer.WriteEndObject();
    }

    // -----------------------------------------------------------------------
    // Low-level Zero-Copy C-ABI JSON call + DLL resolution
    // -----------------------------------------------------------------------

    private static Task RunAsync(Action action, CancellationToken ct) =>
        Task.Run(action, ct);

    private static Task<T> RunAsync<T>(Func<T> func, CancellationToken ct) =>
        Task.Run(func, ct);

    private static void CallSimpleOpAck(ReadOnlySpan<byte> opUtf8, string dir)
    {
        (ArrayBufferWriter<byte> buffer, Utf8JsonWriter writer) = RentThreadWriter();
        try
        {
            writer.WriteStartObject();
            writer.WriteString("op"u8, opUtf8);
            writer.WriteString("data_dir"u8, dir);
            writer.WriteEndObject();
            writer.Flush();
            InvokeFfiAck(buffer.WrittenSpan);
        }
        finally
        {
            ReturnThreadWriter(buffer, scrub: false);
        }
    }

    private static void CallBridgeAck<TState>(TState state, RequestWriter<TState> writeRequest)
    {
        (ArrayBufferWriter<byte> buffer, Utf8JsonWriter writer) = RentThreadWriter();
        try
        {
            writeRequest(writer, state);
            writer.Flush();
            InvokeFfiAck(buffer.WrittenSpan);
        }
        finally
        {
            ReturnThreadWriter(buffer, scrub: false);
        }
    }

    private delegate TResult SpanResponseParser<out TResult>(ReadOnlySpan<byte> utf8);

    private static void InvokeFfiAck(ReadOnlySpan<byte> reqSpan)
    {
        nint outPtr = 0;
        nuint outLen = 0;
        try
        {
            unsafe
            {
                fixed (byte* pReq = reqSpan)
                {
                    outPtr = handfast_ffi_call((nint)pReq, (nuint)reqSpan.Length, out outLen);
                }
            }

            if (outPtr == 0 || outLen == 0)
            {
                throw new HandfastBridgeException("Native bridge returned an empty response.");
            }

            int byteLen = checked((int)outLen);
            unsafe
            {
                ReadOnlySpan<byte> respSpan = new((void*)outPtr, byteLen);
                ParseAckEnvelope(respSpan);
            }
        }
        catch (DllNotFoundException ex)
        {
            throw new HandfastBridgeException(
                "Could not locate handfast_daemon.dll. Run `cargo build -p handfast-daemon --features gui` or `cargo run -p xtask -- build`.",
                ex);
        }
        finally
        {
            if (outPtr != 0)
            {
                handfast_ffi_free(outPtr, outLen);
            }
        }
    }

    private static void ParseAckEnvelope(ReadOnlySpan<byte> utf8)
    {
        var reader = new Utf8JsonReader(utf8);
        if (!reader.Read() || reader.TokenType != JsonTokenType.StartObject)
        {
            throw new JsonException("Expected JSON object envelope.");
        }

        bool ok = false;
        string? error = null;

        while (reader.Read() && reader.TokenType != JsonTokenType.EndObject)
        {
            if (reader.TokenType != JsonTokenType.PropertyName)
            {
                continue;
            }
            if (reader.ValueTextEquals("ok"u8))
            {
                reader.Read();
                ok = reader.GetBoolean();
            }
            else if (reader.ValueTextEquals("error"u8))
            {
                reader.Read();
                error = reader.TokenType == JsonTokenType.Null ? null : reader.GetString();
            }
            else
            {
                reader.Read();
                reader.Skip();
            }
        }

        if (!ok)
        {
            throw new HandfastBridgeException(error ?? "Bridge operation failed.");
        }
    }

    private static TResult CallBridgeSpan<TState, TResult>(
        TState state,
        RequestWriter<TState> writeRequest,
        SpanResponseParser<TResult> parseResponse)
    {
        (ArrayBufferWriter<byte> buffer, Utf8JsonWriter writer) = RentThreadWriter();
        nint outPtr = 0;
        nuint outLen = 0;

        try
        {
            writeRequest(writer, state);
            writer.Flush();

            ReadOnlySpan<byte> reqSpan = buffer.WrittenSpan;
            unsafe
            {
                fixed (byte* pReq = reqSpan)
                {
                    outPtr = handfast_ffi_call((nint)pReq, (nuint)reqSpan.Length, out outLen);
                }
            }

            if (outPtr == 0 || outLen == 0)
            {
                throw new HandfastBridgeException("Native bridge returned an empty response.");
            }

            int byteLen = checked((int)outLen);
            unsafe
            {
                ReadOnlySpan<byte> respSpan = new((void*)outPtr, byteLen);
                return parseResponse(respSpan);
            }
        }
        catch (DllNotFoundException ex)
        {
            throw new HandfastBridgeException(
                "Could not locate handfast_daemon.dll. Run `cargo build -p handfast-daemon --features gui` or `cargo run -p xtask -- build`.",
                ex);
        }
        finally
        {
            if (outPtr != 0)
            {
                handfast_ffi_free(outPtr, outLen);
            }
            ReturnThreadWriter(buffer, scrub: false);
        }
    }

    private static TData CallBridge<TState, TData>(
        TState state,
        RequestWriter<TState> writeRequest,
        JsonTypeInfo<BridgeEnvelope<TData>> responseTypeInfo,
        bool scrubRequestBuffer = false)
    {
        (ArrayBufferWriter<byte> buffer, Utf8JsonWriter writer) = RentThreadWriter();
        nint outPtr = 0;
        nuint outLen = 0;

        try
        {
            writeRequest(writer, state);
            writer.Flush();

            ReadOnlySpan<byte> reqSpan = buffer.WrittenSpan;
            unsafe
            {
                fixed (byte* pReq = reqSpan)
                {
                    outPtr = handfast_ffi_call((nint)pReq, (nuint)reqSpan.Length, out outLen);
                }
            }

            if (outPtr == 0 || outLen == 0)
            {
                throw new HandfastBridgeException("Native bridge returned an empty response.");
            }

            int byteLen = checked((int)outLen);
            BridgeEnvelope<TData> envelope;
            unsafe
            {
                ReadOnlySpan<byte> respSpan = new((void*)outPtr, byteLen);
                envelope = JsonSerializer.Deserialize(respSpan, responseTypeInfo);
            }

            return UnwrapEnvelope(envelope);
        }
        catch (DllNotFoundException ex)
        {
            throw new HandfastBridgeException(
                "Could not locate handfast_daemon.dll. Run `cargo build -p handfast-daemon --features gui` or `cargo run -p xtask -- build`.",
                ex);
        }
        finally
        {
            if (outPtr != 0)
            {
                handfast_ffi_free(outPtr, outLen);
            }
            ReturnThreadWriter(buffer, scrubRequestBuffer);
        }
    }

    private static TData UnwrapEnvelope<TData>(BridgeEnvelope<TData> envelope)
    {
        if (!envelope.Ok)
        {
            throw new HandfastBridgeException(envelope.Error ?? "Bridge operation failed.");
        }
        if (envelope.Data is null)
        {
            throw new HandfastBridgeException("Native bridge returned null payload data.");
        }
        return envelope.Data;
    }

    private static (ArrayBufferWriter<byte> Buffer, Utf8JsonWriter Writer) RentThreadWriter()
    {
        ArrayBufferWriter<byte> buffer = t_requestBuffer ??= new ArrayBufferWriter<byte>(InitialRequestBufferCapacity);
        buffer.ResetWrittenCount();

        Utf8JsonWriter? writer = t_jsonWriter;
        if (writer is null)
        {
            writer = new Utf8JsonWriter(buffer);
            t_jsonWriter = writer;
        }
        else
        {
            writer.Reset(buffer);
        }

        return (buffer, writer);
    }

    private static void ReturnThreadWriter(ArrayBufferWriter<byte> buffer, bool scrub)
    {
        if (scrub)
        {
            buffer.Clear();
        }
        else
        {
            buffer.ResetWrittenCount();
        }

        if (buffer.Capacity > MaxRetainedRequestBufferCapacity)
        {
            t_requestBuffer = null;
            t_jsonWriter?.Dispose();
            t_jsonWriter = null;
        }
    }

    private static bool IsUnknownBridgeOpError(string? message) =>
        !string.IsNullOrEmpty(message)
        && message.Contains("unknown variant", StringComparison.OrdinalIgnoreCase);

    private static nint ResolveNativeLibrary(string libraryName, Assembly assembly, DllImportSearchPath? searchPath)
    {
        if (!string.Equals(libraryName, NativeDllName, StringComparison.OrdinalIgnoreCase))
        {
            return 0;
        }

        string? envOverride = Environment.GetEnvironmentVariable("HANDFAST_FFI_DLL");
        if (!string.IsNullOrWhiteSpace(envOverride)
            && File.Exists(envOverride)
            && NativeLibrary.TryLoad(envOverride, out nint envHandle))
        {
            return envHandle;
        }

        foreach (string candidate in CandidateDllPaths())
        {
            if (File.Exists(candidate) && NativeLibrary.TryLoad(candidate, out nint handle))
            {
                return handle;
            }
        }

        return NativeLibrary.TryLoad("handfast_daemon.dll", assembly, searchPath, out nint fallback)
            ? fallback
            : 0;
    }

    private static IEnumerable<string> CandidateDllPaths()
    {
        string baseDir = AppContext.BaseDirectory;
        yield return Path.Combine(baseDir, "handfast_daemon.dll");

        DirectoryInfo? dir = new(baseDir);
        if (dir.Parent is not null)
        {
            yield return Path.Combine(dir.Parent.FullName, "handfast_daemon.dll");
        }

        // Dev-mode walk up to repo root (`target\debug` or `target\release`).
        for (int depth = 0; depth < 8 && dir is not null; depth++)
        {
            yield return Path.Combine(dir.FullName, "target", "release", "handfast_daemon.dll");
            yield return Path.Combine(dir.FullName, "target", "debug", "handfast_daemon.dll");
            dir = dir.Parent;
        }
    }

    [DllImport(NativeDllName, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    private static extern nint handfast_ffi_call(nint reqPtr, nuint reqLen, out nuint outLen);

    [DllImport(NativeDllName, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    private static extern void handfast_ffi_free(nint ptr, nuint len);
}
