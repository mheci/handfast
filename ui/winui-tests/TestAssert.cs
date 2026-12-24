using Handfast.WinUI.Interop;
using Handfast.WinUI.State;

namespace Handfast.WinUI.Tests;

internal static class TestAssert
{
    internal static void Assert(bool condition, string message)
    {
        if (!condition)
        {
            throw new InvalidOperationException($"Assertion failed: {message}");
        }
    }

    internal static void AssertEqual<T>(T expected, T actual, string label)
    {
        if (!EqualityComparer<T>.Default.Equals(expected, actual))
        {
            throw new InvalidOperationException($"Assertion failed ({label}): expected '{expected}', got '{actual}'.");
        }
    }

    internal static void ForceCleanGc()
    {
        GC.Collect();
        GC.WaitForPendingFinalizers();
        GC.Collect();
    }

    // -----------------------------------------------------------------------
    // Helpers
    // -----------------------------------------------------------------------
    internal static IDisposable CreateController(
        IDaemonBackend backend,
        ImmediateUiDispatcher dispatcher,
        out AppController controller)
    {
        var ctrl = new AppController(backend, dispatcher);
        controller = ctrl;
        return new ActionDisposable(() => ctrl.ShutdownOnWindowClosed());
    }

    internal static GuiSnapshotResult RunningSnapshotWithPeers(
        params (string Id, string Name, bool Connected, bool sftpRunning)[] peers)
    {
        var paired = new List<PairedDevice>(peers.Length);
        var telemetry = new List<Pair<string, DeviceTelemetry>>(peers.Length);

        foreach ((string id, string name, bool connected, bool sftpRunning) in peers)
        {
            paired.Add(new PairedDevice
            {
                DeviceId = id,
                DeviceName = name,
                DeviceType = "phone",
                Connected = connected,
            });
            if (connected)
            {
                telemetry.Add(new Pair<string, DeviceTelemetry>(
                    id,
                    new DeviceTelemetry
                    {
                        Sftp = new SftpTelemetry { Running = sftpRunning },
                    }));
            }
        }

        return new GuiSnapshotResult
        {
            DaemonState = "running",
            Snapshot = new GuiSnapshot
            {
                Status = new DaemonStatus { Version = "0.3.0", Paired = paired },
                Telemetry = telemetry,
            },
        };
    }

    private sealed class ActionDisposable(Action onDispose) : IDisposable
    {
        public void Dispose() => onDispose();
    }


    internal static byte[] BuildBridgeOkEnvelopeUtf8(GuiSnapshotResult result) =>
        HandfastBridge.SerializeGuiSnapshotEnvelopeUtf8(result);

    internal static GuiSnapshotResult BuildFull31PluginBenchmarkSnapshot()
    {
        string[] all31Slugs =
        [
            "battery", "bigscreen", "clipboard", "connectivity_report", "contacts",
            "findmyphone", "findthisdevice", "lockdevice", "mmtelephony", "mousepad",
            "mpriscontrol", "mprisremote", "notifications", "pausemusic", "photo",
            "ping", "presenter", "remotecontrol", "remotecommands", "remotekeyboard",
            "remotesystemvolume", "runcommand", "screensaver_inhibit", "sendnotifications", "sftp",
            "share", "shareinputdevices", "shareinputdevicesremote", "sms", "systemvolume",
            "telephony",
        ];

        var roster = new List<PluginSlotStatus>(all31Slugs.Length);
        foreach (string slug in all31Slugs)
        {
            roster.Add(new PluginSlotStatus
            {
                Name = slug,
                Summary = $"KDE Connect {slug} protocol feature handler and desktop integration adapter",
                Enabled = slug is not ("mmtelephony" or "runcommand"),
                Healthy = true,
                DesktopSupported = slug != "mmtelephony",
                Requirement = slug switch
                {
                    "share" => "files",
                    "clipboard" => "clipboard",
                    "mmtelephony" => "telephony",
                    "contacts" => "contacts",
                    _ => "none",
                },
                Incoming = [$"kdeconnect.{slug}", $"kdeconnect.{slug}.request"],
                Outgoing = [$"kdeconnect.{slug}", $"kdeconnect.{slug}.request"],
            });
        }

        const string peer1 = "peer_bench_0000000000000000000001";
        const string peer2 = "peer_bench_0000000000000000000002";

        var notifs = new List<NotificationTelemetry>(5);
        for (int i = 0; i < 5; i++)
        {
            notifs.Add(new NotificationTelemetry
            {
                Id = $"notif-{i}",
                AppName = "Messages",
                Title = $"Contact {i}",
                Text = "Benchmark mirrored phone notification payload body for JSON deserialization measurement.",
                Dismissable = true,
                ReplyId = $"reply-{i}",
                Actions = ["Mark Read", "Archive"],
            });
        }

        var convs = new List<SmsConversationSummary>(5);
        var msgs = new List<SmsMessageItem>(20);
        for (int c = 0; c < 5; c++)
        {
            long tid = 100 + c;
            convs.Add(new SmsConversationSummary
            {
                ThreadId = tid,
                Addresses = [$"+1555010{c}"],
                LastMessageId = tid * 10,
                Snippet = "Latest cached SMS conversation snippet text",
                TimestampMs = 1_760_000_000_000 + c * 1000,
                Unread = c % 2,
            });
            for (int m = 0; m < 4; m++)
            {
                msgs.Add(new SmsMessageItem
                {
                    Id = tid * 10 + m,
                    ThreadId = tid,
                    Address = $"+1555010{c}",
                    Addresses = [$"+1555010{c}"],
                    Body = "Sample SMS message body stored inside compact session telemetry.",
                    DateMs = 1_760_000_000_000 + m * 500,
                    Sent = (m & 1) == 0,
                });
            }
        }

        var contacts = new List<ContactSummary>(10);
        for (int k = 0; k < 10; k++)
        {
            contacts.Add(new ContactSummary
            {
                Uid = $"contact-uid-{k}",
                FullName = $"Benchmark Contact {k}",
                Phones = [$"+1555099{k:D2}"],
                Emails = [$"contact{k}@example.com"],
            });
        }

        var tel = new DeviceTelemetry
        {
            Battery = new BatteryTelemetry { Charge = 82, Charging = true },
            Connectivity = new ConnectivityTelemetry
            {
                Subscriptions =
                [
                    new SignalSubscription { SlotId = "1", NetworkType = "5G", SignalStrength = 4 },
                    new SignalSubscription { SlotId = "2", NetworkType = "LTE", SignalStrength = 3 },
                ],
            },
            Players =
            [
                new RemotePlayerTelemetry
                {
                    Player = "MediaPlayer",
                    Title = "Benchmark Track",
                    Artist = "Benchmark Artist",
                    Album = "Benchmark Album",
                    IsPlaying = true,
                    PosMs = 42_000,
                    LengthMs = 210_000,
                    Volume = 75,
                    CanPlay = true,
                    CanPause = true,
                    CanGoNext = true,
                    CanGoPrevious = true,
                    CanSeek = true,
                },
            ],
            Sinks =
            [
                new RemoteSinkTelemetry { Name = "sink0", Description = "Main Speaker", Volume = 65, MaxVolume = 100, Enabled = true },
                new RemoteSinkTelemetry { Name = "sink1", Description = "Headset", Volume = 50, MaxVolume = 100, Enabled = true },
            ],
            Commands =
            [
                new RemoteCommandItem { Key = "cmd1", Name = "Lock Screen", Command = "lock" },
                new RemoteCommandItem { Key = "cmd2", Name = "Ring", Command = "ring" },
            ],
            Notifications = notifs,
            Sms = new SmsTelemetry { Conversations = convs, Messages = msgs },
            Contacts = new ContactsTelemetry { TotalReported = contacts.Count, Contacts = contacts },
            Sftp = new SftpTelemetry
            {
                Running = true,
                Host = "192.168.1.50",
                Port = 1739,
                User = "kdeconnect",
                Paths = [new Pair<string, string>("Storage", "/storage/emulated/0")],
            },
            RemoteKeyboardReady = true,
            Plugins = roster,
        };

        return new GuiSnapshotResult
        {
            DaemonState = "running",
            Snapshot = new GuiSnapshot
            {
                Revision = 42,
                Status = new DaemonStatus
                {
                    Version = "0.3.0",
                    Pid = 12345,
                    UptimeSecs = 7200,
                    IncomingDir = @"C:\HandfastBench\Incoming",
                    Identity = new IdentitySummary
                    {
                        DeviceId = "00000000000000000000000000000000",
                        DeviceName = "BENCH-HOST",
                        DeviceType = "desktop",
                        Fingerprint = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
                        TcpPort = 1716,
                    },
                    Connected =
                    [
                        new DeviceSummary { DeviceId = peer1, DeviceName = "Bench Phone 1", DeviceType = "phone", Connected = true },
                    ],
                    Paired =
                    [
                        new PairedDevice { DeviceId = peer1, DeviceName = "Bench Phone 1", DeviceType = "phone", Connected = true },
                        new PairedDevice { DeviceId = peer2, DeviceName = "Bench Tablet 2", DeviceType = "tablet", Connected = false },
                    ],
                },
                Telemetry = [new Pair<string, DeviceTelemetry>(peer1, tel)],
                RosterPlugins = roster,
                GlobalPluginOverrides =
                [
                    new Pair<string, bool>("ping", true),
                    new Pair<string, bool>("clipboard", true),
                    new Pair<string, bool>("photo", false),
                    new Pair<string, bool>("bigscreen", false),
                ],
                DevicePluginOverrides =
                [
                    new Pair<string, List<Pair<string, bool>>>(
                        peer1,
                        [
                            new Pair<string, bool>("ping", true),
                            new Pair<string, bool>("sftp", true),
                            new Pair<string, bool>("sms", true),
                            new Pair<string, bool>("contacts", false),
                        ]),
                ],
                Config = new DaemonConfigSnapshot
                {
                    ConfiguredDeviceName = "BENCH-HOST",
                    ConfiguredIncomingDir = @"C:\HandfastBench\Incoming",
                    RunCommands =
                    [
                        new RunCommandEntry { Key = "lock", Name = "Lock Workstation", Command = "rundll32.exe user32.dll,LockWorkStation" },
                        new RunCommandEntry { Key = "mute", Name = "Mute Audio", Command = "mute.exe" },
                    ],
                    SendNotificationsApps = ["Firefox", "Slack", "Teams"],
                    ConfigFile = @"C:\HandfastBench\plugins.toml",
                    LogFile = @"C:\HandfastBench\handfast.log",
                },
            },
        };
    }

    /// <summary>
    /// Simulates the exact C# pooled UTF-8 request writer + zero-copy response span parser
    /// performed across <see cref="HandfastBridge"/> during steady-state idle operation.
}
