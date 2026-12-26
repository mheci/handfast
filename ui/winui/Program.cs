using Handfast.WinUI.Interop;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;
using System.Threading;

namespace Handfast.WinUI;

public static class Program
{
    public static int ExitCode { get; internal set; }

    [STAThread]
    public static int Main(string[] args)
    {
        if (LaunchOptions.ShouldDispatchToCli(args))
        {
            return HandfastBridge.RunCliMain();
        }

        LaunchOptions.Current = LaunchOptions.Parse(args);

#if SMOKE_VIEWS
        if (!LaunchOptions.Current.SmokeViews)
#endif
        {
            // Enforce per-data_dir single instance via the audited Rust Win32
            // named-mutex + wake-event guard before initializing WinUI XAML.
            try
            {
                if (!HandfastBridge.SingleInstanceAcquire(
                    LaunchOptions.Current.DataDir,
                    LaunchOptions.Current.SendToPaths))
                {
                    return 0;
                }
            }
            catch
            {
                // Fall through to launch normally if the native bridge cannot be
                // loaded yet so MainWindow can surface a clear diagnostic banner.
            }
        }

        WinRT.ComWrappersSupport.InitializeComWrappers();
        Application.Start(static _params =>
        {
            var context = new DispatcherQueueSynchronizationContext(
                DispatcherQueue.GetForCurrentThread());
            SynchronizationContext.SetSynchronizationContext(context);
            _ = new App();
        });

        return ExitCode;
    }
}
