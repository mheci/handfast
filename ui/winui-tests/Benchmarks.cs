using Handfast.WinUI.Controls;
using Handfast.WinUI.Interop;
using Handfast.WinUI.State;
using Microsoft.UI.Xaml;
using System.Diagnostics;
using System.Text;
using System.Text.Json;
using static Handfast.WinUI.Tests.TestAssert;

namespace Handfast.WinUI.Tests;

internal static class Benchmarks
{
    // -----------------------------------------------------------------------
    // Repeatable Release x64 Baseline & Post-Optimization Benchmark Suite (--bench)
    // -----------------------------------------------------------------------
    internal static async Task RunBenchmarksAsync()
    {
        Console.WriteLine();
        Console.WriteLine("=== Handfast WinUI 3 Release x64 Performance Benchmark (--bench) ===");

        GuiSnapshotResult richResult = BuildFull31PluginBenchmarkSnapshot();
        byte[] richEnvelopeUtf8 = BuildBridgeOkEnvelopeUtf8(richResult);
        byte[] unchangedEnvelopeUtf8 = Encoding.UTF8.GetBytes(
            "{\"ok\":true,\"data\":{\"daemon_state\":\"running\",\"error\":null,\"revision\":42,\"uptime_secs\":7201,\"changed\":false,\"snapshot\":null,\"legacy_fallback\":false}}");
        byte[] emptyTrayWaitEnvelopeUtf8 = Encoding.UTF8.GetBytes(
            "{\"ok\":true,\"data\":{\"events\":[],\"shutdown\":false}}");
        GuiSnapshot richSnap = richResult.Snapshot!;
        const string activePeerId = "peer_bench_0000000000000000000001";

        Console.WriteLine(
            $"Payload fixtures: full={richEnvelopeUtf8.Length:N0} UTF-8 B ({richSnap.RosterPlugins.Count} plugins, 2 peers, full telemetry) | " +
            $"unchanged={unchangedEnvelopeUtf8.Length:N0} UTF-8 B.");

        // 1A. 5,000 full 32 KB GuiSnapshot JSON deserializations (SourceGen BridgeJsonContext + zero-copy ReadOnlySpan<byte>)
        {
            const int iterations = 5_000;
            for (int w = 0; w < 200; w++)
            {
                _ = HandfastBridge.ParseGuiSnapshotEnvelope(richEnvelopeUtf8);
            }

            ForceCleanGc();
            long allocBefore = GC.GetAllocatedBytesForCurrentThread();
            var sw = Stopwatch.StartNew();
            int sink = 0;
            for (int i = 0; i < iterations; i++)
            {
                GuiSnapshotResult parsed = HandfastBridge.ParseGuiSnapshotEnvelope(richEnvelopeUtf8);
                sink += parsed.Snapshot?.RosterPlugins.Count ?? 0;
            }
            sw.Stop();
            long allocDelta = GC.GetAllocatedBytesForCurrentThread() - allocBefore;
            double usPerOp = (sw.Elapsed.TotalMilliseconds * 1000.0) / iterations;
            double opsPerSec = iterations / sw.Elapsed.TotalSeconds;
            long bytesPerOp = allocDelta / iterations;

            Console.WriteLine(
                $"[BENCH 1A] Full 32KB GuiSnapshot SourceGen span deserialize ({iterations:N0}x): {usPerOp:F2} us/op | {opsPerSec:N0} ops/s | {bytesPerOp:N0} B/op | total={sw.Elapsed.TotalMilliseconds:F1} ms, alloc={allocDelta / (1024.0 * 1024.0):F2} MiB (sink={sink})");
        }

        // 1B. 50,000 conditional GuiSnapshotIfChanged (changed=false) span deserializations
        {
            const int iterations = 50_000;
            for (int w = 0; w < 1_000; w++)
            {
                _ = HandfastBridge.ParseGuiSnapshotIfChangedEnvelope(unchangedEnvelopeUtf8);
            }

            ForceCleanGc();
            long allocBefore = GC.GetAllocatedBytesForCurrentThread();
            var sw = Stopwatch.StartNew();
            ulong sink = 0;
            for (int i = 0; i < iterations; i++)
            {
                GuiSnapshotIfChangedResult parsed = HandfastBridge.ParseGuiSnapshotIfChangedEnvelope(unchangedEnvelopeUtf8);
                sink += parsed.UptimeSecs;
            }
            sw.Stop();
            long allocDelta = GC.GetAllocatedBytesForCurrentThread() - allocBefore;
            double nsPerOp = (sw.Elapsed.TotalMilliseconds * 1_000_000.0) / iterations;
            double opsPerSec = iterations / sw.Elapsed.TotalSeconds;
            long bytesPerOp = allocDelta / iterations;

            Console.WriteLine(
                $"[BENCH 1B] GuiSnapshotIfChanged(unchanged) SourceGen span deserialize ({iterations:N0}x): {nsPerOp:F1} ns/op ({nsPerOp / 1000.0:F3} us/op) | {opsPerSec:N0} ops/s | {bytesPerOp:N0} B/op | total={sw.Elapsed.TotalMilliseconds:F2} ms, alloc={allocDelta / 1024.0:F1} KiB (sink={sink})");
        }

        // 2A. 10,000 AppController.ResolvePluginRows calls across 31 plugins (memoized hot path)
        {
            const int iterations = 10_000;
            for (int w = 0; w < 500; w++)
            {
                _ = AppController.ResolvePluginRows(richSnap, (w & 1) == 0 ? null : activePeerId);
            }

            ForceCleanGc();
            long allocBefore = GC.GetAllocatedBytesForCurrentThread();
            var sw = Stopwatch.StartNew();
            int sink = 0;
            for (int i = 0; i < iterations; i++)
            {
                string? scope = (i & 1) == 0 ? null : activePeerId;
                IReadOnlyList<ResolvedPluginRow> rows = AppController.ResolvePluginRows(richSnap, scope);
                sink += rows.Count;
            }
            sw.Stop();
            long allocDelta = GC.GetAllocatedBytesForCurrentThread() - allocBefore;
            double nsPerOp = (sw.Elapsed.TotalMilliseconds * 1_000_000.0) / iterations;
            double opsPerSec = iterations / sw.Elapsed.TotalSeconds;
            long bytesPerOp = allocDelta / iterations;

            Console.WriteLine(
                $"[BENCH 2A] AppController.ResolvePluginRows 31-plugin memoized ({iterations:N0}x): {nsPerOp:F2} ns/op ({nsPerOp / 1000.0:F4} us/op) | {opsPerSec:N0} ops/s | {bytesPerOp:N0} B/op | total={sw.Elapsed.TotalMilliseconds:F3} ms, alloc={allocDelta} B (sink={sink})");
        }

        // 2B. 10,000 AppController.ComputePluginRowsUncached calls across 31 plugins (cold zero-LINQ path)
        {
            const int iterations = 10_000;
            for (int w = 0; w < 500; w++)
            {
                _ = AppController.ComputePluginRowsUncached(richSnap, (w & 1) == 0 ? null : activePeerId);
            }

            ForceCleanGc();
            long allocBefore = GC.GetAllocatedBytesForCurrentThread();
            var sw = Stopwatch.StartNew();
            int sink = 0;
            for (int i = 0; i < iterations; i++)
            {
                string? scope = (i & 1) == 0 ? null : activePeerId;
                IReadOnlyList<ResolvedPluginRow> rows = AppController.ComputePluginRowsUncached(richSnap, scope);
                sink += rows.Count;
            }
            sw.Stop();
            long allocDelta = GC.GetAllocatedBytesForCurrentThread() - allocBefore;
            double usPerOp = (sw.Elapsed.TotalMilliseconds * 1000.0) / iterations;
            double opsPerSec = iterations / sw.Elapsed.TotalSeconds;
            long bytesPerOp = allocDelta / iterations;

            Console.WriteLine(
                $"[BENCH 2B] AppController.ComputePluginRowsUncached 31-plugin cold ({iterations:N0}x): {usPerOp:F3} us/op | {opsPerSec:N0} ops/s | {bytesPerOp:N0} B/op | total={sw.Elapsed.TotalMilliseconds:F2} ms, alloc={allocDelta / (1024.0 * 1024.0):F2} MiB (sink={sink})");
        }

        // 3. 50,000 TouchpadAccumulator pointer delta updates
        {
            const int iterations = 50_000;
            var pad = new TouchpadAccumulator();
            pad.BeginGesture();
            for (int w = 0; w < 1_000; w++)
            {
                _ = pad.AccumulateMove(0.45, -0.35, 1.5);
            }

            ForceCleanGc();
            long allocBefore = GC.GetAllocatedBytesForCurrentThread();
            var sw = Stopwatch.StartNew();
            int emitted = 0;
            for (int i = 0; i < iterations; i++)
            {
                double dx = ((i & 7) - 3) * 0.37;
                double dy = (((i >> 2) & 7) - 3) * 0.41;
                if (pad.AccumulateMove(dx, dy, 1.5) is (int mx, int my))
                {
                    emitted += mx ^ my;
                }
            }
            sw.Stop();
            pad.EndGesture();
            long allocDelta = GC.GetAllocatedBytesForCurrentThread() - allocBefore;
            double nsPerOp = (sw.Elapsed.TotalMilliseconds * 1_000_000.0) / iterations;
            double mopsPerSec = (iterations / sw.Elapsed.TotalSeconds) / 1_000_000.0;
            long bytesPerOp = allocDelta / iterations;

            Console.WriteLine(
                $"[BENCH 3]  TouchpadAccumulator.AccumulateMove ({iterations:N0}x): {nsPerOp:F2} ns/op | {mopsPerSec:F2} Mops/s | {bytesPerOp:N0} B/op | total={sw.Elapsed.TotalMilliseconds:F3} ms, alloc={allocDelta} B (sink={emitted})");
        }

        // 4A. 1,000 simulated AppController VISIBLE idle seconds (1,000s = ~16.7 min):
        //     - WindowVisible=true, Overview workspace
        //     - Poll timer fires 1x/sec using GuiSnapshotIfChanged (since_revision=42 -> changed=false)
        //     - Toast timer is STOPPED (0 ticks)
        //     - Event-driven tray Condvar wait wakes on its 30s timeout (1 wakeup every 30s = 33 wakeups / 1,000s)
        {
            const int idleSeconds = 1_000;

            var benchBackend = new BridgeSimulatingDaemonBackend(
                richEnvelopeUtf8,
                unchangedEnvelopeUtf8,
                emptyTrayWaitEnvelopeUtf8);
            var dispatcher = new ImmediateUiDispatcher();
            using var guard = CreateController(benchBackend, dispatcher, out AppController ctrl);

            int stateBroadcasts = 0;
            int uptimeBroadcasts = 0;
            ctrl.StateChanged += () => stateBroadcasts++;
            ctrl.UptimeChanged += () => uptimeBroadcasts++;

            await ctrl.InitializeAsync(cliMinimized: false);

            ManualUiTimer pollTimer = dispatcher.Timers[0];
            ManualUiTimer toastTimer = dispatcher.Timers[1];
            Assert(!toastTimer.IsRunning, "Benchmark invariant: toastTimer must be stopped at idle");

            for (int w = 0; w < 20; w++)
            {
                pollTimer.FireTick();
            }

            benchBackend.ResetCounters();
            stateBroadcasts = 0;
            uptimeBroadcasts = 0;

            ForceCleanGc();
            long allocBefore = GC.GetAllocatedBytesForCurrentThread();
            var sw = Stopwatch.StartNew();

            double pollAccumMs = 0;
            for (int sec = 1; sec <= idleSeconds; sec++)
            {
                benchBackend.AdvanceUptimeOnly();
                pollAccumMs += 1000.0;
                double intervalMs = Math.Max(250.0, pollTimer.Interval.TotalMilliseconds);
                while (pollAccumMs >= intervalMs)
                {
                    pollAccumMs -= intervalMs;
                    pollTimer.FireTick();
                    intervalMs = Math.Max(250.0, pollTimer.Interval.TotalMilliseconds);
                }
                for (int f = 0; f < 6; f++)
                {
                    toastTimer.FireTick();
                }
                if (sec % 30 == 0)
                {
                    benchBackend.Simulate30sTrayCondvarKeepalive();
                }
            }

            sw.Stop();
            long allocDelta = GC.GetAllocatedBytesForCurrentThread() - allocBefore;

            Console.WriteLine(
                $"[BENCH 4A] AppController VISIBLE idle steady-state ({idleSeconds:N0}s, adaptive {pollTimer.Interval.TotalMilliseconds:F0}ms): " +
                $"FFI calls={benchBackend.TotalFfiCalls:N0} (snapshots={benchBackend.SnapshotFfiCalls:N0}, tray_waits={benchBackend.TrayWaitFfiCalls:N0}, tray_updates={benchBackend.TrayUpdateFfiCalls:N0}, log_tails={benchBackend.LogTailFfiCalls:N0}) | " +
                $"UI StateChanged={stateBroadcasts:N0}, UptimeChanged={uptimeBroadcasts:N0} | total={sw.Elapsed.TotalMilliseconds:F2} ms | alloc={allocDelta:N0} B ({allocDelta / 1024.0:F1} KiB, {allocDelta / idleSeconds:N0} B/idle-sec)");
        }

        // 4B. 1,000 simulated AppController HIDDEN-IN-TRAY idle seconds (adaptive 3s -> 10s -> 15s hidden poll cadence):
        {
            const int idleSeconds = 1_000;

            var benchBackend = new BridgeSimulatingDaemonBackend(
                richEnvelopeUtf8,
                unchangedEnvelopeUtf8,
                emptyTrayWaitEnvelopeUtf8);
            var dispatcher = new ImmediateUiDispatcher();
            using var guard = CreateController(benchBackend, dispatcher, out AppController ctrl);

            int stateBroadcasts = 0;
            int uptimeBroadcasts = 0;
            ctrl.StateChanged += () => stateBroadcasts++;
            ctrl.UptimeChanged += () => uptimeBroadcasts++;

            await ctrl.InitializeAsync(cliMinimized: true);
            ManualUiTimer pollTimer = dispatcher.Timers[0];

            for (int w = 0; w < 10; w++)
            {
                pollTimer.FireTick();
            }

            benchBackend.ResetCounters();
            stateBroadcasts = 0;
            uptimeBroadcasts = 0;

            ForceCleanGc();
            long allocBefore = GC.GetAllocatedBytesForCurrentThread();
            var sw = Stopwatch.StartNew();

            double pollAccumMs = 0;
            for (int sec = 1; sec <= idleSeconds; sec++)
            {
                benchBackend.AdvanceUptimeOnly();
                pollAccumMs += 1000.0;
                double intervalMs = Math.Max(500.0, pollTimer.Interval.TotalMilliseconds);
                while (pollAccumMs >= intervalMs)
                {
                    pollAccumMs -= intervalMs;
                    pollTimer.FireTick();
                    intervalMs = Math.Max(500.0, pollTimer.Interval.TotalMilliseconds);
                }
                if (sec % 30 == 0)
                {
                    benchBackend.Simulate30sTrayCondvarKeepalive();
                }
            }

            sw.Stop();
            long allocDelta = GC.GetAllocatedBytesForCurrentThread() - allocBefore;

            Console.WriteLine(
                $"[BENCH 4B] AppController HIDDEN-TRAY idle steady-state ({idleSeconds:N0}s, adaptive {pollTimer.Interval.TotalMilliseconds:F0}ms): " +
                $"FFI calls={benchBackend.TotalFfiCalls:N0} (snapshots={benchBackend.SnapshotFfiCalls:N0}, tray_waits={benchBackend.TrayWaitFfiCalls:N0}, tray_updates={benchBackend.TrayUpdateFfiCalls:N0}, log_tails={benchBackend.LogTailFfiCalls:N0}) | " +
                $"UI StateChanged={stateBroadcasts:N0}, UptimeChanged={uptimeBroadcasts:N0} | total={sw.Elapsed.TotalMilliseconds:F2} ms | alloc={allocDelta:N0} B ({allocDelta / 1024.0:F1} KiB, {allocDelta / idleSeconds:N0} B/idle-sec)");
        }
    }
}
