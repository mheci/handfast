# Handfast

Handfast connects a user's desktop with nearby phones, tablets, and computers on the local network so paired peers can share files, mirror notifications and messages, and control media and input without a cloud relay.

## Language

### Peers & Trust

**Device**:
A desktop, phone, or tablet participating in local-network discovery and peer-to-peer interaction.
_Avoid_: Node, endpoint, client, host machine

**Identity**:
A **Device**'s self-declared profile, carrying its stable identifier, display name, form factor, and advertised **Capabilities**.
_Avoid_: Hello record, profile card, peer metadata

**Pairing**:
The mutual approval workflow by which two **Devices** establish or revoke trust.
_Avoid_: Bonding, linking, enrollment

**Verification Key**:
A short human-comparable code displayed on both **Devices** during **Pairing** to confirm neither peer credential was intercepted.
_Avoid_: PIN code, passkey, pairing token

**Certificate Pin**:
The sole durable trust anchor recorded for a paired **Device**, binding its identifier to one authenticated credential across future **Links**.
_Avoid_: Trust flag, paired boolean, device key

### Links, Sessions & Transfers

**Link**:
An authenticated connection between two **Devices** over which **Packets** travel; an unpaired **Link** is restricted exclusively to **Pairing** traffic.
_Avoid_: Socket, channel, tunnel

**Session**:
The active runtime scope for one paired **Device** with an open **Link**, supervising its enabled **Plugins** and active **Payload Transfers**.
_Avoid_: Connection context, peer actor, device worker

**Packet**:
A discrete typed protocol message exchanged between **Devices** across a **Link**.
_Avoid_: Frame, datagram, event envelope

**Payload Transfer**:
A dedicated encrypted bulk stream accompanying a **Packet** to move a file or media attachment between paired **Devices**.
_Avoid_: Attachment stream, sideband upload, blob copy

### Plugins & Host Integration

**Capability**:
A named inbound or outbound **Packet** type advertised in a **Device**'s **Identity** when the required **Plugin** and **Desktop Adapter** are available.
_Avoid_: Permission, scope, feature flag

**Plugin**:
A self-contained feature within a **Session** that fulfils a family of **Capabilities**, such as clipboard sync, notifications, media control, or file sharing.
_Avoid_: Extension, addon, handler

**Plugin Configuration**:
Host-owned policy and allowlists governing opt-in **Plugins**, including permitted remote commands, notification source filters, and shared contact directories.
_Avoid_: Preferences blob, runtime flags, feature settings

**Plugin Override**:
A persisted global or per-**Device** rule that explicitly enables or disables a **Plugin** relative to its host default.
_Avoid_: Toggle state, mask, inclusion flag

**Desktop Adapter**:
A host operating-system integration—such as clipboard, notifications, media playback, volume, input injection, or file storage—through which **Plugins** interact with the local desktop.
_Avoid_: Driver, OS hook, platform bridge

**Desktop Change Watch**:
An OS-pushed change notification stream (such as Win32 `WM_CLIPBOARDUPDATE` and `WM_POWERBROADCAST`) that wakes active **Sessions** immediately when host clipboard or power state changes so idle polling timers can sleep.
_Avoid_: Poll hook, event pump, background listener

**Control Channel**:
The same-user local communication path through which the command-line tool and desktop studio inspect status, stream telemetry, and issue commands to the running daemon.
_Avoid_: Admin socket, management bus, RPC pipe

**Autostart Registration**:
The per-user login entry that starts the daemon inside the user's interactive desktop session at sign-in.
_Avoid_: System daemon, startup job, background agent
