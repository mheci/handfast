using System.IO;
using System.Reflection;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;

namespace Handfast.WinUI.Interop;

/// <summary>
/// Thread-safe P/Invoke bridge into the native Rust <c>handfast_daemon.dll</c>
/// C-ABI JSON entrypoint (<c>handfast_ffi_call</c> / <c>handfast_ffi_free</c>).
/// </summary>
public static class HandfastBridge
{
    private const string NativeDllName = "handfast_daemon";

    static HandfastBridge()
    {
        NativeLibrary.SetDllImportResolver(typeof(HandfastBridge).Assembly, ResolveNativeLibrary);
    }

    /// <summary>Resolve the effective state directory (<c>--data-dir</c> or <c>%LOCALAPPDATA%\handfast</c>).</summary>
    public static string EffectiveDataDir(string? overrideDir = null)
    {
        string? candidate = string.IsNullOrWhiteSpace(overrideDir)
            ? LaunchOptions.Current.DataDir
            : overrideDir;
        if (!string.IsNullOrWhiteSpace(candidate))
        {
            return candidate;
        }
        string localAppData = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
        return string.IsNullOrWhiteSpace(localAppData)
            ? Path.Combine(AppContext.BaseDirectory, "handfast-data")
            : Path.Combine(localAppData, "handfast");
    }

    // -----------------------------------------------------------------------
    // Single-instance & native Rust Win32 System Tray (synchronous fast paths)
    // -----------------------------------------------------------------------

    /// <summary>
    /// Acquire the per-<c>data_dir</c> GUI single-instance guard. Returns <c>true</c>
    /// if this process is primary, or <c>false</c> after signaling an existing instance.
    /// </summary>
    public static bool SingleInstanceAcquire(string? dataDir = null)
    {
        using JsonDocument doc = CallRaw(new JsonObject
        {
            ["op"] = "single_instance_acquire",
            ["data_dir"] = EffectiveDataDir(dataDir),
        });
        JsonElement payload = UnwrapOk(doc.RootElement);
        return payload.TryGetProperty("is_primary", out JsonElement val) && val.GetBoolean();
    }

    /// <summary>Start the audited Rust Win32 <c>Shell_NotifyIconW</c> tray thread.</summary>
    public static bool TrayStart(TraySnapshotDto snapshot, string? dataDir = null)
    {
        using JsonDocument doc = CallRaw(new JsonObject
        {
            ["op"] = "tray_start",
            ["data_dir"] = EffectiveDataDir(dataDir),
            ["snapshot"] = JsonSerializer.SerializeToNode(snapshot, BridgeJson.Options),
        });
        JsonElement payload = UnwrapOk(doc.RootElement);
        return payload.TryGetProperty("supported", out JsonElement val) && val.GetBoolean();
    }

    /// <summary>Update tray icon badge, tooltip, and dynamic context menu.</summary>
    public static void TrayUpdate(TraySnapshotDto snapshot, string? dataDir = null)
    {
        using JsonDocument doc = CallRaw(new JsonObject
        {
            ["op"] = "tray_update",
            ["data_dir"] = EffectiveDataDir(dataDir),
            ["snapshot"] = JsonSerializer.SerializeToNode(snapshot, BridgeJson.Options),
        });
        _ = UnwrapOk(doc.RootElement);
    }

    /// <summary>Drain all queued tray and single-instance wakeup events without blocking.</summary>
    public static List<TrayEventDto> TrayDrainEvents(string? dataDir = null)
    {
        using JsonDocument doc = CallRaw(new JsonObject
        {
            ["op"] = "tray_drain_events",
            ["data_dir"] = EffectiveDataDir(dataDir),
        });
        JsonElement payload = UnwrapOk(doc.RootElement);
        if (payload.TryGetProperty("events", out JsonElement eventsEl))
        {
            return eventsEl.Deserialize<List<TrayEventDto>>(BridgeJson.Options) ?? [];
        }
        return [];
    }

    /// <summary>Shut down the Rust tray thread cleanly (<c>NIM_DELETE</c>).</summary>
    public static void TrayShutdown(string? dataDir = null)
    {
        try
        {
            using JsonDocument doc = CallRaw(new JsonObject
            {
                ["op"] = "tray_shutdown",
                ["data_dir"] = EffectiveDataDir(dataDir),
            });
            _ = UnwrapOk(doc.RootElement);
        }
        catch
        {
            // Best-effort cleanup during exit.
        }
    }

    // -----------------------------------------------------------------------
    // Async daemon control, telemetry, actions, config, prefs, service & update
    // -----------------------------------------------------------------------

    public static Task<GuiSnapshotResult> GetGuiSnapshotAsync(string? dataDir = null, CancellationToken ct = default) =>
        RunAsync(() =>
        {
            using JsonDocument doc = CallRaw(new JsonObject
            {
                ["op"] = "gui_snapshot",
                ["data_dir"] = EffectiveDataDir(dataDir),
            });
            JsonElement payload = UnwrapOk(doc.RootElement);
            return payload.Deserialize<GuiSnapshotResult>(BridgeJson.Options) ?? new GuiSnapshotResult();
        }, ct);

    public static Task StartDaemonAsync(string? dataDir = null, CancellationToken ct = default) =>
        RunAsync(() =>
        {
            using JsonDocument doc = CallRaw(new JsonObject
            {
                ["op"] = "start_daemon",
                ["data_dir"] = EffectiveDataDir(dataDir),
            });
            _ = UnwrapOk(doc.RootElement);
        }, ct);

    public static Task StopDaemonAsync(string? dataDir = null, CancellationToken ct = default) =>
        RunAsync(() =>
        {
            using JsonDocument doc = CallRaw(new JsonObject
            {
                ["op"] = "stop_daemon",
                ["data_dir"] = EffectiveDataDir(dataDir),
            });
            _ = UnwrapOk(doc.RootElement);
        }, ct);

    public static Task RestartDaemonAsync(string? dataDir = null, CancellationToken ct = default) =>
        RunAsync(() =>
        {
            using JsonDocument doc = CallRaw(new JsonObject
            {
                ["op"] = "restart_daemon",
                ["data_dir"] = EffectiveDataDir(dataDir),
            });
            _ = UnwrapOk(doc.RootElement);
        }, ct);

    public static Task<string> PairRequestAsync(string deviceId, string? dataDir = null, CancellationToken ct = default) =>
        RunAsync(() =>
        {
            using JsonDocument doc = CallRaw(new JsonObject
            {
                ["op"] = "pair_request",
                ["data_dir"] = EffectiveDataDir(dataDir),
                ["device_id"] = deviceId,
            });
            JsonElement payload = UnwrapOk(doc.RootElement);
            return payload.TryGetProperty("verification_key", out JsonElement keyEl)
                ? keyEl.GetString() ?? ""
                : "";
        }, ct);

    public static Task PairingDecisionAsync(
        string deviceId,
        bool accept,
        string fingerprint,
        string? dataDir = null,
        CancellationToken ct = default) =>
        RunAsync(() =>
        {
            using JsonDocument doc = CallRaw(new JsonObject
            {
                ["op"] = "pairing_decision",
                ["data_dir"] = EffectiveDataDir(dataDir),
                ["device_id"] = deviceId,
                ["accept"] = accept,
                ["fingerprint"] = fingerprint,
            });
            _ = UnwrapOk(doc.RootElement);
        }, ct);

    public static Task UnpairAsync(string deviceId, string? dataDir = null, CancellationToken ct = default) =>
        RunAsync(() =>
        {
            using JsonDocument doc = CallRaw(new JsonObject
            {
                ["op"] = "unpair",
                ["data_dir"] = EffectiveDataDir(dataDir),
                ["device_id"] = deviceId,
            });
            _ = UnwrapOk(doc.RootElement);
        }, ct);

    public static Task PluginActionAsync(
        string deviceId,
        JsonNode action,
        string? dataDir = null,
        CancellationToken ct = default) =>
        RunAsync(() =>
        {
            using JsonDocument doc = CallRaw(new JsonObject
            {
                ["op"] = "plugin_action",
                ["data_dir"] = EffectiveDataDir(dataDir),
                ["device_id"] = deviceId,
                ["action"] = action.DeepClone(),
            });
            _ = UnwrapOk(doc.RootElement);
        }, ct);

    public static Task<ulong> ShareFileAsync(
        string deviceId,
        string path,
        string? dataDir = null,
        CancellationToken ct = default) =>
        RunAsync(() =>
        {
            using JsonDocument doc = CallRaw(new JsonObject
            {
                ["op"] = "share_file",
                ["data_dir"] = EffectiveDataDir(dataDir),
                ["device_id"] = deviceId,
                ["path"] = path,
            });
            JsonElement payload = UnwrapOk(doc.RootElement);
            return payload.TryGetProperty("bytes", out JsonElement b) ? b.GetUInt64() : 0UL;
        }, ct);

    public static Task SetGlobalPluginEnabledAsync(
        string plugin,
        bool? enabled,
        string? dataDir = null,
        CancellationToken ct = default) =>
        RunAsync(() =>
        {
            using JsonDocument doc = CallRaw(new JsonObject
            {
                ["op"] = "set_global_plugin_enabled",
                ["data_dir"] = EffectiveDataDir(dataDir),
                ["plugin"] = plugin,
                ["enabled"] = enabled.HasValue ? JsonValue.Create(enabled.Value) : null,
            });
            _ = UnwrapOk(doc.RootElement);
        }, ct);

    public static Task SetDevicePluginEnabledAsync(
        string deviceId,
        string plugin,
        bool? enabled,
        string? dataDir = null,
        CancellationToken ct = default) =>
        RunAsync(() =>
        {
            using JsonDocument doc = CallRaw(new JsonObject
            {
                ["op"] = "set_device_plugin_enabled",
                ["data_dir"] = EffectiveDataDir(dataDir),
                ["device_id"] = deviceId,
                ["plugin"] = plugin,
                ["enabled"] = enabled.HasValue ? JsonValue.Create(enabled.Value) : null,
            });
            _ = UnwrapOk(doc.RootElement);
        }, ct);

    public static Task<bool> SaveConfigAsync(
        SaveConfigRequest config,
        string? dataDir = null,
        CancellationToken ct = default) =>
        RunAsync(() =>
        {
            using JsonDocument doc = CallRaw(new JsonObject
            {
                ["op"] = "save_config",
                ["data_dir"] = EffectiveDataDir(dataDir),
                ["config"] = JsonSerializer.SerializeToNode(config, BridgeJson.Options),
            });
            JsonElement payload = UnwrapOk(doc.RootElement);
            return payload.TryGetProperty("restart_required", out JsonElement r) && r.GetBoolean();
        }, ct);

    public static Task<SftpCredentials?> GetSftpCredentialsAsync(
        string deviceId,
        string? dataDir = null,
        CancellationToken ct = default) =>
        RunAsync(() =>
        {
            using JsonDocument doc = CallRaw(new JsonObject
            {
                ["op"] = "get_sftp_credentials",
                ["data_dir"] = EffectiveDataDir(dataDir),
                ["device_id"] = deviceId,
            });
            JsonElement payload = UnwrapOk(doc.RootElement);
            if (payload.TryGetProperty("credentials", out JsonElement credEl)
                && credEl.ValueKind != JsonValueKind.Null)
            {
                return credEl.Deserialize<SftpCredentials>(BridgeJson.Options);
            }
            return null;
        }, ct);

    public static Task<GuiPrefs> LoadGuiPrefsAsync(string? dataDir = null, CancellationToken ct = default) =>
        RunAsync(() =>
        {
            using JsonDocument doc = CallRaw(new JsonObject
            {
                ["op"] = "load_gui_prefs",
                ["data_dir"] = EffectiveDataDir(dataDir),
            });
            JsonElement payload = UnwrapOk(doc.RootElement);
            if (payload.TryGetProperty("prefs", out JsonElement prefsEl))
            {
                return prefsEl.Deserialize<GuiPrefs>(BridgeJson.Options) ?? new GuiPrefs();
            }
            return new GuiPrefs();
        }, ct);

    public static Task SaveGuiPrefsAsync(GuiPrefs prefs, string? dataDir = null, CancellationToken ct = default) =>
        RunAsync(() =>
        {
            using JsonDocument doc = CallRaw(new JsonObject
            {
                ["op"] = "save_gui_prefs",
                ["data_dir"] = EffectiveDataDir(dataDir),
                ["prefs"] = JsonSerializer.SerializeToNode(prefs, BridgeJson.Options),
            });
            _ = UnwrapOk(doc.RootElement);
        }, ct);

    public static Task<LogTailSnapshot> ReadLogTailAsync(
        ulong maxBytes = 65536,
        int maxLines = 400,
        string? dataDir = null,
        CancellationToken ct = default) =>
        RunAsync(() =>
        {
            using JsonDocument doc = CallRaw(new JsonObject
            {
                ["op"] = "read_log_tail",
                ["data_dir"] = EffectiveDataDir(dataDir),
                ["max_bytes"] = maxBytes,
                ["max_lines"] = maxLines,
            });
            JsonElement payload = UnwrapOk(doc.RootElement);
            return payload.Deserialize<LogTailSnapshot>(BridgeJson.Options) ?? new LogTailSnapshot();
        }, ct);

    public static Task<ServiceStatusInfo> QueryServiceAsync(string? dataDir = null, CancellationToken ct = default) =>
        RunAsync(() =>
        {
            using JsonDocument doc = CallRaw(new JsonObject
            {
                ["op"] = "query_service",
                ["data_dir"] = EffectiveDataDir(dataDir),
            });
            JsonElement payload = UnwrapOk(doc.RootElement);
            return payload.Deserialize<ServiceStatusInfo>(BridgeJson.Options) ?? new ServiceStatusInfo();
        }, ct);

    public static Task<List<string>> InstallServiceAsync(string? dataDir = null, CancellationToken ct = default) =>
        RunAsync(() =>
        {
            using JsonDocument doc = CallRaw(new JsonObject
            {
                ["op"] = "install_service",
                ["data_dir"] = EffectiveDataDir(dataDir),
            });
            JsonElement payload = UnwrapOk(doc.RootElement);
            if (payload.TryGetProperty("notes", out JsonElement notesEl))
            {
                return notesEl.Deserialize<List<string>>(BridgeJson.Options) ?? [];
            }
            return [];
        }, ct);

    public static Task UninstallServiceAsync(string? dataDir = null, CancellationToken ct = default) =>
        RunAsync(() =>
        {
            using JsonDocument doc = CallRaw(new JsonObject
            {
                ["op"] = "uninstall_service",
                ["data_dir"] = EffectiveDataDir(dataDir),
            });
            _ = UnwrapOk(doc.RootElement);
        }, ct);

    public static Task<UpdateCheckInfo> CheckUpdatesAsync(string? dataDir = null, CancellationToken ct = default) =>
        RunAsync(() =>
        {
            using JsonDocument doc = CallRaw(new JsonObject
            {
                ["op"] = "check_updates",
                ["data_dir"] = EffectiveDataDir(dataDir),
            });
            JsonElement payload = UnwrapOk(doc.RootElement);
            return payload.Deserialize<UpdateCheckInfo>(BridgeJson.Options) ?? new UpdateCheckInfo();
        }, ct);

    public static Task<UpdateApplyInfo> ApplyUpdateAsync(string? dataDir = null, CancellationToken ct = default) =>
        RunAsync(() =>
        {
            using JsonDocument doc = CallRaw(new JsonObject
            {
                ["op"] = "apply_update",
                ["data_dir"] = EffectiveDataDir(dataDir),
            });
            JsonElement payload = UnwrapOk(doc.RootElement);
            return payload.Deserialize<UpdateApplyInfo>(BridgeJson.Options) ?? new UpdateApplyInfo();
        }, ct);

    public static Task WriteBrandIcoAsync(string path, string? dataDir = null, CancellationToken ct = default) =>
        RunAsync(() =>
        {
            using JsonDocument doc = CallRaw(new JsonObject
            {
                ["op"] = "write_brand_ico",
                ["data_dir"] = EffectiveDataDir(dataDir),
                ["path"] = path,
            });
            _ = UnwrapOk(doc.RootElement);
        }, ct);

    // -----------------------------------------------------------------------
    // Low-level C-ABI JSON call + DLL resolution
    // -----------------------------------------------------------------------

    private static Task RunAsync(Action action, CancellationToken ct) =>
        Task.Run(action, ct);

    private static Task<T> RunAsync<T>(Func<T> func, CancellationToken ct) =>
        Task.Run(func, ct);

    private static JsonDocument CallRaw(JsonObject request)
    {
        byte[] reqBytes = Encoding.UTF8.GetBytes(request.ToJsonString());
        nint outPtr = 0;
        nuint outLen = 0;

        try
        {
            unsafe
            {
                fixed (byte* pReq = reqBytes)
                {
                    outPtr = handfast_ffi_call((nint)pReq, (nuint)reqBytes.Length, out outLen);
                }
            }

            if (outPtr == 0 || outLen == 0)
            {
                throw new HandfastBridgeException("Native bridge returned an empty response.");
            }

            int byteLen = checked((int)outLen);
            byte[] respBytes = new byte[byteLen];
            Marshal.Copy(outPtr, respBytes, 0, byteLen);
            return JsonDocument.Parse(respBytes);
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

    private static JsonElement UnwrapOk(JsonElement root)
    {
        if (root.TryGetProperty("ok", out JsonElement okEl) && !okEl.GetBoolean())
        {
            string message = root.TryGetProperty("error", out JsonElement errEl)
                ? errEl.GetString() ?? "Bridge operation failed."
                : "Bridge operation failed.";
            throw new HandfastBridgeException(message);
        }
        if (root.TryGetProperty("data", out JsonElement dataEl) && dataEl.ValueKind == JsonValueKind.Object)
        {
            return dataEl;
        }
        return root;
    }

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
