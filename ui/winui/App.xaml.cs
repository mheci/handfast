using Handfast.WinUI.Interop;
using Handfast.WinUI.State;
using Microsoft.UI.Xaml;

namespace Handfast.WinUI;

/// <summary>
/// Root WinUI 3 application hosting the shared <see cref="AppController"/> and <see cref="MainWindow"/>.
/// </summary>
public partial class App : Application
{
#if SMOKE_VIEWS
    private static readonly List<string> SmokeErrors = [];
#endif

    public static AppController Controller { get; private set; } = null!;

    public static MainWindow? MainWindowInstance { get; private set; }

#if SMOKE_VIEWS
    public static IReadOnlyList<string> RecordedSmokeErrors => SmokeErrors;
#endif

    public App()
    {
        InitializeComponent();
        UnhandledException += OnUnhandledException;
    }

    protected override void OnLaunched(LaunchActivatedEventArgs args)
    {
#if SMOKE_VIEWS
        if (LaunchOptions.Current.SmokeViews)
        {
            string smokeDir = LaunchOptions.Current.DataDir
                ?? Path.Combine(Path.GetTempPath(), $"handfast-smoke-{Guid.NewGuid():N}");
            var backend = SmokeViewsRunner.CreateRichSmokeBackend(smokeDir);
            Controller = new AppController(backend);
            var window = new MainWindow(Controller);
            MainWindowInstance = window;
            _ = SmokeViewsRunner.RunAsync(window, Controller, backend);
            return;
        }
#endif

        Controller = new AppController(new HandfastBridgeBackend(LaunchOptions.Current.DataDir));

        if (LaunchOptions.Current.StartMinimized && !LaunchOptions.Current.HasSendToPaths)
        {
            // Zero-XAML tray-only logon autostart: defer MainWindow construction, XAML parsing,
            // NavigationView, and Mica backdrop allocation until first user window activation.
            Controller.WindowVisibilityRequested += OnDeferredWindowVisibilityRequested;
            Controller.QuitRequested += OnDeferredQuitRequested;
            WindowInterop.ScheduleStartupHeapCompaction(trimWorkingSetWhenHidden: true);
            _ = Controller.InitializeAsync(cliMinimized: true);
            return;
        }

        var mainWindow = new MainWindow(Controller);
        MainWindowInstance = mainWindow;
        mainWindow.InitializeLifecycle();
    }

    private void OnDeferredWindowVisibilityRequested(bool visible)
    {
        if (!visible || MainWindowInstance is not null)
        {
            return;
        }

        Controller.WindowVisibilityRequested -= OnDeferredWindowVisibilityRequested;
        Controller.QuitRequested -= OnDeferredQuitRequested;

        var mainWindow = new MainWindow(Controller);
        MainWindowInstance = mainWindow;
        mainWindow.AttachFromDeferredTrayStart();
    }

    private void OnDeferredQuitRequested()
    {
        Controller.WindowVisibilityRequested -= OnDeferredWindowVisibilityRequested;
        Controller.QuitRequested -= OnDeferredQuitRequested;
        Controller.ShutdownOnWindowClosed();
        Exit();
    }

#if SMOKE_VIEWS
    internal static void RecordSmokeError(string context, Exception ex)
    {
        string detail = $"[{context}] {ex.GetType().FullName}: {ex.Message}\n{ex}";
        SmokeErrors.Add(detail);
        Console.Error.WriteLine($"[smoke-views] ERROR {detail}");
    }
#endif

    private static void OnUnhandledException(object sender, Microsoft.UI.Xaml.UnhandledExceptionEventArgs e)
    {
#if SMOKE_VIEWS
        if (LaunchOptions.Current.SmokeViews)
        {
            string detail = e.Exception is not null
                ? $"{e.Exception.GetType().FullName}: {e.Message}\n{e.Exception}"
                : e.Message;
            SmokeErrors.Add(detail);
            Console.Error.WriteLine($"[smoke-views] UNHANDLED XAML EXCEPTION: {detail}");
        }
#endif

        // Prevent non-fatal XAML/UI exceptions from tearing down the tray host when recoverable.
        e.Handled = true;
        Controller?.PushErrorToast(
            "Something Went Wrong",
            FormattingHelpers.SanitizeToastMessage(e.Message, "Please try that again."));
    }
}
