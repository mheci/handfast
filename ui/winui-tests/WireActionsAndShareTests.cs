using Handfast.WinUI.Controls;
using Handfast.WinUI.Interop;
using Handfast.WinUI.State;
using Microsoft.UI.Xaml;
using System.Diagnostics;
using System.Text;
using System.Text.Json;
using static Handfast.WinUI.Tests.TestAssert;

namespace Handfast.WinUI.Tests;

internal static class WireActionsAndShareTests
{
    // -----------------------------------------------------------------------
    // 22. Notification & SMS PluginAction Wire Payloads
    // -----------------------------------------------------------------------
    internal static async Task TestNotificationAndSmsWirePayloadsAsync()
    {
        var backend = new InMemoryDaemonBackend
        {
            SnapshotResult = RunningSnapshotWithPeers(("peer_msg", "Phone", true, false)),
        };
        var dispatcher = new ImmediateUiDispatcher();
        using var guard = CreateController(backend, dispatcher, out AppController ctrl);
        await ctrl.InitializeAsync(cliMinimized: false);

        await ctrl.ExecutePluginActionAsync("peer_msg", PluginActions.NotificationRequestActive(), refreshAfter: false);
        await ctrl.ExecutePluginActionAsync("peer_msg", PluginActions.NotificationDismiss("n-42"), refreshAfter: false);
        await ctrl.ExecutePluginActionAsync("peer_msg", PluginActions.NotificationReply("rep-9", "On my way!"), refreshAfter: false);
        await ctrl.ExecutePluginActionAsync("peer_msg", PluginActions.NotificationAction("n-42", "Archive"), refreshAfter: false);
        await ctrl.ExecutePluginActionAsync("peer_msg", PluginActions.SmsRequestConversations(), refreshAfter: false);
        await ctrl.ExecutePluginActionAsync("peer_msg", PluginActions.SmsRequestConversation(101, 1700000, 50), refreshAfter: false);
        await ctrl.ExecutePluginActionAsync("peer_msg", PluginActions.SmsSend(["+15550100"], "Hello", 2), refreshAfter: false);
        await ctrl.ExecutePluginActionAsync("peer_msg", PluginActions.SmsRequestAttachment(7, "img_07.jpg"), refreshAfter: false);

        AssertEqual(8, backend.DispatchedActions.Count, "8 messaging/notification actions dispatched");
        AssertEqual("\"NotificationRequestActive\"", backend.DispatchedActions[0].ActionJson, "Unit enum string wire format");
        Assert(backend.DispatchedActions[2].ActionJson.Contains("\"request_reply_id\":\"rep-9\"", StringComparison.Ordinal), "Reply wire field");
        Assert(backend.DispatchedActions[6].ActionJson.Contains("\"message_body\":\"Hello\"", StringComparison.Ordinal), "SmsSend wire field");
        Assert(backend.DispatchedActions[7].ActionJson.Contains("\"unique_identifier\":\"img_07.jpg\"", StringComparison.Ordinal), "SmsAttachment wire field");
    }

    // -----------------------------------------------------------------------
    // 23. MPRIS Media, RemoteVolume & RemoteCommand Wire Payloads
    // -----------------------------------------------------------------------
    internal static async Task TestMprisVolumeAndCommandWirePayloadsAsync()
    {
        var backend = new InMemoryDaemonBackend
        {
            SnapshotResult = RunningSnapshotWithPeers(("peer_media", "Phone", true, false)),
        };
        var dispatcher = new ImmediateUiDispatcher();
        using var guard = CreateController(backend, dispatcher, out AppController ctrl);
        await ctrl.InitializeAsync(cliMinimized: false);

        await ctrl.ExecutePluginActionAsync("peer_media", PluginActions.MprisListPlayers(), refreshAfter: false);
        await ctrl.ExecutePluginActionAsync("peer_media", PluginActions.MprisRequestNowPlaying("Spotify"), refreshAfter: false);
        await ctrl.ExecutePluginActionAsync("peer_media", PluginActions.MprisControl("Spotify", "PlayPause"), refreshAfter: false);
        await ctrl.ExecutePluginActionAsync("peer_media", PluginActions.MprisSetVolume("Spotify", 80), refreshAfter: false);
        await ctrl.ExecutePluginActionAsync("peer_media", PluginActions.MprisSeek("Spotify", 15_000), refreshAfter: false);
        await ctrl.ExecutePluginActionAsync("peer_media", PluginActions.RemoteVolumeRequestSinks(), refreshAfter: false);
        await ctrl.ExecutePluginActionAsync("peer_media", PluginActions.RemoteVolumeSet("speaker", 55), refreshAfter: false);
        await ctrl.ExecutePluginActionAsync("peer_media", PluginActions.RemoteVolumeMute("speaker", true), refreshAfter: false);
        await ctrl.ExecutePluginActionAsync("peer_media", PluginActions.RemoteCommandsList(), refreshAfter: false);
        await ctrl.ExecutePluginActionAsync("peer_media", PluginActions.RemoteCommandRun("lock_screen"), refreshAfter: false);
        await ctrl.ExecutePluginActionAsync("peer_media", PluginActions.SftpStartBrowsing(), refreshAfter: false);
        await ctrl.ExecutePluginActionAsync("peer_media", PluginActions.ContactsSync(), refreshAfter: false);

        AssertEqual(12, backend.DispatchedActions.Count, "12 media/volume/command/sftp/contacts actions dispatched");
        Assert(backend.DispatchedActions[2].ActionJson.Contains("\"action\":\"PlayPause\"", StringComparison.Ordinal), "MprisControl action");
        Assert(backend.DispatchedActions[4].ActionJson.Contains("\"offset_ms\":15000", StringComparison.Ordinal), "MprisSeek offset_ms");
        Assert(backend.DispatchedActions[7].ActionJson.Contains("\"muted\":true", StringComparison.Ordinal), "RemoteVolumeMute muted");
        Assert(backend.DispatchedActions[9].ActionJson.Contains("\"key\":\"lock_screen\"", StringComparison.Ordinal), "RemoteCommandRun key");
    }

    // -----------------------------------------------------------------------
    // 24. Realtime Trackpad Pump Coalescing/Clamping & Remote Click/Key/Lock
    // -----------------------------------------------------------------------
    internal static async Task TestRealtimeInputPumpAndRemoteActionsAsync()
    {
        var backend = new InMemoryDaemonBackend
        {
            SnapshotResult = RunningSnapshotWithPeers(("peer_input", "Phone", true, false)),
        };
        var dispatcher = new ImmediateUiDispatcher();
        using var guard = CreateController(backend, dispatcher, out AppController ctrl);
        await ctrl.InitializeAsync(cliMinimized: false);

        // Zero-delta moves are dropped; non-zero pointer, scroll, and clamped presenter moves dispatch via SendRealtimePointer
        ctrl.EnqueuePointerMove("peer_input", 0, 0);
        ctrl.EnqueuePointerMove("peer_input", 14, -7);
        ctrl.EnqueueScrollMove("peer_input", 0, 3);
        ctrl.EnqueuePresenterMove("peer_input", 1800, -2400);

        for (int wait = 0; wait < 100; wait++)
        {
            int count;
            lock (backend.DispatchedActions)
            {
                count = backend.DispatchedActions.Count;
            }
            if (count >= 3)
            {
                break;
            }
            await Task.Delay(5);
        }

        List<(string DeviceId, string ActionJson)> snapActions;
        lock (backend.DispatchedActions)
        {
            snapActions = [.. backend.DispatchedActions];
        }

        Assert(snapActions.Any(a => a.ActionJson == "{\"RemoteMove\":{\"dx\":14,\"dy\":-7}}"), "Direct UTF-8 RemoteMove format");
        Assert(snapActions.Any(a => a.ActionJson == "{\"RemoteScroll\":{\"dx\":0,\"dy\":3}}"), "Direct UTF-8 RemoteScroll format");
        Assert(snapActions.Any(a => a.ActionJson == "{\"PresenterPointer\":{\"dx_milli\":1000,\"dy_milli\":-1000}}"), "PresenterPointer clamped to [-1000..1000]");

        await ctrl.ExecutePluginActionAsync("peer_input", PluginActions.RemoteClick(RemoteClickButton.Right), refreshAfter: false);
        await ctrl.ExecutePluginActionAsync("peer_input", PluginActions.RemoteKeyPress("c", null, ctrl: true), refreshAfter: false);
        await ctrl.ExecutePluginActionAsync("peer_input", PluginActions.RemoteLock(true), refreshAfter: false);
        await ctrl.ExecutePluginActionAsync("peer_input", PluginActions.PresenterStop(), refreshAfter: false);

        lock (backend.DispatchedActions)
        {
            Assert(backend.DispatchedActions.Any(a => a.ActionJson.Contains("\"button\":\"Right\"", StringComparison.Ordinal)), "RemoteClick Right");
            Assert(backend.DispatchedActions.Any(a => a.ActionJson.Contains("\"ctrl\":true", StringComparison.Ordinal)), "RemoteKeyPress Ctrl+C");
            Assert(backend.DispatchedActions.Any(a => a.ActionJson.Contains("\"lock\":true", StringComparison.Ordinal)), "RemoteLock true");
        }
    }

    // -----------------------------------------------------------------------
    // 25. File Share Outbound Counter, Bounded 50-Item Ring & Error Recording
    // -----------------------------------------------------------------------
    internal static async Task TestFileShareHistoryRingAndErrorsAsync()
    {
        var backend = new InMemoryDaemonBackend
        {
            NextShareBytes = 1048576,
            SnapshotResult = RunningSnapshotWithPeers(("peer_share", "Phone", true, false)),
        };
        var dispatcher = new ImmediateUiDispatcher();
        using var guard = CreateController(backend, dispatcher, out AppController ctrl);
        await ctrl.InitializeAsync(cliMinimized: false);

        // Stream 55 files -> TransferHistory MUST cap at MaxTransferHistory (50)
        var batch = Enumerable.Range(1, 55).Select(i => $@"C:\Temp\doc_{i:D2}.pdf").ToList();
        await ctrl.ShareFilesAsync("peer_share", batch);

        AssertEqual(0, ctrl.ActiveOutboundShares, "ActiveOutboundShares returns to 0 after batch");
        AssertEqual(50, ctrl.TransferHistory.Count, "TransferHistory bounded at 50 entries");
        AssertEqual("doc_06.pdf", ctrl.TransferHistory[0].FileName, "Oldest 5 entries evicted FIFO");
        AssertEqual("doc_55.pdf", ctrl.TransferHistory[^1].FileName, "Newest entry retained");
        Assert(ctrl.TransferHistory[^1].Succeeded, "Succeeded flag true on clean share");

        // Error during share records failed TransferHistoryEntry without crashing batch
        backend.ShareFileException = new HandfastBridgeException("TLS stream reset by peer");
        await ctrl.ShareFilesAsync("peer_share", [@"C:\Temp\broken.bin"]);
        Assert(!ctrl.TransferHistory[^1].Succeeded, "Failed share recorded with Succeeded == false");
        AssertEqual("TLS stream reset by peer", ctrl.TransferHistory[^1].ErrorMessage, "Error message captured");

        ctrl.ClearTransferHistory();
        AssertEqual(0, ctrl.TransferHistory.Count, "ClearTransferHistory empties list");
    }

    // -----------------------------------------------------------------------
    // 31. PluginActionPayload Zero-DOM UTF-8 Wire Shapes Across All 34 Variants
    // -----------------------------------------------------------------------
    internal static void TestPluginActionPayloadAll34Variants()
    {
        PluginActionPayload[] samples =
        [
            PluginActions.Ping(null),
            PluginActions.Ping("hello"),
            PluginActions.FindMyPhone(),
            PluginActions.ShareText("snippet"),
            PluginActions.ShareUrl("https://example.org"),
            PluginActions.MprisListPlayers(),
            PluginActions.MprisRequestNowPlaying("Spotify"),
            PluginActions.MprisControl("Spotify", "PlayPause"),
            PluginActions.MprisSetVolume("Spotify", 70),
            PluginActions.MprisSeek("Spotify", -10_000),
            PluginActions.MprisSetPosition("Spotify", 128_500),
            PluginActions.MprisSetLoopStatus("Spotify", "Track"),
            PluginActions.MprisSetShuffle("Spotify", true),
            PluginActions.RemoteCommandRun("lock"),
            PluginActions.RemoteCommandsList(),
            PluginActions.RemoteVolumeRequestSinks(),
            PluginActions.RemoteVolumeSet("speaker", 45),
            PluginActions.RemoteVolumeMute("speaker", false),
            PluginActions.SmsRequestConversations(),
            PluginActions.SmsRequestConversation(42, null, 50),
            PluginActions.SmsSend(["+15550101", "+15550102"], "Group msg", null),
            PluginActions.SmsRequestAttachment(3, "att.png"),
            PluginActions.SftpStartBrowsing(),
            PluginActions.NotificationDismiss("n-1"),
            PluginActions.NotificationReply("r-1", "On my way"),
            PluginActions.NotificationAction("n-1", "Archive"),
            PluginActions.NotificationRequestActive(),
            PluginActions.ContactsSync(),
            PluginActions.RemoteMove(5, -3),
            PluginActions.RemoteClick(RemoteClickButton.Double),
            PluginActions.RemoteScroll(0, -2),
            PluginActions.RemoteKeyPress("v", 12, shift: true, ctrl: true, alt: false, superKey: true),
            PluginActions.RemoteLock(false),
            PluginActions.PresenterPointer(250, -500),
            PluginActions.PresenterStop(),
        ];

        AssertEqual(35, samples.Length, "35 representative samples covering all 34 PluginActionKind values");
        foreach (PluginActionPayload p in samples)
        {
            string json = p.ToJsonString();
            using JsonDocument doc = JsonDocument.Parse(json);
            Assert(doc.RootElement.ValueKind is JsonValueKind.Object or JsonValueKind.String, $"Valid JSON for {p.Kind}");
        }

        AssertEqual("{\"Ping\":{\"message\":null}}", samples[0].ToJsonString(), "Ping(null) exact serde JSON");
        AssertEqual("{\"MprisSetPosition\":{\"player\":\"Spotify\",\"position_ms\":128500}}", samples[10].ToJsonString(), "MprisSetPosition exact serde JSON");
        AssertEqual("{\"MprisSetLoopStatus\":{\"player\":\"Spotify\",\"loop_status\":\"Track\"}}", samples[11].ToJsonString(), "MprisSetLoopStatus exact serde JSON");
        AssertEqual("{\"MprisSetShuffle\":{\"player\":\"Spotify\",\"shuffle\":true}}", samples[12].ToJsonString(), "MprisSetShuffle exact serde JSON");
    }

    // -----------------------------------------------------------------------
    // 32. MPRIS SetPosition, SetLoopStatus, SetShuffle & Loop Cycling
    // -----------------------------------------------------------------------
    internal static async Task TestMprisExtendedPositionLoopShuffleAsync()
    {
        AssertEqual("Playlist", FormattingHelpers.NextLoopStatusCycle(null), "null -> Playlist");
        AssertEqual("Playlist", FormattingHelpers.NextLoopStatusCycle("None"), "None -> Playlist");
        AssertEqual("Track", FormattingHelpers.NextLoopStatusCycle("Playlist"), "Playlist -> Track");
        AssertEqual("None", FormattingHelpers.NextLoopStatusCycle("Track"), "Track -> None");
        AssertEqual("Loop: Off", FormattingHelpers.LoopStatusLabel("None"), "Loop Off label");
        AssertEqual("Loop: All", FormattingHelpers.LoopStatusLabel("Playlist"), "Loop All label");
        AssertEqual("Loop: One", FormattingHelpers.LoopStatusLabel("Track"), "Loop One label");

        byte[] playerSnapUtf8 = Encoding.UTF8.GetBytes(
            "{\"ok\":true,\"data\":{\"daemon_state\":\"running\",\"error\":null,\"legacy_fallback\":false,\"snapshot\":{\"revision\":5,\"status\":{\"version\":\"0.3.0\",\"pid\":1,\"uptime_secs\":90,\"identity\":{\"device_id\":\"d1\",\"device_name\":\"Host\",\"device_type\":\"desktop\",\"fingerprint\":\"fp\",\"tcp_port\":1716},\"incoming_dir\":\"C:\\\\In\",\"connected\":[],\"paired\":[],\"pending_pairings\":[],\"transfers\":[],\"truncated\":false},\"telemetry\":[[\"p1\",{\"battery\":null,\"connectivity\":null,\"players\":[{\"player\":\"VLC\",\"title\":\"Song\",\"artist\":\"Band\",\"album\":\"LP\",\"is_playing\":true,\"pos_ms\":42000,\"length_ms\":180000,\"volume\":85,\"can_play\":true,\"can_pause\":true,\"can_go_next\":true,\"can_go_previous\":true,\"can_seek\":true,\"loop_status\":\"Track\",\"shuffle\":true}],\"sinks\":[],\"commands\":[],\"notifications\":[],\"sms\":{\"conversations\":[],\"messages\":[]},\"contacts\":{\"total_reported\":0,\"contacts\":[]},\"sftp\":{\"running\":false},\"peer_locked\":null,\"remote_keyboard_ready\":false,\"input_share_granted\":false,\"plugins\":[]}]],\"roster_plugins\":[],\"global_plugin_overrides\":[],\"device_plugin_overrides\":[],\"config\":{\"run_commands\":[],\"send_notifications_apps\":[],\"mmtelephony_enabled\":false,\"config_file\":\"\",\"log_file\":\"\"}}}}");
        GuiSnapshotResult parsed = HandfastBridge.ParseGuiSnapshotEnvelope(playerSnapUtf8);
        RemotePlayerTelemetry vlc = parsed.Snapshot!.TelemetryFor("p1")!.Players[0];
        AssertEqual("Track", vlc.LoopStatus, "Deserialized loop_status");
        AssertEqual(true, vlc.Shuffle, "Deserialized shuffle");

        var backend = new InMemoryDaemonBackend
        {
            SnapshotResult = RunningSnapshotWithPeers(("p1", "Phone", true, false)),
        };
        var dispatcher = new ImmediateUiDispatcher();
        using var guard = CreateController(backend, dispatcher, out AppController ctrl);
        await ctrl.InitializeAsync(cliMinimized: false);

        await ctrl.ExecutePluginActionAsync("p1", PluginActions.MprisSetPosition("VLC", 95_000), refreshAfter: false);
        await ctrl.ExecutePluginActionAsync("p1", PluginActions.MprisSetLoopStatus("VLC", "Playlist"), refreshAfter: false);
        await ctrl.ExecutePluginActionAsync("p1", PluginActions.MprisSetShuffle("VLC", false), refreshAfter: false);

        AssertEqual(3, backend.DispatchedActions.Count, "3 extended MPRIS actions dispatched");
        Assert(backend.DispatchedActions[0].ActionJson.Contains("\"position_ms\":95000", StringComparison.Ordinal), "position_ms dispatched");
        Assert(backend.DispatchedActions[1].ActionJson.Contains("\"loop_status\":\"Playlist\"", StringComparison.Ordinal), "loop_status dispatched");
        Assert(backend.DispatchedActions[2].ActionJson.Contains("\"shuffle\":false", StringComparison.Ordinal), "shuffle dispatched");
    }

    // -----------------------------------------------------------------------
    // 33. CancelActiveTransferAsync & Enriched TransferSummary Deserialization
    // -----------------------------------------------------------------------
    internal static async Task TestCancelTransferAndEnrichedSummaryAsync()
    {
        byte[] snapUtf8 = Encoding.UTF8.GetBytes(
            "{\"ok\":true,\"data\":{\"daemon_state\":\"running\",\"error\":null,\"legacy_fallback\":false,\"snapshot\":{\"revision\":9,\"status\":{\"version\":\"0.3.0\",\"pid\":1,\"uptime_secs\":120,\"identity\":{\"device_id\":\"d1\",\"device_name\":\"Host\",\"device_type\":\"desktop\",\"fingerprint\":\"fp\",\"tcp_port\":1716},\"incoming_dir\":\"C:\\\\In\",\"connected\":[],\"paired\":[],\"pending_pairings\":[],\"transfers\":[{\"device_id\":\"p1\",\"transfer_id\":77,\"bytes\":1024,\"total\":4096,\"filename\":\"archive.tar.zst\",\"direction\":\"inbound\"}],\"truncated\":false},\"telemetry\":[],\"roster_plugins\":[],\"global_plugin_overrides\":[],\"device_plugin_overrides\":[],\"config\":{\"run_commands\":[],\"send_notifications_apps\":[],\"mmtelephony_enabled\":false,\"config_file\":\"\",\"log_file\":\"\"}}}}");
        GuiSnapshotResult parsed = HandfastBridge.ParseGuiSnapshotEnvelope(snapUtf8);
        TransferSummary tr = parsed.Snapshot!.Status.Transfers[0];
        AssertEqual(77UL, tr.TransferId, "TransferId deserialized");
        AssertEqual("archive.tar.zst", tr.Filename, "Filename deserialized");
        AssertEqual("inbound", tr.Direction, "Direction deserialized");

        var backend = new InMemoryDaemonBackend
        {
            SnapshotResult = parsed,
        };
        var dispatcher = new ImmediateUiDispatcher();
        using var guard = CreateController(backend, dispatcher, out AppController ctrl);
        await ctrl.InitializeAsync(cliMinimized: false);

        await ctrl.CancelActiveTransferAsync("p1", 77UL, "archive.tar.zst");
        AssertEqual(1, backend.CancelledTransfers.Count, "1 CancelTransferAsync call recorded");
        AssertEqual(("p1", 77UL), backend.CancelledTransfers[0], "Exact (device_id, transfer_id) cancelled");
    }

    // -----------------------------------------------------------------------
    // 34. Multi-File ShareFilesAsync Mid-Batch Cancellation
    // -----------------------------------------------------------------------
    internal static async Task TestShareBatchMidStreamCancellationAsync()
    {
        var secondFileStarted = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var backend = new InMemoryDaemonBackend
        {
            SnapshotResult = RunningSnapshotWithPeers(("peer_cancel", "Phone", true, false)),
        };

        int callIndex = 0;
        backend.ShareFileHook = async (_, _, ct) =>
        {
            int idx = Interlocked.Increment(ref callIndex);
            if (idx == 1)
            {
                return 2048UL;
            }
            secondFileStarted.TrySetResult();
            await Task.Delay(5_000, ct);
            return 2048UL;
        };

        var dispatcher = new ImmediateUiDispatcher();
        using var guard = CreateController(backend, dispatcher, out AppController ctrl);
        await ctrl.InitializeAsync(cliMinimized: false);

        Task shareTask = ctrl.ShareFilesAsync("peer_cancel", [@"C:\Temp\f1.bin", @"C:\Temp\f2.bin", @"C:\Temp\f3.bin", @"C:\Temp\f4.bin"]);
        await secondFileStarted.Task;

        Assert(ctrl.CanCancelShareBatch, "CanCancelShareBatch is true while batch is active");
        ctrl.CancelRemainingShareBatch();
        await shareTask;

        AssertEqual(0, ctrl.ActiveOutboundShares, "ActiveOutboundShares returns cleanly to 0 after mid-batch cancellation");
        Assert(!ctrl.CanCancelShareBatch, "CanCancelShareBatch resets to false after batch ends");
        AssertEqual(2, backend.SharedFiles.Count, "Files 3 and 4 skipped completely after mid-batch cancel");
        AssertEqual(2, ctrl.TransferHistory.Count, "2 history entries recorded (1 sent, 1 cancelled)");
        Assert(ctrl.TransferHistory[0].Succeeded, "First file recorded as succeeded");
        Assert(!ctrl.TransferHistory[1].Succeeded, "Cancelled in-flight second file recorded as failed/cancelled");
        AssertEqual("Cancelled by user", ctrl.TransferHistory[1].ErrorMessage, "Cancellation reason recorded");
    }

}
