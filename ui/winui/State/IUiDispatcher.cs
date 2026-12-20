using Microsoft.UI.Dispatching;

namespace Handfast.WinUI.State;

/// <summary>
/// Abstract repeating timer scheduled on an <see cref="IUiDispatcher"/>.
/// </summary>
public interface IUiTimer
{
    TimeSpan Interval { get; set; }
    bool IsRunning { get; }
    event Action? Tick;
    void Start();
    void Stop();
}

/// <summary>
/// UI-thread marshaling and repeating timer seam allowing <see cref="AppController"/>
/// to run identically on a live WinUI 3 <see cref="DispatcherQueue"/> or synchronously in headless tests.
/// </summary>
public interface IUiDispatcher
{
    bool HasThreadAccess { get; }
    void Enqueue(Action action);
    IUiTimer CreateRepeatingTimer(TimeSpan interval);
    /// <summary>
    /// Create a repeating timer for background polling that does not wake the WinUI XAML UI thread
    /// when a poll produces no UI state changes (maps to <see cref="ManualUiTimer"/> in headless tests).
    /// </summary>
    IUiTimer CreateBackgroundTimer(TimeSpan interval);
}

/// <summary>
/// Production <see cref="IUiDispatcher"/> adapter backed by WinUI 3 <see cref="DispatcherQueue"/>.
/// </summary>
public sealed class WinUiDispatcher : IUiDispatcher
{
    private readonly DispatcherQueue _queue;

    public WinUiDispatcher()
        : this(DispatcherQueue.GetForCurrentThread())
    {
    }

    public WinUiDispatcher(DispatcherQueue queue)
    {
        _queue = queue ?? throw new InvalidOperationException("WinUiDispatcher requires an active WinUI DispatcherQueue.");
    }

    public bool HasThreadAccess => _queue.HasThreadAccess;

    public void Enqueue(Action action)
    {
        if (_queue.HasThreadAccess)
        {
            action();
        }
        else
        {
            _queue.TryEnqueue(() => action());
        }
    }

    public IUiTimer CreateRepeatingTimer(TimeSpan interval) =>
        new WinUiTimer(_queue, interval);

    public IUiTimer CreateBackgroundTimer(TimeSpan interval) =>
        new BackgroundPollTimer(interval);

    private sealed class WinUiTimer : IUiTimer
    {
        private readonly DispatcherQueueTimer _timer;

        public WinUiTimer(DispatcherQueue queue, TimeSpan interval)
        {
            _timer = queue.CreateTimer();
            _timer.IsRepeating = true;
            _timer.Interval = interval;
            _timer.Tick += (_, _) => Tick?.Invoke();
        }

        public TimeSpan Interval
        {
            get => _timer.Interval;
            set => _timer.Interval = value;
        }

        public bool IsRunning => _timer.IsRunning;

        public event Action? Tick;

        public void Start() => _timer.Start();
        public void Stop() => _timer.Stop();
    }

    /// <summary>
    /// Dedicated kernel-wait background timer (<c>IsBackground = true</c>) that executes periodic
    /// snapshot polls off the WinUI XAML UI thread and without waking .NET ThreadPool workers.
    /// </summary>
    private sealed class BackgroundPollTimer : IUiTimer
    {
        private readonly AutoResetEvent _signal = new(false);
        private readonly object _gate = new();
        private Thread? _thread;
        private int _intervalMs;
        private volatile bool _running;
        private volatile bool _shortenedWake;

        public BackgroundPollTimer(TimeSpan interval)
        {
            _intervalMs = ClampIntervalMs(interval);
        }

        public TimeSpan Interval
        {
            get => TimeSpan.FromMilliseconds(Volatile.Read(ref _intervalMs));
            set
            {
                int nextMs = ClampIntervalMs(value);
                int prevMs = Interlocked.Exchange(ref _intervalMs, nextMs);
                if (_running && nextMs < prevMs)
                {
                    _shortenedWake = true;
                    _signal.Set();
                }
            }
        }

        public bool IsRunning => _running;

        public event Action? Tick;

        public void Start()
        {
            lock (_gate)
            {
                _running = true;
                if (_thread is null)
                {
                    _thread = new Thread(RunLoop)
                    {
                        IsBackground = true,
                        Name = "Handfast.PollTimer",
                    };
                    _thread.Start();
                }
                _signal.Set();
            }
        }

        public void Stop()
        {
            _running = false;
            _signal.Set();
        }

        private void RunLoop()
        {
            while (true)
            {
                if (!_running)
                {
                    _signal.WaitOne();
                    continue;
                }

                int waitMs = Volatile.Read(ref _intervalMs);
                bool signaled = _signal.WaitOne(waitMs);
                if (!_running)
                {
                    continue;
                }
                if (signaled && _shortenedWake)
                {
                    _shortenedWake = false;
                    continue;
                }

                try
                {
                    Tick?.Invoke();
                }
                catch
                {
                    // Never terminate the background poll loop on transient observer errors.
                }
            }
        }

        private static int ClampIntervalMs(TimeSpan interval)
        {
            double ms = interval.TotalMilliseconds;
            if (!double.IsFinite(ms) || ms < 50.0)
            {
                return 50;
            }
            return ms > 300_000.0 ? 300_000 : (int)Math.Round(ms);
        }
    }
}

/// <summary>
/// Deterministic synchronous <see cref="IUiDispatcher"/> adapter for headless unit tests.
/// Exposes created <see cref="ManualUiTimer"/> instances so tests can advance poll and tray ticks explicitly.
/// </summary>
public sealed class ImmediateUiDispatcher : IUiDispatcher
{
    private readonly List<ManualUiTimer> _timers = [];

    public IReadOnlyList<ManualUiTimer> Timers => _timers;

    public bool HasThreadAccess => true;

    public void Enqueue(Action action) => action();

    public IUiTimer CreateRepeatingTimer(TimeSpan interval)
    {
        var timer = new ManualUiTimer(interval);
        _timers.Add(timer);
        return timer;
    }

    public IUiTimer CreateBackgroundTimer(TimeSpan interval) =>
        CreateRepeatingTimer(interval);
}

/// <summary>
/// Manually-stepped repeating timer created by <see cref="ImmediateUiDispatcher"/>.
/// </summary>
public sealed class ManualUiTimer : IUiTimer
{
    public ManualUiTimer(TimeSpan interval)
    {
        Interval = interval;
    }

    public TimeSpan Interval { get; set; }
    public bool IsRunning { get; private set; }

    public event Action? Tick;

    public void Start() => IsRunning = true;
    public void Stop() => IsRunning = false;

    public void FireTick()
    {
        if (IsRunning)
        {
            Tick?.Invoke();
        }
    }
}
