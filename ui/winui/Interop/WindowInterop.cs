using Microsoft.UI;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using System.Collections.Concurrent;
using System.Diagnostics;
using System.IO;
using System.Runtime;
using System.Runtime.InteropServices;
using Windows.Graphics;

namespace Handfast.WinUI.Interop;

/// <summary>
/// Win32 / AppWindow interop helpers for WinUI 3 window sizing, icon setup,
/// single-instance activation, close-to-tray hide/show, and WinRT picker HWND wiring.
/// </summary>
public static partial class WindowInterop
{
    private const uint WmGetMinMaxInfo = 0x0024;
    private const uint WmNcDestroy = 0x0082;
    private const int SwRestore = 9;
    private const int SwShow = 5;
    private const nuint MinSizeSubclassId = 0x4846_4D49; // "HFMI"

    private delegate nint SubclassProc(
        nint hWnd,
        uint uMsg,
        nuint wParam,
        nint lParam,
        nuint uIdSubclass,
        nuint dwRefData);

    private sealed record MinSizeEntry(int MinWidthDip, int MinHeightDip, SubclassProc Callback);

    private static readonly ConcurrentDictionary<nint, MinSizeEntry> Subclasses = new();
    private static long s_lastWorkingSetTrimTickMs;

    /// <summary>Return the Win32 <c>HWND</c> backing a WinUI 3 <see cref="Window"/>.</summary>
    public static nint GetHwnd(Window window) =>
        WinRT.Interop.WindowNative.GetWindowHandle(window);

    /// <summary>Return the <see cref="AppWindow"/> for a WinUI 3 <see cref="Window"/>.</summary>
    public static AppWindow GetAppWindow(Window window)
    {
        nint hwnd = GetHwnd(window);
        WindowId windowId = Win32Interop.GetWindowIdFromWindow(hwnd);
        return AppWindow.GetFromWindowId(windowId);
    }

    /// <summary>Associate a WinRT picker (e.g. <c>FileOpenPicker</c>, <c>FolderPicker</c>) with <paramref name="window"/>.</summary>
    public static void InitializePicker(object picker, Window window) =>
        WinRT.Interop.InitializeWithWindow.Initialize(picker, GetHwnd(window));

    /// <summary>Apply the bundled multi-size Handfast <c>.ico</c> to the window titlebar and taskbar.</summary>
    public static void ApplyAppIcon(Window window)
    {
        string iconPath = Path.Combine(AppContext.BaseDirectory, "Assets", "handfast.ico");
        if (!File.Exists(iconPath))
        {
            iconPath = Path.Combine(AppContext.BaseDirectory, "handfast.ico");
        }
        if (File.Exists(iconPath))
        {
            GetAppWindow(window).SetIcon(iconPath);
        }
    }

    /// <summary>Resize the window to <paramref name="widthDip"/> × <paramref name="heightDip"/> DIPs and center it on the active display.</summary>
    public static void SetInitialSizeAndCenter(Window window, int widthDip, int heightDip)
    {
        nint hwnd = GetHwnd(window);
        double scale = GetDpiScale(hwnd);
        int widthPx = (int)Math.Round(widthDip * scale);
        int heightPx = (int)Math.Round(heightDip * scale);

        AppWindow appWindow = GetAppWindow(window);
        DisplayArea? display = DisplayArea.GetFromWindowId(appWindow.Id, DisplayAreaFallback.Primary);
        if (display is not null)
        {
            RectInt32 work = display.WorkArea;
            widthPx = Math.Min(widthPx, Math.Max(400, work.Width - 40));
            heightPx = Math.Min(heightPx, Math.Max(300, work.Height - 40));
            int x = work.X + (work.Width - widthPx) / 2;
            int y = work.Y + (work.Height - heightPx) / 2;
            appWindow.MoveAndResize(new RectInt32(x, y, widthPx, heightPx));
        }
        else
        {
            appWindow.Resize(new SizeInt32(widthPx, heightPx));
        }
    }

    /// <summary>Enforce a DPI-aware minimum window size in DIPs via <c>WM_GETMINMAXINFO</c>.</summary>
    public static void SetMinWindowSize(Window window, int minWidthDip, int minHeightDip)
    {
        nint hwnd = GetHwnd(window);
        if (hwnd == 0)
        {
            return;
        }

        if (Subclasses.TryRemove(hwnd, out MinSizeEntry? previous))
        {
            RemoveWindowSubclass(hwnd, previous.Callback, MinSizeSubclassId);
        }

        SubclassProc proc = MinSizeSubclassProc;
        var entry = new MinSizeEntry(minWidthDip, minHeightDip, proc);
        Subclasses[hwnd] = entry;
        if (!SetWindowSubclass(hwnd, proc, MinSizeSubclassId, 0))
        {
            Subclasses.TryRemove(hwnd, out _);
        }
    }

    /// <summary>Show, restore if minimized, bring to foreground, and activate <paramref name="window"/>.</summary>
    public static void ShowAndActivate(Window window)
    {
        nint hwnd = GetHwnd(window);
        AppWindow appWindow = GetAppWindow(window);
        appWindow.Show();
        if (IsIconic(hwnd))
        {
            ShowWindow(hwnd, SwRestore);
        }
        else
        {
            ShowWindow(hwnd, SwShow);
        }
        SetForegroundWindow(hwnd);
        window.Activate();
    }

    /// <summary>
    /// Hide <paramref name="window"/> cleanly to the system tray and schedule an off-UI-thread
    /// compacting Gen2 GC + Win32 working-set trim once DWM releases hidden window surfaces.
    /// </summary>
    public static void HideWindow(Window window)
    {
        GetAppWindow(window).Hide();
        ScheduleHideWorkingSetTrim();
    }

    /// <summary>
    /// Schedule a one-shot background Gen2/LOH heap compaction 1.5s after initial window launch
    /// so cold-boot WinRT/XAML initialization temporaries are returned from Private Commit
    /// without calling <c>K32EmptyWorkingSet</c> on hot visible pages.
    /// </summary>
    public static void ScheduleStartupHeapCompaction(bool trimWorkingSetWhenHidden = false)
    {
        _ = Task.Run(async () =>
        {
            await Task.Delay(1_500).ConfigureAwait(false);
            if (trimWorkingSetWhenHidden && App.MainWindowInstance is null && App.Controller is { WindowVisible: false })
            {
                TrimWorkingSet(force: true);
                return;
            }
            try
            {
                GCSettings.LargeObjectHeapCompactionMode = GCLargeObjectHeapCompactionMode.CompactOnce;
                GC.Collect(GC.MaxGeneration, GCCollectionMode.Aggressive, blocking: true, compacting: true);
                GC.WaitForPendingFinalizers();
                GC.Collect(GC.MaxGeneration, GCCollectionMode.Forced, blocking: true, compacting: true);
            }
            catch
            {
                // Best-effort post-boot heap compaction.
            }
        });
    }

    /// <summary>
    /// Schedule a background working-set trim 150ms after hiding to tray so UI hide latency
    /// remains instant while DWM/XAML composition buffers are reclaimed into minimal background RAM.
    /// </summary>
    public static void ScheduleHideWorkingSetTrim()
    {
        _ = Task.Run(async () =>
        {
            await Task.Delay(150).ConfigureAwait(false);
            TrimWorkingSet(force: false);
        });
    }

    /// <summary>
    /// Compact the managed heap (including LOH) and instruct the Windows memory manager to trim
    /// cold pages from the process working set while parked in the system tray.
    /// </summary>
    public static void TrimWorkingSet(bool force = false)
    {
        long now = Environment.TickCount64;
        long prev = Volatile.Read(ref s_lastWorkingSetTrimTickMs);
        if (!force && prev != 0 && (now - prev) < 2_000)
        {
            return;
        }
        Volatile.Write(ref s_lastWorkingSetTrimTickMs, now);

        try
        {
            GCSettings.LargeObjectHeapCompactionMode = GCLargeObjectHeapCompactionMode.CompactOnce;
            GC.Collect(GC.MaxGeneration, GCCollectionMode.Aggressive, blocking: true, compacting: true);
            GC.WaitForPendingFinalizers();
            GC.Collect(GC.MaxGeneration, GCCollectionMode.Forced, blocking: true, compacting: true);

            nint currentProcess = GetCurrentProcess();
            if (!K32EmptyWorkingSet(currentProcess))
            {
                _ = SetProcessWorkingSetSizeEx(currentProcess, -1, -1, 0);
            }
        }
        catch
        {
            // Best-effort memory trim; never fault background tray residence.
        }
    }

    /// <summary>Open an existing local folder in Windows Explorer.</summary>
    public static bool OpenFolderInExplorer(string? path)
    {
        if (string.IsNullOrWhiteSpace(path) || !Directory.Exists(path))
        {
            return false;
        }
        try
        {
            Process.Start(new ProcessStartInfo
            {
                FileName = "explorer.exe",
                Arguments = $"\"{path}\"",
                UseShellExecute = true,
            });
            return true;
        }
        catch
        {
            return false;
        }
    }

    private static double GetDpiScale(nint hwnd)
    {
        uint dpi = hwnd != 0 ? GetDpiForWindow(hwnd) : 96u;
        return dpi == 0 ? 1.0 : dpi / 96.0;
    }

    private static nint MinSizeSubclassProc(
        nint hWnd,
        uint uMsg,
        nuint wParam,
        nint lParam,
        nuint uIdSubclass,
        nuint dwRefData)
    {
        if (uMsg == WmGetMinMaxInfo && lParam != 0 && Subclasses.TryGetValue(hWnd, out MinSizeEntry? entry))
        {
            double scale = GetDpiScale(hWnd);
            unsafe
            {
                MINMAXINFO* mmi = (MINMAXINFO*)lParam;
                mmi->ptMinTrackSize.X = Math.Max(mmi->ptMinTrackSize.X, (int)Math.Round(entry.MinWidthDip * scale));
                mmi->ptMinTrackSize.Y = Math.Max(mmi->ptMinTrackSize.Y, (int)Math.Round(entry.MinHeightDip * scale));
            }
        }
        else if (uMsg == WmNcDestroy)
        {
            if (Subclasses.TryRemove(hWnd, out MinSizeEntry? removed))
            {
                RemoveWindowSubclass(hWnd, removed.Callback, MinSizeSubclassId);
            }
        }

        return DefSubclassProc(hWnd, uMsg, wParam, lParam);
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct POINT
    {
        public int X;
        public int Y;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct MINMAXINFO
    {
        public POINT ptReserved;
        public POINT ptMaxSize;
        public POINT ptMaxPosition;
        public POINT ptMinTrackSize;
        public POINT ptMaxTrackSize;
    }

    [DllImport("comctl32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool SetWindowSubclass(
        nint hWnd,
        SubclassProc pfnSubclass,
        nuint uIdSubclass,
        nuint dwRefData);

    [DllImport("comctl32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool RemoveWindowSubclass(
        nint hWnd,
        SubclassProc pfnSubclass,
        nuint uIdSubclass);

    [DllImport("comctl32.dll")]
    private static extern nint DefSubclassProc(
        nint hWnd,
        uint uMsg,
        nuint wParam,
        nint lParam);

    [DllImport("user32.dll")]
    private static extern uint GetDpiForWindow(nint hWnd);

    [DllImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool IsIconic(nint hWnd);

    [DllImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool ShowWindow(nint hWnd, int nCmdShow);

    [DllImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool SetForegroundWindow(nint hWnd);

    [DllImport("kernel32.dll")]
    private static extern nint GetCurrentProcess();

    [DllImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool K32EmptyWorkingSet(nint hProcess);

    [DllImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool SetProcessWorkingSetSizeEx(
        nint hProcess,
        nint dwMinimumWorkingSetSize,
        nint dwMaximumWorkingSetSize,
        uint flags);
}
