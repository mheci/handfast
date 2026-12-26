using Handfast.WinUI.Controls;
using Microsoft.UI;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using System.Collections.Concurrent;
using System.Diagnostics;
using System.IO;
using System.Runtime;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using Windows.Graphics;
using Color = Windows.UI.Color;

namespace Handfast.WinUI.Interop;

/// <summary>
/// Resolved WinUI 3 <see cref="AppWindowTitleBar"/> foreground and caption-button colors.
/// </summary>
public readonly record struct TitleBarColors(
    Color ForegroundColor,
    Color InactiveForegroundColor,
    Color ButtonForegroundColor,
    Color ButtonBackgroundColor,
    Color ButtonHoverForegroundColor,
    Color ButtonHoverBackgroundColor,
    Color ButtonPressedForegroundColor,
    Color ButtonPressedBackgroundColor,
    Color ButtonInactiveForegroundColor,
    Color ButtonInactiveBackgroundColor);

/// <summary>
/// Pure theme resolver for WinUI 3 extended title-bar caption buttons so Minimize, Maximize,
/// and Close glyphs maintain high contrast across Light, Dark, Follow-System, and High-Contrast modes.
/// </summary>
public static class TitleBarPalette
{
    /// <summary>
    /// Resolve the effective Light/Dark theme from the window's requested and actual themes.
    /// </summary>
    public static ElementTheme ResolveEffectiveTheme(ElementTheme requested, ElementTheme actual) =>
        requested switch
        {
            ElementTheme.Light => ElementTheme.Light,
            ElementTheme.Dark => ElementTheme.Dark,
            _ => actual == ElementTheme.Light ? ElementTheme.Light : ElementTheme.Dark,
        };

    /// <summary>
    /// Compute Fluent 2 title-bar caption button colors for <paramref name="effectiveTheme"/>,
    /// returning <see langword="null"/> in Windows High Contrast mode so OS contrast colors apply.
    /// </summary>
    public static TitleBarColors? Resolve(ElementTheme effectiveTheme, bool highContrast)
    {
        if (highContrast)
        {
            return null;
        }

        if (effectiveTheme == ElementTheme.Light)
        {
            return new TitleBarColors(
                ForegroundColor: Color.FromArgb(0xFF, 0x1A, 0x1A, 0x1A),
                InactiveForegroundColor: Color.FromArgb(0x88, 0x1A, 0x1A, 0x1A),
                ButtonForegroundColor: Color.FromArgb(0xFF, 0x1A, 0x1A, 0x1A),
                ButtonBackgroundColor: Colors.Transparent,
                ButtonHoverForegroundColor: Colors.Black,
                ButtonHoverBackgroundColor: Color.FromArgb(0x0F, 0x00, 0x00, 0x00),
                ButtonPressedForegroundColor: Color.FromArgb(0xA6, 0x00, 0x00, 0x00),
                ButtonPressedBackgroundColor: Color.FromArgb(0x0A, 0x00, 0x00, 0x00),
                ButtonInactiveForegroundColor: Color.FromArgb(0x88, 0x1A, 0x1A, 0x1A),
                ButtonInactiveBackgroundColor: Colors.Transparent);
        }

        return new TitleBarColors(
            ForegroundColor: Colors.White,
            InactiveForegroundColor: Color.FromArgb(0x88, 0xFF, 0xFF, 0xFF),
            ButtonForegroundColor: Colors.White,
            ButtonBackgroundColor: Colors.Transparent,
            ButtonHoverForegroundColor: Colors.White,
            ButtonHoverBackgroundColor: Color.FromArgb(0x14, 0xFF, 0xFF, 0xFF),
            ButtonPressedForegroundColor: Color.FromArgb(0xC8, 0xFF, 0xFF, 0xFF),
            ButtonPressedBackgroundColor: Color.FromArgb(0x0B, 0xFF, 0xFF, 0xFF),
            ButtonInactiveForegroundColor: Color.FromArgb(0x88, 0xFF, 0xFF, 0xFF),
            ButtonInactiveBackgroundColor: Colors.Transparent);
    }
}

/// <summary>
/// Win32 / AppWindow interop helpers for WinUI 3 window sizing, icon setup,
/// title-bar caption theming, single-instance activation, close-to-tray hide/show,
/// and WinRT picker HWND wiring.
/// </summary>
public static partial class WindowInterop
{
    private const uint WmGetMinMaxInfo = 0x0024;
    private const uint WmNcDestroy = 0x0082;
    private const int SwRestore = 9;
    private const int SwShow = 5;
    private const int DwmwaUseImmersiveDarkMode = 20;
    private const int DwmwaUseImmersiveDarkModeBefore20H1 = 19;
    private const nuint MinSizeSubclassId = 0x4846_4D49; // "HFMI"

    private readonly record struct MinSizeEntry(int MinWidthDip, int MinHeightDip);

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

    /// <summary>
    /// Synchronize the WinUI 3 <see cref="AppWindowTitleBar"/> caption button colors and Win32 DWM
    /// dark/light frame attribute so window controls never blend into the title bar when switching
    /// between Dark, Light, and Follow-System themes.
    /// </summary>
    public static void ApplyTitleBarTheme(Window window, ElementTheme requestedTheme, ElementTheme actualTheme)
    {
        ElementTheme effective = TitleBarPalette.ResolveEffectiveTheme(requestedTheme, actualTheme);
        bool useDarkMode = effective != ElementTheme.Light;

        nint hwnd = GetHwnd(window);
        if (hwnd != 0)
        {
            int darkValue = useDarkMode ? 1 : 0;
            int hr = DwmSetWindowAttribute(hwnd, DwmwaUseImmersiveDarkMode, ref darkValue, sizeof(int));
            if (hr != 0)
            {
                _ = DwmSetWindowAttribute(hwnd, DwmwaUseImmersiveDarkModeBefore20H1, ref darkValue, sizeof(int));
            }
        }

        if (!AppWindowTitleBar.IsCustomizationSupported())
        {
            return;
        }

        AppWindowTitleBar titleBar = GetAppWindow(window).TitleBar;
        TitleBarColors? colors = TitleBarPalette.Resolve(effective, SemanticPalette.IsHighContrast);
        if (colors is TitleBarColors c)
        {
            titleBar.BackgroundColor = Colors.Transparent;
            titleBar.InactiveBackgroundColor = Colors.Transparent;
            titleBar.ForegroundColor = c.ForegroundColor;
            titleBar.InactiveForegroundColor = c.InactiveForegroundColor;
            titleBar.ButtonForegroundColor = c.ButtonForegroundColor;
            titleBar.ButtonBackgroundColor = c.ButtonBackgroundColor;
            titleBar.ButtonHoverForegroundColor = c.ButtonHoverForegroundColor;
            titleBar.ButtonHoverBackgroundColor = c.ButtonHoverBackgroundColor;
            titleBar.ButtonPressedForegroundColor = c.ButtonPressedForegroundColor;
            titleBar.ButtonPressedBackgroundColor = c.ButtonPressedBackgroundColor;
            titleBar.ButtonInactiveForegroundColor = c.ButtonInactiveForegroundColor;
            titleBar.ButtonInactiveBackgroundColor = c.ButtonInactiveBackgroundColor;
        }
        else
        {
            titleBar.BackgroundColor = null;
            titleBar.InactiveBackgroundColor = null;
            titleBar.ForegroundColor = null;
            titleBar.InactiveForegroundColor = null;
            titleBar.ButtonForegroundColor = null;
            titleBar.ButtonBackgroundColor = null;
            titleBar.ButtonHoverForegroundColor = null;
            titleBar.ButtonHoverBackgroundColor = null;
            titleBar.ButtonPressedForegroundColor = null;
            titleBar.ButtonPressedBackgroundColor = null;
            titleBar.ButtonInactiveForegroundColor = null;
            titleBar.ButtonInactiveBackgroundColor = null;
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

        nint procPtr;
        unsafe
        {
            delegate* unmanaged[Stdcall]<nint, uint, nuint, nint, nuint, nuint, nint> fn = &MinSizeSubclassProc;
            procPtr = (nint)fn;
        }

        if (Subclasses.TryRemove(hwnd, out _))
        {
            RemoveWindowSubclass(hwnd, procPtr, MinSizeSubclassId);
        }

        Subclasses[hwnd] = new MinSizeEntry(minWidthDip, minHeightDip);
        if (!SetWindowSubclass(hwnd, procPtr, MinSizeSubclassId, 0))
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

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvStdcall)])]
    private static unsafe nint MinSizeSubclassProc(
        nint hWnd,
        uint uMsg,
        nuint wParam,
        nint lParam,
        nuint uIdSubclass,
        nuint dwRefData)
    {
        if (uMsg == WmGetMinMaxInfo && lParam != 0 && Subclasses.TryGetValue(hWnd, out MinSizeEntry entry))
        {
            double scale = GetDpiScale(hWnd);
            MINMAXINFO* mmi = (MINMAXINFO*)lParam;
            mmi->ptMinTrackSize.X = Math.Max(mmi->ptMinTrackSize.X, (int)Math.Round(entry.MinWidthDip * scale));
            mmi->ptMinTrackSize.Y = Math.Max(mmi->ptMinTrackSize.Y, (int)Math.Round(entry.MinHeightDip * scale));
        }
        else if (uMsg == WmNcDestroy)
        {
            if (Subclasses.TryRemove(hWnd, out _))
            {
                delegate* unmanaged[Stdcall]<nint, uint, nuint, nint, nuint, nuint, nint> fn = &MinSizeSubclassProc;
                RemoveWindowSubclass(hWnd, (nint)fn, MinSizeSubclassId);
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

    [LibraryImport("comctl32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool SetWindowSubclass(
        nint hWnd,
        nint pfnSubclass,
        nuint uIdSubclass,
        nuint dwRefData);

    [LibraryImport("comctl32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool RemoveWindowSubclass(
        nint hWnd,
        nint pfnSubclass,
        nuint uIdSubclass);

    [LibraryImport("comctl32.dll")]
    private static partial nint DefSubclassProc(
        nint hWnd,
        uint uMsg,
        nuint wParam,
        nint lParam);

    [LibraryImport("user32.dll")]
    private static partial uint GetDpiForWindow(nint hWnd);

    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool IsIconic(nint hWnd);

    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool ShowWindow(nint hWnd, int nCmdShow);

    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool SetForegroundWindow(nint hWnd);

    [LibraryImport("kernel32.dll")]
    private static partial nint GetCurrentProcess();

    [LibraryImport("dwmapi.dll")]
    private static partial int DwmSetWindowAttribute(
        nint hwnd,
        int dwAttribute,
        ref int pvAttribute,
        int cbAttribute);

    [LibraryImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool K32EmptyWorkingSet(nint hProcess);

    [LibraryImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool SetProcessWorkingSetSizeEx(
        nint hProcess,
        nint dwMinimumWorkingSetSize,
        nint dwMaximumWorkingSetSize,
        uint flags);
}
