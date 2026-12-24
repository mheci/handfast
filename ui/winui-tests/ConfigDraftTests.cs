using Handfast.WinUI.Controls;
using Handfast.WinUI.Interop;
using Handfast.WinUI.State;
using Microsoft.UI.Xaml;
using System.Diagnostics;
using System.Text;
using System.Text.Json;
using static Handfast.WinUI.Tests.TestAssert;

namespace Handfast.WinUI.Tests;

internal static class ConfigDraftTests
{
    // -----------------------------------------------------------------------
    // 2. Dirty-Latched ConfigDraft Error Survival Across Polls
    // -----------------------------------------------------------------------
    internal static async Task TestDirtyConfigDraftSurvivalAsync()
    {
        var backend = new InMemoryDaemonBackend();
        var dispatcher = new ImmediateUiDispatcher();
        using var guard = CreateController(backend, dispatcher, out AppController ctrl);

        backend.SnapshotResult = new GuiSnapshotResult
        {
            DaemonState = "running",
            Snapshot = new GuiSnapshot
            {
                Config = new DaemonConfigSnapshot
                {
                    ConfiguredDeviceName = "OriginalHost",
                    ConfiguredIncomingDir = @"C:\Downloads",
                },
            },
        };

        await ctrl.InitializeAsync(cliMinimized: false);
        Assert(ctrl.Draft.Loaded && !ctrl.Draft.Dirty, "Initial clean draft loaded");
        AssertEqual("OriginalHost", ctrl.Draft.DeviceName, "Initial DeviceName");

        // User edits form and picks an executable with spaces (display name left blank initially)
        ctrl.Draft.DeviceName = "EditedStudioHost";
        ctrl.Draft.IncomingDir = "relative/invalid/path";
        ctrl.Draft.ApplyPickedExecutable(@"C:\Program Files\Tools\LockDesktop.exe");
        AssertEqual("\"C:\\Program Files\\Tools\\LockDesktop.exe\"", ctrl.Draft.NewCmdCommand, "Quoted executable path");
        AssertEqual("lockdesktop", ctrl.Draft.NewCmdKey, "Auto-filled command key");
        AssertEqual("LockDesktop", ctrl.Draft.NewCmdName, "Auto-filled display name");

        // Also verify optional display name fallback to key when blank
        ctrl.Draft.NewCmdName = "   ";
        Assert(ctrl.Draft.TryAddNewRunCommand(), "Should add command with optional display name");
        AssertEqual("lockdesktop", ctrl.Draft.RunCommands[0].Name, "Blank display name defaults to key");

        // Simulate SaveConfig validation failure on daemon
        backend.SaveConfigException = new HandfastBridgeException("incoming_dir must be an existing absolute path");
        await ctrl.SaveDaemonConfigAsync();

        Assert(ctrl.Draft.Dirty, "Draft.Dirty MUST remain latched true after SaveConfig failure");
        Assert(ctrl.Toasts.Any(t => t.Severity == ToastSeverity.Error), "Validation failure should push error toast");

        // Multiple 1s background snapshot polls arrive — user's unsaved edits must NOT be overwritten!
        await ctrl.RefreshSnapshotAsync();
        dispatcher.Timers[0].FireTick();
        AssertEqual("EditedStudioHost", ctrl.Draft.DeviceName, "Unsaved DeviceName preserved across polls");
        AssertEqual(1, ctrl.Draft.RunCommands.Count, "Unsaved RunCommand preserved across polls");

        // User fixes path and saves successfully
        ctrl.Draft.IncomingDir = @"C:\ValidIncoming";
        backend.SaveConfigException = null;
        backend.SaveConfigRequiresRestart = true;
        await ctrl.SaveDaemonConfigAsync();

        Assert(!ctrl.Draft.Dirty, "Draft.Dirty clears after successful SaveConfig");
        Assert(ctrl.RestartRequired, "RestartRequired latches when daemon signals restart_required");
        AssertEqual(1, backend.SavedConfigs.Count, "SavedConfigs count");
        AssertEqual("EditedStudioHost", backend.SavedConfigs[0].DeviceName, "Saved DeviceName");
    }

    // -----------------------------------------------------------------------
    // 18. ConfigDraft Structural Equality Skips Redundant Allocations
    // -----------------------------------------------------------------------
    internal static void TestConfigDraftStructuralEquality()
    {
        var draft = new ConfigDraft();
        var cfg1 = new DaemonConfigSnapshot
        {
            ConfiguredDeviceName = "STUDIO-PC",
            ConfiguredIncomingDir = @"C:\Incoming",
            RunCommands = [new RunCommandEntry { Key = "k1", Name = "Cmd 1", Command = "cmd.exe" }],
            SendNotificationsApps = ["Slack", "Teams"],
        };
        var cfg1Clone = new DaemonConfigSnapshot
        {
            ConfiguredDeviceName = "STUDIO-PC",
            ConfiguredIncomingDir = @"C:\Incoming",
            RunCommands = [new RunCommandEntry { Key = "k1", Name = "Cmd 1", Command = "cmd.exe" }],
            SendNotificationsApps = ["Slack", "Teams"],
        };

        draft.SyncIfClean(cfg1);
        EditableRunCommand originalRowRef = draft.RunCommands[0];

        // Syncing an identical config clone when clean MUST preserve existing EditableRunCommand instances
        draft.SyncIfClean(cfg1Clone);
        Assert(ReferenceEquals(originalRowRef, draft.RunCommands[0]), "Unchanged config skips RunCommands rebuild");

        // Changing a command updates clean draft
        var cfg2 = cfg1Clone with
        {
            RunCommands = [new RunCommandEntry { Key = "k1", Name = "Cmd 1 Updated", Command = "pwsh.exe" }],
        };
        draft.SyncIfClean(cfg2);
        AssertEqual("pwsh.exe", draft.RunCommands[0].Command, "Changed config reloads clean draft");
    }

    // -----------------------------------------------------------------------
    // 19. ConfigDraft Notification App Deduplication & Command Normalization
    // -----------------------------------------------------------------------
    internal static void TestConfigDraftAppsAndCommandNormalization()
    {
        var draft = new ConfigDraft();
        draft.NewNotifApp = "  Firefox  ";
        Assert(draft.TryAddNotificationApp(), "Adds trimmed notification app");
        Assert(draft.Dirty, "Adding app marks draft dirty");

        draft.Dirty = false;
        draft.NewNotifApp = "firefox";
        Assert(!draft.TryAddNotificationApp(), "Rejects case-insensitive duplicate app");
        AssertEqual(1, draft.SendNotificationsApps.Count, "Duplicate not added");
        Assert(!draft.Dirty, "Rejected duplicate does not mark clean draft dirty");

        // Blank or incomplete run command rows are filtered out in ToSaveRequest
        draft.RunCommands.Add(new EditableRunCommand { Key = "  ", Name = "Bad", Command = "calc.exe" });
        draft.RunCommands.Add(new EditableRunCommand { Key = "calc", Name = "  ", Command = " calc.exe " });
        SaveConfigRequest req = draft.ToSaveRequest();
        AssertEqual(1, req.RunCommands.Count, "Blank-key command filtered");
        AssertEqual("calc", req.RunCommands[0].Name, "Blank command name falls back to key");
        AssertEqual("calc.exe", req.RunCommands[0].Command, "Command trimmed");
    }

}
