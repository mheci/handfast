using Handfast.WinUI.Interop;
using Handfast.WinUI.State;
using Microsoft.UI.Xaml;

namespace Handfast.WinUI;

/// <summary>
/// Root WinUI 3 application hosting the shared <see cref="AppController"/> and <see cref="MainWindow"/>.
/// </summary>
public partial class App : Application
{
    private static readonly List<string> SmokeErrors = [];

    public static AppController Controller { get; private set; } = null!;

    public static MainWindow? MainWindowInstance { get; private set; }

    public static IReadOnlyList<string> RecordedSmokeErrors => SmokeErrors;

    public App()
    {
        InitializeComponent();
        UnhandledException += OnUnhandledException;
    }

    protected override void OnLaunched(LaunchActivatedEventArgs args)
    {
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

        Controller = new AppController(new HandfastBridgeBackend(LaunchOptions.Current.DataDir));
        var mainWindow = new MainWindow(Controller);
        MainWindowInstance = mainWindow;
        mainWindow.InitializeLifecycle();
    }

    internal static void RecordSmokeError(string context, Exception ex)
    {
        string detail = $"[{context}] {ex.GetType().FullName}: {ex.Message}\n{ex}";
        SmokeErrors.Add(detail);
        Console.Error.WriteLine($"[smoke-views] ERROR {detail}");
    }

    private static void OnUnhandledException(object sender, Microsoft.UI.Xaml.UnhandledExceptionEventArgs e)
    {
        if (LaunchOptions.Current.SmokeViews)
        {
            string detail = e.Exception is not null
                ? $"{e.Exception.GetType().FullName}: {e.Message}\n{e.Exception}"
                : e.Message;
            SmokeErrors.Add(detail);
            Console.Error.WriteLine($"[smoke-views] UNHANDLED XAML EXCEPTION: {detail}");
        }

        // Prevent non-fatal XAML/UI exceptions from tearing down the tray host when recoverable.
        e.Handled = true;
        Controller?.PushErrorToast("Unexpected UI Error", e.Message);
    }
}
