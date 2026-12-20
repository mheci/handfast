using Handfast.WinUI.Interop;
using Handfast.WinUI.State;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Windows.Graphics;

namespace Handfast.WinUI;

/// <summary>
/// Automated UI-thread smoke verifier invoked via <c>Handfast.WinUI.exe --smoke-views</c>.
/// Exercises real WinUI 3 <c>.xbf</c> XAML parsing, <c>InitializeComponent()</c>, style/template
/// application, sub-tab switching, <c>AdvancedMode</c> toggling, Dark/Light theme transitions,
/// and narrow/wide responsive layout passes across <see cref="MainWindow"/> and all 8 pages.
/// </summary>
internal static class SmokeViewsRunner
{
    public static InMemoryDaemonBackend CreateRichSmokeBackend(string dataDir) =>
        new(dataDir)
        {
            TraySupported = false,
            StoredPrefs = new GuiPrefs
            {
                Theme = "dark",
                CloseToTray = false,
                AdvancedMode = false,
            },
            ServiceStatus = new ServiceStatusInfo
            {
                Installed = true,
                Running = true,
                Pid = 4242,
                UptimeSecs = 3600,
                Summary = "Task registered",
                FirewallOk = false,
                FirewallCommands = "netsh advfirewall firewall add rule name=\"Handfast\" dir=in action=allow",
            },
            UpdateCheck = new UpdateCheckInfo
            {
                Current = "0.3.0",
                Latest = "0.3.1",
                Asset = "handfast-0.3.1-x64.msi",
                UpdateAvailable = true,
                Summary = "Update available",
            },
            DoctorResult = new DoctorReport
            {
                Healthy = true,
                Summary = "All daemon checks healthy",
                StoreStats = new DoctorStoreStats
                {
                    DeviceCount = 3,
                    PairedCount = 1,
                    PluginOverrideCount = 1,
                    SettingCount = 2,
                    FileBytes = 65_536,
                    HasIdentity = true,
                },
                Checks =
                [
                    new DoctorCheckItem { Name = "daemon_ipc", Ok = true, Detail = "Local named pipe reachable" },
                    new DoctorCheckItem { Name = "firewall", Ok = false, Detail = "UDP 1716 rule missing" },
                ],
            },
            LogTail = new LogTailSnapshot
            {
                FileSize = 2048,
                Truncated = false,
                Path = Path.Combine(dataDir, "handfast.log"),
                Entries =
                [
                    new LogEntry { Timestamp = "12:00:00", Level = "INFO", Target = "handfast::daemon", Message = "Listening on 1716", Raw = "12:00:00 INFO handfast::daemon: Listening on 1716" },
                    new LogEntry { Timestamp = "12:00:01", Level = "WARN", Target = "handfast::net", Message = "Retry discovery", Raw = "12:00:01 WARN handfast::net: Retry discovery" },
                    new LogEntry { Timestamp = "12:00:02", Level = "ERROR", Target = "handfast::plugin", Message = "Sample error line", Raw = "12:00:02 ERROR handfast::plugin: Sample error line" },
                ],
            },
            SftpSecretsByDevice =
            {
                ["a1b2c3d4e5f60718293a4b5c6d7e8f90"] = new SftpCredentials
                {
                    Host = "192.168.1.42",
                    Port = 1739,
                    User = "kdeconnect",
                    Password = "smoke-ephemeral-secret",
                    Paths = [new Pair<string, string>("Internal Storage", "/storage/emulated/0")],
                },
            },
        };

    private static GuiSnapshotResult BuildPopulatedSnapshot()
    {
        const string peerId = "a1b2c3d4e5f60718293a4b5c6d7e8f90";
        var plugins = new List<PluginSlotStatus>
        {
            new()
            {
                Name = "share",
                Summary = "Receive and send files, clipboard text, and URLs",
                Enabled = true,
                Healthy = true,
                DesktopSupported = true,
                Requirement = "files",
                Incoming = ["kdeconnect.share.request"],
                Outgoing = ["kdeconnect.share.request"],
            },
            new()
            {
                Name = "ping",
                Summary = "Send and receive diagnostic pings",
                Enabled = true,
                Healthy = true,
                DesktopSupported = true,
                Requirement = "none",
                Incoming = ["kdeconnect.ping"],
                Outgoing = ["kdeconnect.ping"],
            },
            new()
            {
                Name = "mmtelephony",
                Summary = "Forward ModemManager calls and SMS on Linux",
                Enabled = false,
                Healthy = true,
                DesktopSupported = false,
                Requirement = "telephony",
            },
            new()
            {
                Name = "contacts",
                Summary = "Synchronize vCard contacts",
                Enabled = true,
                Healthy = false,
                DesktopSupported = true,
                Requirement = "contacts",
                FailureReason = "Configured contacts directory does not exist.",
            },
        };

        var tel = new DeviceTelemetry
        {
            Battery = new BatteryTelemetry { Charge = 78, Charging = true },
            Connectivity = new ConnectivityTelemetry
            {
                Subscriptions =
                [
                    new SignalSubscription { SlotId = "1", NetworkType = "5G", SignalStrength = 4 },
                ],
            },
            Players =
            [
                new RemotePlayerTelemetry
                {
                    Player = "Spotify",
                    Title = "Midnight City",
                    Artist = "M83",
                    Album = "Hurry Up, We're Dreaming",
                    IsPlaying = true,
                    PosMs = 64_000,
                    LengthMs = 243_000,
                    Volume = 75,
                    CanPlay = true,
                    CanPause = true,
                    CanGoNext = true,
                    CanGoPrevious = true,
                    CanSeek = true,
                    LoopStatus = "Playlist",
                    Shuffle = true,
                },
            ],
            Sinks =
            [
                new RemoteSinkTelemetry
                {
                    Name = "speaker",
                    Description = "Phone Speaker",
                    Volume = 60,
                    MaxVolume = 100,
                    Muted = false,
                    Enabled = true,
                },
            ],
            Commands =
            [
                new RemoteCommandItem { Key = "lock", Name = "Lock Phone", Command = "input keyevent 26" },
            ],
            Notifications =
            [
                new NotificationTelemetry
                {
                    Id = "notif-1",
                    AppName = "Messages",
                    Title = "Alex",
                    Text = "Are we still on for 7pm?",
                    Dismissable = true,
                    ReplyId = "reply-1",
                    Actions = ["Mark Read", "Archive"],
                },
            ],
            Sms = new SmsTelemetry
            {
                Conversations =
                [
                    new SmsConversationSummary
                    {
                        ThreadId = 101,
                        Addresses = ["+15550199"],
                        Snippet = "See you soon!",
                        TimestampMs = 1_760_000_000_000,
                        Unread = 2,
                    },
                ],
                Messages =
                [
                    new SmsMessageItem
                    {
                        Id = 1,
                        ThreadId = 101,
                        Address = "+15550199",
                        Body = "See you soon!",
                        DateMs = 1_760_000_000_000,
                        Sent = false,
                        Attachments =
                        [
                            new SmsAttachmentTelemetry { PartId = 9, MimeType = "image/jpeg", UniqueIdentifier = "photo.jpg" },
                        ],
                    },
                ],
            },
            Contacts = new ContactsTelemetry
            {
                TotalReported = 1,
                Contacts =
                [
                    new ContactSummary
                    {
                        Uid = "uid-1",
                        FullName = "Alex Morgan",
                        Phones = ["+15550199"],
                        Emails = ["alex@example.com"],
                    },
                ],
            },
            Sftp = new SftpTelemetry
            {
                Running = true,
                Host = "192.168.1.42",
                Port = 1739,
                User = "kdeconnect",
                Paths = [new Pair<string, string>("Internal Storage", "/storage/emulated/0")],
            },
            PeerLocked = true,
            RemoteKeyboardReady = true,
            InputShareGranted = true,
            Plugins = plugins,
        };

        return new GuiSnapshotResult
        {
            DaemonState = "running",
            Snapshot = new GuiSnapshot
            {
                Status = new DaemonStatus
                {
                    Version = "0.3.0",
                    Pid = 24836,
                    UptimeSecs = 512,
                    IncomingDir = Path.GetTempPath(),
                    Identity = new IdentitySummary
                    {
                        DeviceId = "f0e1d2c3b4a5968778695a4b3c2d1e0f",
                        DeviceName = "SMOKE-DESKTOP",
                        DeviceType = "desktop",
                        Fingerprint = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
                        TcpPort = 1716,
                    },
                    Connected =
                    [
                        new DeviceSummary { DeviceId = peerId, DeviceName = "Demo Phone", DeviceType = "phone", Connected = true },
                        new DeviceSummary { DeviceId = "unpaired_peer_22222222", DeviceName = "Living Room TV", DeviceType = "tv", Connected = true },
                    ],
                    Paired =
                    [
                        new PairedDevice { DeviceId = peerId, DeviceName = "Demo Phone", DeviceType = "phone", Connected = true },
                    ],
                    PendingPairings =
                    [
                        new PairingSummary
                        {
                            DeviceId = "pending_peer_33333333",
                            DeviceName = "Pixel 9",
                            Fingerprint = "11223344556677889900aabbccddeeff11223344556677889900aabbccddeeff",
                            VerificationKey = "A1B2C3D4",
                        },
                    ],
                    Transfers =
                    [
                        new TransferSummary
                        {
                            DeviceId = peerId,
                            TransferId = 7,
                            Bytes = 524_288,
                            Total = 1_048_576,
                            Filename = "presentation_deck.pdf",
                            Direction = "outbound",
                        },
                    ],
                },
                Telemetry = [new Pair<string, DeviceTelemetry>(peerId, tel)],
                RosterPlugins = plugins,
                GlobalPluginOverrides = [new Pair<string, bool>("ping", true)],
                Config = new DaemonConfigSnapshot
                {
                    ConfiguredDeviceName = "SMOKE-DESKTOP",
                    ConfiguredIncomingDir = Path.GetTempPath(),
                    RunCommands = [new RunCommandEntry { Key = "notepad", Name = "Notepad", Command = "notepad.exe" }],
                    SendNotificationsApps = ["Firefox", "Slack"],
                    ConfigFile = Path.Combine(Path.GetTempPath(), "plugins.toml"),
                    LogFile = Path.Combine(Path.GetTempPath(), "handfast.log"),
                },
            },
        };
    }

    public static async Task RunAsync(
        MainWindow window,
        AppController controller,
        InMemoryDaemonBackend backend)
    {
        try
        {
            // Keep window off-screen/unintrusive during automated smoke pass while still
            // mounting a real WinUI 3 visual tree so XBF templates & UpdateLayout execute!
            AppWindowMoveOffscreen(window, 1180, 780);
            window.InitializeLifecycle();
            await YieldLayoutAsync(window, "Initial boot (Offline)");

            // Phase 1: Walk all 8 workspaces in Offline state
            foreach (NavWorkspace ws in Enum.GetValues<NavWorkspace>())
            {
                await StepAsync(window, $"Offline -> {ws}", () =>
                {
                    controller.NavigateTo(ws);
                    return Task.CompletedTask;
                });
            }

            // Phase 2: Transition to rich Running snapshot + active sub-states
            backend.SnapshotResult = BuildPopulatedSnapshot();
            controller.OutboundSasKeys["unpaired_peer_22222222"] = "CAFE9911";
            controller.SelectedSmsThreadId = 101;
            controller.ExpandedPluginPackets.Add("share");
            await controller.RefreshAllAsync();
            await controller.LoadSftpCredentialsAsync("a1b2c3d4e5f60718293a4b5c6d7e8f90");
            await controller.CheckForUpdatesAsync();
            controller.PushInfoToast(
                "Long Wrapping Smoke Toast",
                "Verifying long unbroken token Microsoft.UI.Xaml.Controls.Primitives.RangeBase.Minimum wraps cleanly across multiple lines inside InfoBar without horizontal clipping.");
            await YieldLayoutAsync(window, "Populated snapshot loaded");
            VerifyToastWrapping(window);
            VerifyStatusPillDescenderBounds(window);
            VerifyShellAccessibilityMetadata(window);
            await VerifyRedactedDiagnosticsAsync(controller);

            // Exercise AdvancedMode=false & true, Dark / Light / System (Default) themes,
            // and 640x500 / 900x640 / 1280x800 / 1440x900 responsive viewports!
            foreach (bool advanced in new[] { false, true })
            {
                await controller.SetAdvancedModeAsync(advanced);
                foreach (string theme in new[] { "dark", "light", "system" })
                {
                    await controller.UpdatePrefsAsync(controller.Prefs with { Theme = theme, AdvancedMode = advanced });
                    await YieldLayoutAsync(window, $"ThemeApplied({theme})");
                    VerifyTitleBarTheme(window, theme);
                    (int Width, int Height)[] viewports = theme == "dark"
                        ? [(1280, 800), (640, 500), (900, 640), (1440, 900)]
                        : [(1280, 800), (640, 500)];

                    foreach ((int w, int h) in viewports)
                    {
                        AppWindowMoveOffscreen(window, w, h);

                        foreach (NavWorkspace ws in Enum.GetValues<NavWorkspace>())
                        {
                            await StepAsync(window, $"Online adv={advanced} theme={theme} {w}x{h} -> {ws}", () =>
                            {
                                controller.NavigateTo(ws);
                                return Task.CompletedTask;
                            });
                            VerifyNoHorizontalOverflow(window, $"{ws}@{w}x{h}/{theme}/adv={advanced}");

                            if (ws == NavWorkspace.Messaging)
                            {
                                await StepAsync(window, $"Messaging -> SmsTab ({w}x{h})", () =>
                                {
                                    controller.ActiveMessagingTab = MessagingTab.Sms;
                                    controller.NotifyViewMutated();
                                    return Task.CompletedTask;
                                });
                                controller.ActiveMessagingTab = MessagingTab.Notifications;
                            }
                            else if (ws == NavWorkspace.Media)
                            {
                                foreach (MediaSection sec in Enum.GetValues<MediaSection>())
                                {
                                    await StepAsync(window, $"Media -> {sec} ({w}x{h})", () =>
                                    {
                                        controller.ActiveMediaSection = sec;
                                        controller.NotifyViewMutated();
                                        return Task.CompletedTask;
                                    });
                                }
                                controller.ActiveMediaSection = MediaSection.All;
                            }
                            else if (ws == NavWorkspace.RemoteInput)
                            {
                                VerifyRemoteInputAccessibility(window);
                                await StepAsync(window, $"RemoteInput -> PresenterMode ({w}x{h})", () =>
                                {
                                    controller.PresenterMode = true;
                                    controller.NotifyViewMutated();
                                    return Task.CompletedTask;
                                });
                                controller.PresenterMode = false;
                            }
                            else if (ws == NavWorkspace.Plugins)
                            {
                                await VerifyPluginsSearchAndScopeAsync(window, controller, w, h);
                            }
                        }
                    }
                }
            }
        }
        catch (Exception ex)
        {
            App.RecordSmokeError("SmokeViewsRunner.RunAsync", ex);
        }
        finally
        {
            IReadOnlyList<string> errors = App.RecordedSmokeErrors;
            var reportLines = new List<string>();
            if (errors.Count == 0)
            {
                Program.ExitCode = 0;
                string passMsg = "[smoke-views] PASS: All 8 WinUI 3 workspaces, sub-tabs, Dark/Light/System themes, Advanced modes, plugin search filtering, accessibility labels, and 640x500..1440x900 layouts rendered with 0 XAML/UI exceptions.";
                reportLines.Add(passMsg);
                Console.WriteLine(passMsg);
            }
            else
            {
                Program.ExitCode = 1;
                string failHeader = $"[smoke-views] FAIL: {errors.Count} XAML/UI exception(s) captured:";
                reportLines.Add(failHeader);
                Console.Error.WriteLine(failHeader);
                for (int i = 0; i < errors.Count; i++)
                {
                    reportLines.Add($"--- Exception #{i + 1} ---");
                    reportLines.Add(errors[i]);
                }
            }

            try
            {
                Directory.CreateDirectory(backend.DataDir);
                File.WriteAllLines(Path.Combine(backend.DataDir, "smoke-views.log"), reportLines);
            }
            catch
            {
                // Best-effort log persistence.
            }

            controller.RequestQuit();
        }
    }

    private static async Task StepAsync(MainWindow window, string label, Func<Task> action)
    {
        try
        {
            await action();
            await YieldLayoutAsync(window, label);
        }
        catch (Exception ex)
        {
            App.RecordSmokeError(label, ex);
        }
    }

    private static async Task YieldLayoutAsync(MainWindow window, string label)
    {
        await Task.Delay(15);
        try
        {
            window.Content?.UpdateLayout();
        }
        catch (Exception ex)
        {
            App.RecordSmokeError($"UpdateLayout({label})", ex);
        }
    }

    private static async Task VerifyRedactedDiagnosticsAsync(AppController controller)
    {
        string md = await controller.BuildRedactedDiagnosticsAsync();
        if (!md.Contains("# Handfast Redacted Diagnostics Report", StringComparison.Ordinal)
            || md.Contains("smoke-ephemeral-secret", StringComparison.Ordinal)
            || md.Contains("192.168.1.42", StringComparison.Ordinal)
            || md.Contains("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef", StringComparison.Ordinal)
            || md.Contains("a1b2c3d4e5f60718293a4b5c6d7e8f90", StringComparison.Ordinal))
        {
            App.RecordSmokeError(
                "VerifyRedactedDiagnosticsAsync",
                new InvalidOperationException("Redacted diagnostics report leaked raw smoke secret, IP, fingerprint, or device ID."));
        }
    }

    private static void VerifyToastWrapping(MainWindow window)
    {
        if (window.Content is not FrameworkElement root
            || root.FindName("ToastStackPanel") is not Microsoft.UI.Xaml.Controls.StackPanel stack
            || stack.Children.OfType<Microsoft.UI.Xaml.Controls.InfoBar>().FirstOrDefault() is not { } bar)
        {
            App.RecordSmokeError(
                "VerifyToastWrapping",
                new InvalidOperationException("Expected rendered InfoBar in ToastStackPanel."));
            return;
        }

        if (bar.Content is not Microsoft.UI.Xaml.Controls.TextBlock body
            || body.TextWrapping != TextWrapping.Wrap)
        {
            App.RecordSmokeError(
                "VerifyToastWrapping",
                new InvalidOperationException("Toast InfoBar body must use TextBlock with TextWrapping.Wrap."));
            return;
        }

        if (bar.ActualWidth > 0 && body.ActualWidth > bar.ActualWidth + 1.0)
        {
            App.RecordSmokeError(
                "VerifyToastWrapping",
                new InvalidOperationException($"Toast TextBlock overflowed InfoBar ({body.ActualWidth:0.0} > {bar.ActualWidth:0.0})."));
        }
    }

    private static void VerifyStatusPillDescenderBounds(MainWindow window)
    {
        if (window.Content is not FrameworkElement root
            || root.FindName("TitleDaemonPill") is not Controls.StatusPill titlePill)
        {
            App.RecordSmokeError(
                "VerifyStatusPillDescenderBounds",
                new InvalidOperationException("Expected TitleDaemonPill in MainWindow."));
            return;
        }

        if (titlePill.DesiredSize.Height < 16.0 || titlePill.ActualHeight < 16.0)
        {
            App.RecordSmokeError(
                "VerifyStatusPillDescenderBounds",
                new InvalidOperationException(
                    $"TitleDaemonPill ('{titlePill.Text}') clipped descenders: DesiredHeight={titlePill.DesiredSize.Height:0.00}, ActualHeight={titlePill.ActualHeight:0.00} (< 16.0)."));
            return;
        }

        if (titlePill.FindName("LabelBlock") is Microsoft.UI.Xaml.Controls.TextBlock titleLabel
            && titleLabel.TextLineBounds != TextLineBounds.Full)
        {
            App.RecordSmokeError(
                "VerifyStatusPillDescenderBounds",
                new InvalidOperationException(
                    $"StatusPill LabelBlock must use TextLineBounds.Full, found {titleLabel.TextLineBounds}."));
            return;
        }

        (string Text, Controls.StatusTone Tone)[] samples =
        [
            ("Running", Controls.StatusTone.Success),
            ("Stopping", Controls.StatusTone.Neutral),
            ("Pending pairing", Controls.StatusTone.Warning),
        ];

        foreach ((string sampleText, Controls.StatusTone tone) in samples)
        {
            var sample = new Controls.StatusPill { Text = sampleText, Tone = tone };
            sample.Measure(new Windows.Foundation.Size(400, 100));
            if (sample.DesiredSize.Height < 16.0)
            {
                App.RecordSmokeError(
                    "VerifyStatusPillDescenderBounds",
                    new InvalidOperationException(
                        $"StatusPill ('{sampleText}', {tone}) DesiredSize.Height={sample.DesiredSize.Height:0.00} (< 16.0)."));
            }
        }
    }

    private static async Task VerifyPluginsSearchAndScopeAsync(
        MainWindow window,
        AppController controller,
        int w,
        int h)
    {
        // 1. Device scope switch
        await StepAsync(window, $"Plugins -> DeviceScope ({w}x{h})", () =>
        {
            controller.PluginScopeDeviceId = "a1b2c3d4e5f60718293a4b5c6d7e8f90";
            controller.NotifyViewMutated();
            return Task.CompletedTask;
        });

        // 2. Search filter narrows rendered plugin rows to "share"
        await StepAsync(window, $"Plugins -> Search('share') ({w}x{h})", () =>
        {
            controller.PluginsSearch = "share";
            controller.NotifyViewMutated();
            return Task.CompletedTask;
        });

        if (window.Content is FrameworkElement root
            && root.FindName("WorkspaceFrame") is Microsoft.UI.Xaml.Controls.Frame frame
            && frame.Content is FrameworkElement page)
        {
            if (page.FindName("PluginsListPanel") is Microsoft.UI.Xaml.Controls.StackPanel listPanel
                && listPanel.Children.Count != 1)
            {
                App.RecordSmokeError(
                    "VerifyPluginsSearch",
                    new InvalidOperationException(
                        $"Expected 1 matching plugin card for 'share', found {listPanel.Children.Count}."));
            }

            // 3. Unmatched query reveals NoMatchingPluginsCard cleanly
            await StepAsync(window, $"Plugins -> Search('__no_such_plugin__') ({w}x{h})", () =>
            {
                controller.PluginsSearch = "__no_such_plugin__";
                controller.NotifyViewMutated();
                return Task.CompletedTask;
            });

            if (page.FindName("NoMatchingPluginsCard") is FrameworkElement emptyCard
                && emptyCard.Visibility != Visibility.Visible)
            {
                App.RecordSmokeError(
                    "VerifyPluginsSearchEmptyState",
                    new InvalidOperationException("Expected NoMatchingPluginsCard to be Visible on empty filter match."));
            }
        }

        // Restore clean state
        controller.PluginsSearch = string.Empty;
        controller.PluginScopeDeviceId = null;
        await StepAsync(window, $"Plugins -> ResetSearch ({w}x{h})", () =>
        {
            controller.NotifyViewMutated();
            return Task.CompletedTask;
        });
    }

    private static void VerifyShellAccessibilityMetadata(MainWindow window)
    {
        if (window.Content is not FrameworkElement root)
        {
            return;
        }

        string[] namedShellElements =
        [
            "TargetDeviceCombo",
            "RefreshButton",
            "DaemonToggleButton",
            "AdvancedModeButton",
            "ThemeCycleButton",
            "HideToTrayButton",
            "QuitAppButton",
            "TitleDaemonPill",
            "TopBarBatteryGauge",
        ];

        foreach (string elementName in namedShellElements)
        {
            if (root.FindName(elementName) is DependencyObject obj
                && string.IsNullOrWhiteSpace(AutomationProperties.GetName(obj)))
            {
                App.RecordSmokeError(
                    "VerifyShellAccessibilityMetadata",
                    new InvalidOperationException($"Missing AutomationProperties.Name on shell control '{elementName}'."));
            }
        }
    }

    private static void VerifyRemoteInputAccessibility(MainWindow window)
    {
        if (window.Content is FrameworkElement root
            && root.FindName("WorkspaceFrame") is Microsoft.UI.Xaml.Controls.Frame frame
            && frame.Content is FrameworkElement page
            && page.FindName("PadSurface") is Controls.TouchpadSurface pad)
        {
            if (!pad.IsTabStop || string.IsNullOrWhiteSpace(AutomationProperties.GetName(pad)))
            {
                App.RecordSmokeError(
                    "VerifyRemoteInputAccessibility",
                    new InvalidOperationException("TouchpadSurface must be keyboard-focusable (IsTabStop=true) with AutomationProperties.Name."));
            }
        }
    }

    private static void VerifyTitleBarTheme(MainWindow window, string theme)
    {
        if (!Microsoft.UI.Windowing.AppWindowTitleBar.IsCustomizationSupported()
            || Controls.SemanticPalette.IsHighContrast)
        {
            return;
        }

        Microsoft.UI.Windowing.AppWindowTitleBar titleBar = WindowInterop.GetAppWindow(window).TitleBar;
        if (titleBar.ButtonForegroundColor is not Windows.UI.Color fg)
        {
            App.RecordSmokeError(
                $"VerifyTitleBarTheme({theme})",
                new InvalidOperationException($"Expected explicit AppWindowTitleBar.ButtonForegroundColor for theme '{theme}'."));
            return;
        }

        int luma = (fg.R * 299 + fg.G * 587 + fg.B * 114) / 1000;
        if (string.Equals(theme, "light", StringComparison.OrdinalIgnoreCase) && luma > 80)
        {
            App.RecordSmokeError(
                "VerifyTitleBarTheme(light)",
                new InvalidOperationException($"Light-mode title bar caption buttons are too bright (luma={luma}, #{fg.R:X2}{fg.G:X2}{fg.B:X2}) and would blend into the light title bar."));
        }
        else if (string.Equals(theme, "dark", StringComparison.OrdinalIgnoreCase) && luma < 200)
        {
            App.RecordSmokeError(
                "VerifyTitleBarTheme(dark)",
                new InvalidOperationException($"Dark-mode title bar caption buttons are too dark (luma={luma}, #{fg.R:X2}{fg.G:X2}{fg.B:X2}) and would blend into the dark title bar."));
        }
    }

    private static void VerifyNoHorizontalOverflow(MainWindow window, string context)
    {
        if (window.Content is not FrameworkElement root
            || root.FindName("WorkspaceFrame") is not Microsoft.UI.Xaml.Controls.Frame frame
            || frame.Content is not FrameworkElement page
            || page.FindName("PageScroller") is not Microsoft.UI.Xaml.Controls.ScrollViewer scroller)
        {
            return;
        }

        if (scroller.ViewportWidth > 0 && scroller.ExtentWidth > scroller.ViewportWidth + 2.0)
        {
            App.RecordSmokeError(
                $"VerifyNoHorizontalOverflow({context})",
                new InvalidOperationException(
                    $"Horizontal overflow detected on {context}: ExtentWidth={scroller.ExtentWidth:0.0} > ViewportWidth={scroller.ViewportWidth:0.0}."));
        }
    }

    private static void AppWindowMoveOffscreen(MainWindow window, int widthPx, int heightPx)
    {
        var appWin = WindowInterop.GetAppWindow(window);
        // Position off-screen and realize without stealing foreground focus so XAML templates
        // and UpdateLayout execute genuinely against a live WinUI 3 visual tree.
        appWin.MoveAndResize(new RectInt32(-3200, -3200, widthPx, heightPx));
        if (!appWin.IsVisible)
        {
            appWin.Show(false);
        }
    }
}
