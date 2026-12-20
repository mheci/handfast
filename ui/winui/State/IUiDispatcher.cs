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
