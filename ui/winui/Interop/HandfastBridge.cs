using System.Buffers;
using System.IO;
using System.Reflection;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Text.Json;
using System.Text.Json.Serialization.Metadata;

namespace Handfast.WinUI.Interop;

/// <summary>
/// Thread-safe, zero-copy P/Invoke bridge and production <see cref="IDaemonBackend"/>
/// adapter into the native Rust <c>handfast_daemon.dll</c> C-ABI JSON entrypoint
/// (<c>handfast_ffi_call</c> / <c>handfast_ffi_free</c>), powered by pooled UTF-8 writers
/// and source-generated <see cref="BridgeJsonContext"/> span deserialization.
/// </summary>
public sealed partial class HandfastBridge : IDaemonBackend
{
    private const string NativeDllName = "handfast_daemon";
    private const int InitialRequestBufferCapacity = 512;
    private const int MaxRetainedRequestBufferCapacity = 65_536;

    private delegate void RequestWriter<in TState>(Utf8JsonWriter writer, TState state);
    private delegate TResult SpanResponseParser<out TResult>(ReadOnlySpan<byte> utf8);

    [ThreadStatic]
    private static ArrayBufferWriter<byte>? t_requestBuffer;

    [ThreadStatic]
    private static Utf8JsonWriter? t_jsonWriter;

    private static volatile string? s_cachedDefaultDataDir;
    private static volatile bool s_legacySnapshotIfChangedFallback;
    private static volatile bool s_legacyTrayWaitFallback;

    private readonly object _trayWaitGate = new();
    private readonly AutoResetEvent _trayWaitSignal = new(false);
    private Thread? _trayWaitThread;
    private TaskCompletionSource<TrayWaitResult>? _pendingTrayWaitTcs;
    private ulong _pendingTrayTimeoutMs = 30_000;
    private volatile bool _trayShutDown;

    static HandfastBridge()
    {
        NativeLibrary.SetDllImportResolver(typeof(HandfastBridge).Assembly, ResolveNativeLibrary);
    }

    public HandfastBridge(string? overrideDataDir = null)
    {
        DataDir = EffectiveDataDir(overrideDataDir);
    }

    public string DataDir { get; }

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
    // Process Entrypoint & Single-Instance Guard (static pre-window helpers)
    // -----------------------------------------------------------------------

    /// <summary>
    /// Run the full Handfast CLI &amp; daemon entrypoint inside <c>handfast_daemon.dll</c>
    /// before WinRT/WinUI initializes so one single <c>Handfast.exe</c> serves GUI,
    /// daemon, and CLI modes under one Windows Firewall identity.
    /// </summary>
    public static int RunCliMain() => handfast_cli_main();

    /// <summary>
    /// Acquire the per-<c>data_dir</c> GUI single-instance guard. Returns <c>true</c>
    /// if this process is primary, or <c>false</c> after signaling an existing instance
    /// (and optionally handing off Windows Explorer <c>--send-to</c> file paths).
    /// </summary>
    public static bool SingleInstanceAcquire(
        string? dataDir = null,
        IReadOnlyList<string>? sendToPaths = null)
    {
        SingleInstancePayload payload = CallBridge(
            (Dir: EffectiveDataDir(dataDir), Paths: sendToPaths),
            static (w, state) =>
            {
                w.WriteStartObject();
                w.WriteString("op"u8, "single_instance_acquire"u8);
                w.WriteString("data_dir"u8, state.Dir);
                if (state.Paths is { Count: > 0 })
                {
                    w.WriteStartArray("send_to_paths"u8);
                    for (int i = 0; i < state.Paths.Count; i++)
                    {
                        w.WriteStringValue(state.Paths[i]);
                    }
                    w.WriteEndArray();
                }
                w.WriteEndObject();
            },
            BridgeJsonContext.Default.SingleInstanceEnvelope);
        return payload.IsPrimary;
    }

    // -----------------------------------------------------------------------
    // IDaemonBackend: System Tray & Realtime Input
    // -----------------------------------------------------------------------

    public bool TrayStart(TraySnapshotDto snapshot)
    {
        TrayStartPayload payload = CallBridge(
            (Dir: DataDir, Snapshot: snapshot),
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

    public void TrayUpdate(TraySnapshotDto snapshot) =>
        CallBridgeAck(
            (Dir: DataDir, Snapshot: snapshot),
            static (w, s) =>
            {
                w.WriteStartObject();
                w.WriteString("op"u8, "tray_update"u8);
                w.WriteString("data_dir"u8, s.Dir);
                w.WritePropertyName("snapshot"u8);
                JsonSerializer.Serialize(w, s.Snapshot, BridgeJsonContext.Default.TraySnapshotDto);
                w.WriteEndObject();
            });

    public List<TrayEventDto> TrayDrainEvents()
    {
        TrayDrainPayload payload = CallBridge(
            DataDir,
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

    public Task<TrayWaitResult> TrayWaitEventsAsync(ulong timeoutMs = 30_000, CancellationToken ct = default)
    {
        TaskCompletionSource<TrayWaitResult> tcs;
        lock (_trayWaitGate)
        {
            if (_trayShutDown)
            {
                return Task.FromResult(TrayWaitResult.ShutDownResult);
            }

            tcs = new TaskCompletionSource<TrayWaitResult>(TaskCreationOptions.RunContinuationsAsynchronously);
            _pendingTrayWaitTcs = tcs;
            _pendingTrayTimeoutMs = timeoutMs;

            if (_trayWaitThread is null)
            {
                _trayWaitThread = new Thread(TrayWaitThreadMain)
                {
                    IsBackground = true,
                    Name = "Handfast.TrayWait",
                };
                _trayWaitThread.Start();
            }

            _trayWaitSignal.Set();
        }

        return ct.CanBeCanceled ? AttachCancellationAsync(tcs.Task, ct) : tcs.Task;
    }

    public void TrayShutdown()
    {
        TaskCompletionSource<TrayWaitResult>? pending;
        lock (_trayWaitGate)
        {
            _trayShutDown = true;
            pending = _pendingTrayWaitTcs;
            _pendingTrayWaitTcs = null;
        }

        try
        {
            CallSimpleOpAck("tray_shutdown"u8, DataDir);
        }
        catch
        {
            // Best-effort cleanup during exit.
        }

        _trayWaitSignal.Set();
        pending?.TrySetResult(TrayWaitResult.ShutDownResult);
    }

    private void TrayWaitThreadMain()
    {
        while (!_trayShutDown)
        {
            _trayWaitSignal.WaitOne();
            if (_trayShutDown)
            {
                break;
            }

            TaskCompletionSource<TrayWaitResult>? tcs;
            ulong timeoutMs;
            lock (_trayWaitGate)
            {
                tcs = _pendingTrayWaitTcs;
                _pendingTrayWaitTcs = null;
                timeoutMs = _pendingTrayTimeoutMs;
            }

            if (tcs is null)
            {
                continue;
            }

            try
            {
                TrayWaitResult res = TrayWaitEventsSync(timeoutMs);
                if (res.Shutdown)
                {
                    _trayShutDown = true;
                }
                tcs.TrySetResult(res);
            }
            catch (Exception ex)
            {
                tcs.TrySetException(ex);
            }
        }
    }

    private TrayWaitResult TrayWaitEventsSync(ulong timeoutMs)
    {
        if (!s_legacyTrayWaitFallback)
        {
            try
            {
                return CallBridgeSpan(
                    (Dir: DataDir, TimeoutMs: timeoutMs),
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
            Events = TrayDrainEvents(),
            Shutdown = false,
        };
    }

    private static async Task<TrayWaitResult> AttachCancellationAsync(Task<TrayWaitResult> task, CancellationToken ct)
    {
        var cancelTcs = new TaskCompletionSource<TrayWaitResult>(TaskCreationOptions.RunContinuationsAsynchronously);
        using CancellationTokenRegistration reg = ct.Register(
            static s => ((TaskCompletionSource<TrayWaitResult>)s!).TrySetCanceled(),
            cancelTcs);
        Task<TrayWaitResult> completed = await Task.WhenAny(task, cancelTcs.Task).ConfigureAwait(false);
        return await completed.ConfigureAwait(false);
    }

    public void SendRealtimePointer(string deviceId, RealtimePointerKind kind, int dx, int dy) =>
        CallBridgeAck(
            (Dir: DataDir, DeviceId: deviceId, Kind: kind, Dx: dx, Dy: dy),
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
    // IDaemonBackend: Daemon Control, Telemetry, Actions, Config & Host Ops
    // -----------------------------------------------------------------------

    public Task<GuiSnapshotResult> GetGuiSnapshotAsync(CancellationToken ct = default) =>
        Task.Run(() => GetGuiSnapshotSync(DataDir), ct);

    public ValueTask<GuiSnapshotIfChangedResult> GetGuiSnapshotIfChangedAsync(
        ulong? sinceRevision,
        CancellationToken ct = default)
    {
        if (Thread.CurrentThread.IsBackground)
        {
            ct.ThrowIfCancellationRequested();
            return ValueTask.FromResult(GetGuiSnapshotIfChangedSync(sinceRevision, DataDir));
        }
        return new ValueTask<GuiSnapshotIfChangedResult>(
            Task.Run(() => GetGuiSnapshotIfChangedSync(sinceRevision, DataDir), ct));
    }

    private static GuiSnapshotResult GetGuiSnapshotSync(string dir) =>
        CallBridgeSpan(
            dir,
            static (w, d) =>
            {
                w.WriteStartObject();
                w.WriteString("op"u8, "gui_snapshot"u8);
                w.WriteString("data_dir"u8, d);
                w.WriteEndObject();
            },
            ParseGuiSnapshotEnvelope);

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
        return new GuiSnapshotIfChangedResult(
            legacy.DaemonState,
            legacy.Error,
            legacy.Snapshot?.Revision ?? 0,
            legacy.Snapshot?.Status.UptimeSecs ?? 0,
            changed: true,
            legacy.Snapshot,
            legacy.LegacyFallback);
    }

    public Task StartDaemonAsync(CancellationToken ct = default) =>
        Task.Run(() => CallSimpleOpAck("start_daemon"u8, DataDir), ct);

    public Task StopDaemonAsync(CancellationToken ct = default) =>
        Task.Run(() => CallSimpleOpAck("stop_daemon"u8, DataDir), ct);

    public Task RestartDaemonAsync(CancellationToken ct = default) =>
        Task.Run(() => CallSimpleOpAck("restart_daemon"u8, DataDir), ct);

    public Task<string> PairRequestAsync(string deviceId, CancellationToken ct = default) =>
        Task.Run(() =>
        {
            PairRequestPayload payload = CallBridge(
                (Dir: DataDir, DeviceId: deviceId),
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

    public Task PairingDecisionAsync(
        string deviceId,
        bool accept,
        string fingerprint,
        CancellationToken ct = default) =>
        Task.Run(() =>
        {
            CallBridgeAck(
                (Dir: DataDir, DeviceId: deviceId, Accept: accept, Fingerprint: fingerprint),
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

    public Task UnpairAsync(string deviceId, CancellationToken ct = default) =>
        Task.Run(() =>
        {
            CallBridgeAck(
                (Dir: DataDir, DeviceId: deviceId),
                static (w, s) =>
                {
                    w.WriteStartObject();
                    w.WriteString("op"u8, "unpair"u8);
                    w.WriteString("data_dir"u8, s.Dir);
                    w.WriteString("device_id"u8, s.DeviceId);
                    w.WriteEndObject();
                });
        }, ct);

    public Task PluginActionAsync(string deviceId, PluginActionPayload action, CancellationToken ct = default) =>
        Task.Run(() =>
        {
            CallBridgeAck(
                (Dir: DataDir, DeviceId: deviceId, Action: action),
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

    public Task CancelTransferAsync(string deviceId, ulong transferId, CancellationToken ct = default) =>
        Task.Run(() =>
        {
            CallBridgeAck(
                (Dir: DataDir, DeviceId: deviceId, TransferId: transferId),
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

    public Task<ulong> ShareFileAsync(string deviceId, string path, CancellationToken ct = default) =>
        Task.Run(() =>
        {
            ShareFilePayload payload = CallBridge(
                (Dir: DataDir, DeviceId: deviceId, Path: path),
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

    public Task SetGlobalPluginEnabledAsync(string plugin, bool? enabled, CancellationToken ct = default) =>
        Task.Run(() =>
        {
            CallBridgeAck(
                (Dir: DataDir, Plugin: plugin, Enabled: enabled),
                static (w, s) =>
                {
                    w.WriteStartObject();
                    w.WriteString("op"u8, "set_global_plugin_enabled"u8);
                    w.WriteString("data_dir"u8, s.Dir);
                    w.WriteString("plugin"u8, s.Plugin);
                    if (s.Enabled.HasValue) w.WriteBoolean("enabled"u8, s.Enabled.Value);
                    else w.WriteNull("enabled"u8);
                    w.WriteEndObject();
                });
        }, ct);

    public Task SetDevicePluginEnabledAsync(
        string deviceId,
        string plugin,
        bool? enabled,
        CancellationToken ct = default) =>
        Task.Run(() =>
        {
            CallBridgeAck(
                (Dir: DataDir, DeviceId: deviceId, Plugin: plugin, Enabled: enabled),
                static (w, s) =>
                {
                    w.WriteStartObject();
                    w.WriteString("op"u8, "set_device_plugin_enabled"u8);
                    w.WriteString("data_dir"u8, s.Dir);
                    w.WriteString("device_id"u8, s.DeviceId);
                    w.WriteString("plugin"u8, s.Plugin);
                    if (s.Enabled.HasValue) w.WriteBoolean("enabled"u8, s.Enabled.Value);
                    else w.WriteNull("enabled"u8);
                    w.WriteEndObject();
                });
        }, ct);

    public Task<bool> SaveConfigAsync(SaveConfigRequest config, CancellationToken ct = default) =>
        Task.Run(() =>
        {
            SaveConfigPayload payload = CallBridge(
                (Dir: DataDir, Config: config),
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

    public Task<SftpCredentials?> GetSftpCredentialsAsync(string deviceId, CancellationToken ct = default) =>
        Task.Run(() =>
        {
            SftpCredentialsPayload payload = CallBridge(
                (Dir: DataDir, DeviceId: deviceId),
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

    public Task<GuiPrefs> LoadGuiPrefsAsync(CancellationToken ct = default) =>
        Task.Run(() =>
        {
            LoadGuiPrefsPayload payload = CallBridge(
                DataDir,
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

    public Task SaveGuiPrefsAsync(GuiPrefs prefs, CancellationToken ct = default) =>
        Task.Run(() =>
        {
            CallBridgeAck(
                (Dir: DataDir, Prefs: prefs),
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

    public Task<LogTailSnapshot> ReadLogTailAsync(
        ulong maxBytes = 65536,
        int maxLines = 400,
        CancellationToken ct = default) =>
        Task.Run(() =>
            CallBridge(
                (Dir: DataDir, MaxBytes: maxBytes, MaxLines: maxLines),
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

    public Task<ServiceStatusInfo> QueryServiceAsync(CancellationToken ct = default) =>
        Task.Run(() =>
            CallBridge(
                DataDir,
                static (w, dir) =>
                {
                    w.WriteStartObject();
                    w.WriteString("op"u8, "query_service"u8);
                    w.WriteString("data_dir"u8, dir);
                    w.WriteEndObject();
                },
                BridgeJsonContext.Default.ServiceStatusEnvelope),
            ct);

    public Task<List<string>> InstallServiceAsync(CancellationToken ct = default) =>
        Task.Run(() =>
        {
            InstallServicePayload payload = CallBridge(
                DataDir,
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

    public Task UninstallServiceAsync(CancellationToken ct = default) =>
        Task.Run(() => CallSimpleOpAck("uninstall_service"u8, DataDir), ct);

    public Task<UpdateCheckInfo> CheckUpdatesAsync(CancellationToken ct = default) =>
        Task.Run(() =>
            CallBridge(
                DataDir,
                static (w, dir) =>
                {
                    w.WriteStartObject();
                    w.WriteString("op"u8, "check_updates"u8);
                    w.WriteString("data_dir"u8, dir);
                    w.WriteEndObject();
                },
                BridgeJsonContext.Default.UpdateCheckEnvelope),
            ct);

    public Task<UpdateApplyInfo> ApplyUpdateAsync(CancellationToken ct = default) =>
        Task.Run(() =>
            CallBridge(
                DataDir,
                static (w, dir) =>
                {
                    w.WriteStartObject();
                    w.WriteString("op"u8, "apply_update"u8);
                    w.WriteString("data_dir"u8, dir);
                    w.WriteEndObject();
                },
                BridgeJsonContext.Default.UpdateApplyEnvelope),
            ct);

    public Task<DoctorReport> RunDoctorAsync(CancellationToken ct = default) =>
        Task.Run(() =>
            CallBridge(
                DataDir,
                static (w, dir) =>
                {
                    w.WriteStartObject();
                    w.WriteString("op"u8, "run_doctor"u8);
                    w.WriteString("data_dir"u8, dir);
                    w.WriteEndObject();
                },
                BridgeJsonContext.Default.DoctorReportEnvelope),
            ct);

    // -----------------------------------------------------------------------
    // Zero-copy span parsers & request formatters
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
    /// allocates 0 bytes when <c>changed == false</c> and <c>snapshot == null</c>, and delegates
    /// non-null <c>snapshot</c> payloads directly to source-generated <see cref="BridgeJsonContext"/>.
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
        bool changed = false;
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
                            if (reader.ValueTextEquals("running"u8)) daemonState = "running";
                            else if (reader.ValueTextEquals("stopped"u8)) daemonState = "stopped";
                            else if (reader.ValueTextEquals("unreachable"u8)) daemonState = "unreachable";
                            else daemonState = reader.GetString() ?? "stopped";
                        }
                        else if (reader.ValueTextEquals("error"u8))
                        {
                            reader.Read();
                            dataError = reader.TokenType == JsonTokenType.Null ? null : reader.GetString();
                        }
                        else if (reader.ValueTextEquals("revision"u8))
                        {
                            reader.Read();
                            revision = reader.GetUInt64();
                        }
                        else if (reader.ValueTextEquals("uptime_secs"u8))
                        {
                            reader.Read();
                            uptimeSecs = reader.GetUInt64();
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
                            if (reader.TokenType == JsonTokenType.Null)
                            {
                                snapshot = null;
                            }
                            else
                            {
                                snapshot = JsonSerializer.Deserialize(
                                    ref reader,
                                    BridgeJsonContext.Default.GuiSnapshot);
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
        return new GuiSnapshotIfChangedResult(
            daemonState,
            dataError,
            revision,
            uptimeSecs,
            changed,
            snapshot,
            legacyFallback);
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

    [LibraryImport(NativeDllName)]
    [UnmanagedCallConv(CallConvs = [typeof(CallConvCdecl)])]
    private static partial int handfast_cli_main();

    [LibraryImport(NativeDllName)]
    [UnmanagedCallConv(CallConvs = [typeof(CallConvCdecl)])]
    private static partial nint handfast_ffi_call(nint reqPtr, nuint reqLen, out nuint outLen);

    [LibraryImport(NativeDllName)]
    [UnmanagedCallConv(CallConvs = [typeof(CallConvCdecl)])]
    private static partial void handfast_ffi_free(nint ptr, nuint len);
}
