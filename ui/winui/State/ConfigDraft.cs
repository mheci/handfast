using Handfast.WinUI.Interop;
using System.IO;

namespace Handfast.WinUI.State;

/// <summary>
/// Mutable row item used inside <see cref="ConfigDraft"/> for inline editing of <c>[runcommand]</c> entries.
/// </summary>
public sealed class EditableRunCommand
{
    public string Key { get; set; } = string.Empty;
    public string Name { get; set; } = string.Empty;
    public string Command { get; set; } = string.Empty;
}

/// <summary>
/// Dirty-latched configuration editor draft mirroring <see cref="DaemonConfigSnapshot"/>.
/// Background 1-second snapshot polls never overwrite unsaved edits while <see cref="Dirty"/> is <c>true</c>,
/// and <c>Save &amp; Apply</c> keeps <see cref="Dirty"/> latched until the daemon confirms validation succeeded.
/// </summary>
public sealed class ConfigDraft
{
    private DaemonConfigSnapshot? _lastLoadedSnapshot;

    public bool Loaded { get; private set; }
    public bool Dirty { get; set; }

    public string DeviceName { get; set; } = string.Empty;
    public string IncomingDir { get; set; } = string.Empty;
    public string ContactsDirectory { get; set; } = string.Empty;
    public bool MmTelephonyEnabled { get; set; }

    public List<EditableRunCommand> RunCommands { get; } = [];
    public string NewCmdKey { get; set; } = string.Empty;
    public string NewCmdName { get; set; } = string.Empty;
    public string NewCmdCommand { get; set; } = string.Empty;

    public List<string> SendNotificationsApps { get; } = [];
    public string NewNotifApp { get; set; } = string.Empty;

    public void LoadFrom(DaemonConfigSnapshot cfg)
    {
        Loaded = true;
        Dirty = false;
        _lastLoadedSnapshot = cfg;
        DeviceName = cfg.ConfiguredDeviceName ?? string.Empty;
        IncomingDir = cfg.ConfiguredIncomingDir ?? string.Empty;
        ContactsDirectory = cfg.ContactsDirectory ?? string.Empty;
        MmTelephonyEnabled = cfg.MmTelephonyEnabled;

        RunCommands.Clear();
        for (int i = 0; i < cfg.RunCommands.Count; i++)
        {
            RunCommandEntry entry = cfg.RunCommands[i];
            RunCommands.Add(new EditableRunCommand
            {
                Key = entry.Key,
                Name = entry.Name,
                Command = entry.Command,
            });
        }

        SendNotificationsApps.Clear();
        SendNotificationsApps.AddRange(cfg.SendNotificationsApps);
    }

    public void SyncIfClean(DaemonConfigSnapshot cfg)
    {
        if (!Loaded)
        {
            LoadFrom(cfg);
            return;
        }
        if (Dirty || cfg.ContentEquals(_lastLoadedSnapshot))
        {
            return;
        }
        LoadFrom(cfg);
    }

    public void ApplyPickedExecutable(string path)
    {
        if (string.IsNullOrWhiteSpace(path))
        {
            return;
        }
        string trimmed = path.Trim();
        NewCmdCommand = trimmed.Contains(' ') ? $"\"{trimmed}\"" : trimmed;

        string stem = Path.GetFileNameWithoutExtension(trimmed);
        if (!string.IsNullOrWhiteSpace(stem))
        {
            if (string.IsNullOrWhiteSpace(NewCmdKey))
            {
                NewCmdKey = stem.ToLowerInvariant();
            }
            if (string.IsNullOrWhiteSpace(NewCmdName))
            {
                NewCmdName = stem;
            }
        }
        Dirty = true;
    }

    public bool TryAddNewRunCommand()
    {
        string key = (NewCmdKey ?? string.Empty).Trim();
        string cmd = (NewCmdCommand ?? string.Empty).Trim();
        if (string.IsNullOrEmpty(key) || string.IsNullOrEmpty(cmd))
        {
            return false;
        }

        string displayName = (NewCmdName ?? string.Empty).Trim();
        if (string.IsNullOrEmpty(displayName))
        {
            displayName = key;
        }

        RunCommands.Add(new EditableRunCommand
        {
            Key = key,
            Name = displayName,
            Command = cmd,
        });

        NewCmdKey = string.Empty;
        NewCmdName = string.Empty;
        NewCmdCommand = string.Empty;
        Dirty = true;
        return true;
    }

    public bool TryAddNotificationApp()
    {
        string candidate = (NewNotifApp ?? string.Empty).Trim();
        if (string.IsNullOrEmpty(candidate))
        {
            return false;
        }

        bool exists = SendNotificationsApps.Any(
            app => string.Equals(app, candidate, StringComparison.OrdinalIgnoreCase));
        NewNotifApp = string.Empty;

        if (!exists)
        {
            SendNotificationsApps.Add(candidate);
            Dirty = true;
            return true;
        }
        return false;
    }

    public SaveConfigRequest ToSaveRequest()
    {
        string? devName = string.IsNullOrWhiteSpace(DeviceName) ? null : DeviceName.Trim();
        string? incDir = string.IsNullOrWhiteSpace(IncomingDir) ? null : IncomingDir.Trim();
        string? contactsDir = string.IsNullOrWhiteSpace(ContactsDirectory) ? null : ContactsDirectory.Trim();

        var commands = new List<RunCommandEntry>(RunCommands.Count);
        foreach (EditableRunCommand row in RunCommands)
        {
            string k = (row.Key ?? string.Empty).Trim();
            string c = (row.Command ?? string.Empty).Trim();
            if (string.IsNullOrEmpty(k) || string.IsNullOrEmpty(c))
            {
                continue;
            }
            string n = string.IsNullOrWhiteSpace(row.Name) ? k : row.Name.Trim();
            commands.Add(new RunCommandEntry
            {
                Key = k,
                Name = n,
                Command = c,
            });
        }

        return new SaveConfigRequest
        {
            DeviceName = devName,
            IncomingDir = incDir,
            RunCommands = commands,
            SendNotificationsApps = [.. SendNotificationsApps],
            ContactsDirectory = contactsDir,
            MmTelephonyEnabled = MmTelephonyEnabled,
        };
    }
}
