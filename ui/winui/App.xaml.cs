using Handfast.WinUI.State;
using Microsoft.UI.Xaml;

namespace Handfast.WinUI;

/// <summary>
/// Root WinUI 3 application hosting the shared <see cref="AppController"/> and <see cref="MainWindow"/>.
/// </summary>
public partial class App : Application
{
    public static AppController Controller { get; private set; } = null!;

    public static MainWindow? MainWindowInstance { get; private set; }

    public App()
    {
        InitializeComponent();
        UnhandledException += OnUnhandledException;
    }

    protected override void OnLaunched(LaunchActivatedEventArgs args)
    {
        Controller = new AppController();
        var window = new MainWindow(Controller);
        MainWindowInstance = window;
        window.InitializeLifecycle();
    }

    private static void OnUnhandledException(object sender, Microsoft.UI.Xaml.UnhandledExceptionEventArgs e)
    {
        // Prevent non-fatal XAML/UI exceptions from tearing down the tray host when recoverable.
        e.Handled = true;
        Controller?.PushErrorToast("Unexpected UI Error", e.Message);
    }
}
