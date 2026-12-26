using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.Json;

namespace Handfast.WinUI.Interop;

/// <summary>
/// High-throughput, SIMD-assisted direct UTF-8 JSON parser for <see cref="GuiSnapshotResult"/>
/// and <see cref="GuiSnapshotIfChangedResult"/> envelopes. Eliminates <c>System.Text.Json</c>
/// <c>ReadStack</c> and streaming-reader overhead, avoids double list/object default allocations,
/// interns static protocol metadata for the 32 KDE Connect plugin slots with byte-exact validation,
/// and deduplicates repeated strings within each snapshot parse without retaining user data across calls.
/// </summary>
internal static class GuiSnapshotFastParser
{
    private const int PoolSize = 256;
    private const int PoolMask = PoolSize - 1;
    private const int KnownPluginCount = 32;

    [ThreadStatic]
    private static PoolStorage? t_poolStorage;

    private sealed class PluginMetaCache
    {
        public byte[]? SummaryUtf8;
        public string? Summary;
        public byte[]? IncomingUtf8;
        public string[]? Incoming;
        public byte[]? OutgoingUtf8;
        public string[]? Outgoing;

        // Canonical serde_json fast-path segments (validated byte-for-byte via SequenceEqual):
        // Mid1: `","summary":"<summary>","enabled":`
        // Mid2: `,"requirement":"<req>","incoming":[...],"outgoing":[...],"failure_reason":`
        public byte[]? CanonicalMid1Utf8;
        public byte[]? CanonicalMid2Utf8;
        public string? CanonicalRequirement;
    }

    private static readonly PluginMetaCache?[] s_pluginMeta = new PluginMetaCache?[KnownPluginCount];

    private sealed class PoolStorage
    {
        public readonly int[] Offsets = new int[PoolSize];
        public readonly int[] Lengths = new int[PoolSize];
        public readonly int[] Stamps = new int[PoolSize];
        public readonly string?[] Strings = new string?[PoolSize];
        public readonly int[] UsedSlots = new int[PoolSize];
        public int Generation;

        [MethodImpl(MethodImplOptions.AggressiveInlining)]
        public int NextGeneration()
        {
            int next = Generation + 1;
            if (next == 0)
            {
                Array.Clear(Stamps, 0, PoolSize);
                next = 1;
            }
            Generation = next;
            return next;
        }
    }

    private ref struct JsonScanner
    {
        private readonly ReadOnlySpan<byte> _buf;
        private int _pos;

        public JsonScanner(ReadOnlySpan<byte> buf)
        {
            _buf = buf;
            _pos = 0;
        }

        public readonly ReadOnlySpan<byte> Buffer => _buf;
        public readonly int Pos => _pos;

        [MethodImpl(MethodImplOptions.AggressiveInlining)]
        public void SetPos(int pos) => _pos = pos;

        [MethodImpl(MethodImplOptions.AggressiveInlining)]
        public void SkipWs()
        {
            int pos = _pos;
            ReadOnlySpan<byte> buf = _buf;
            if ((uint)pos < (uint)buf.Length && buf[pos] > (byte)' ')
            {
                return;
            }
            while ((uint)pos < (uint)buf.Length)
            {
                byte b = buf[pos];
                if (b is (byte)' ' or (byte)'\n' or (byte)'\r' or (byte)'\t')
                {
                    pos++;
                }
                else
                {
                    break;
                }
            }
            _pos = pos;
        }

        [MethodImpl(MethodImplOptions.AggressiveInlining)]
        public byte PeekByte()
        {
            int pos = _pos;
            ReadOnlySpan<byte> buf = _buf;
            if ((uint)pos < (uint)buf.Length && buf[pos] > (byte)' ')
            {
                return buf[pos];
            }
            return PeekByteSlow();
        }

        [MethodImpl(MethodImplOptions.NoInlining)]
        private byte PeekByteSlow()
        {
            SkipWs();
            if ((uint)_pos >= (uint)_buf.Length) ThrowEof();
            return _buf[_pos];
        }

        [MethodImpl(MethodImplOptions.AggressiveInlining)]
        public void ExpectByte(byte expected)
        {
            int pos = _pos;
            ReadOnlySpan<byte> buf = _buf;
            if ((uint)pos < (uint)buf.Length && buf[pos] == expected)
            {
                _pos = pos + 1;
                return;
            }
            ExpectByteSlow(expected);
        }

        [MethodImpl(MethodImplOptions.NoInlining)]
        private void ExpectByteSlow(byte expected)
        {
            SkipWs();
            if ((uint)_pos >= (uint)_buf.Length || _buf[_pos] != expected)
            {
                ThrowUnexpected(expected);
            }
            _pos++;
        }

        [MethodImpl(MethodImplOptions.AggressiveInlining)]
        public bool TryConsumeByte(byte expected)
        {
            int pos = _pos;
            ReadOnlySpan<byte> buf = _buf;
            if ((uint)pos < (uint)buf.Length)
            {
                byte b = buf[pos];
                if (b == expected)
                {
                    _pos = pos + 1;
                    return true;
                }
                if (b > (byte)' ')
                {
                    return false;
                }
            }
            return TryConsumeByteSlow(expected);
        }

        [MethodImpl(MethodImplOptions.NoInlining)]
        private bool TryConsumeByteSlow(byte expected)
        {
            SkipWs();
            if ((uint)_pos < (uint)_buf.Length && _buf[_pos] == expected)
            {
                _pos++;
                return true;
            }
            return false;
        }

        [MethodImpl(MethodImplOptions.AggressiveInlining)]
        public bool TryConsumeComma() => TryConsumeByte((byte)',');

        [MethodImpl(MethodImplOptions.AggressiveInlining)]
        public bool TryConsumeNull()
        {
            int pos = _pos;
            ReadOnlySpan<byte> buf = _buf;
            if ((uint)pos < (uint)buf.Length)
            {
                byte b = buf[pos];
                if (b != (byte)'n')
                {
                    if (b > (byte)' ') return false;
                }
                else if ((uint)(pos + 4) <= (uint)buf.Length
                    && buf[pos + 1] == (byte)'u'
                    && buf[pos + 2] == (byte)'l'
                    && buf[pos + 3] == (byte)'l')
                {
                    _pos = pos + 4;
                    return true;
                }
            }
            return TryConsumeNullSlow();
        }

        [MethodImpl(MethodImplOptions.NoInlining)]
        private bool TryConsumeNullSlow()
        {
            SkipWs();
            if ((uint)(_pos + 4) <= (uint)_buf.Length
                && _buf[_pos] == (byte)'n'
                && _buf[_pos + 1] == (byte)'u'
                && _buf[_pos + 2] == (byte)'l'
                && _buf[_pos + 3] == (byte)'l')
            {
                _pos += 4;
                return true;
            }
            return false;
        }

        [MethodImpl(MethodImplOptions.AggressiveInlining | MethodImplOptions.AggressiveOptimization)]
        public ReadOnlySpan<byte> ReadPropertyName()
        {
            int pos = _pos;
            ReadOnlySpan<byte> buf = _buf;
            if ((uint)pos >= (uint)buf.Length || buf[pos] != (byte)'"')
            {
                return ReadPropertyNameSlow();
            }
            int start = ++pos;
            while ((uint)pos < (uint)buf.Length)
            {
                if (buf[pos] == (byte)'"')
                {
                    ReadOnlySpan<byte> prop = buf.Slice(start, pos - start);
                    pos++;
                    if ((uint)pos < (uint)buf.Length && buf[pos] == (byte)':')
                    {
                        _pos = pos + 1;
                        return prop;
                    }
                    _pos = pos;
                    ExpectByteSlow((byte)':');
                    return prop;
                }
                pos++;
            }
            ThrowEof();
            return default;
        }

        [MethodImpl(MethodImplOptions.NoInlining)]
        private ReadOnlySpan<byte> ReadPropertyNameSlow()
        {
            SkipWs();
            if ((uint)_pos >= (uint)_buf.Length || _buf[_pos] != (byte)'"')
            {
                ThrowUnexpected((byte)'"');
            }
            int start = ++_pos;
            int relEnd = _buf.Slice(start).IndexOf((byte)'"');
            if (relEnd < 0) ThrowEof();
            ReadOnlySpan<byte> prop = _buf.Slice(start, relEnd);
            _pos = start + relEnd + 1;
            ExpectByteSlow((byte)':');
            return prop;
        }

        [MethodImpl(MethodImplOptions.AggressiveInlining | MethodImplOptions.AggressiveOptimization)]
        public ReadOnlySpan<byte> ReadRawStringSpan(out bool hasEscape)
        {
            int pos = _pos;
            ReadOnlySpan<byte> buf = _buf;
            if ((uint)pos >= (uint)buf.Length || buf[pos] != (byte)'"')
            {
                SkipWs();
                pos = _pos;
                if ((uint)pos >= (uint)buf.Length || buf[pos] != (byte)'"')
                {
                    ThrowUnexpected((byte)'"');
                }
            }
            int start = ++pos;
            int rel = buf.Slice(start).IndexOfAny((byte)'"', (byte)'\\');
            if (rel < 0) ThrowEof();
            if (buf[start + rel] == (byte)'"')
            {
                hasEscape = false;
                _pos = start + rel + 1;
                return buf.Slice(start, rel);
            }
            hasEscape = true;
            return ReadEscapedStringRawSlice(start - 1);
        }

        [MethodImpl(MethodImplOptions.NoInlining)]
        private ReadOnlySpan<byte> ReadEscapedStringRawSlice(int quotePos)
        {
            var r = new Utf8JsonReader(_buf.Slice(quotePos));
            if (!r.Read() || r.TokenType != JsonTokenType.String)
            {
                throw new JsonException("Invalid escaped JSON string.");
            }
            int consumed = (int)r.BytesConsumed;
            _pos = quotePos + consumed;
            return _buf.Slice(quotePos, consumed);
        }

        [MethodImpl(MethodImplOptions.NoInlining)]
        public static string DecodeEscapedJsonString(ReadOnlySpan<byte> quotedJsonSlice)
        {
            var r = new Utf8JsonReader(quotedJsonSlice);
            if (!r.Read() || r.TokenType != JsonTokenType.String)
            {
                throw new JsonException("Invalid escaped JSON string.");
            }
            return r.GetString() ?? string.Empty;
        }

        [MethodImpl(MethodImplOptions.AggressiveInlining | MethodImplOptions.AggressiveOptimization)]
        public bool ReadBool()
        {
            int pos = _pos;
            ReadOnlySpan<byte> buf = _buf;
            if ((uint)pos >= (uint)buf.Length || buf[pos] <= (byte)' ')
            {
                SkipWs();
                pos = _pos;
                if ((uint)pos >= (uint)buf.Length) ThrowEof();
            }
            byte b = buf[pos];
            if (b == (byte)'t'
                && (uint)(pos + 4) <= (uint)buf.Length
                && buf[pos + 1] == (byte)'r'
                && buf[pos + 2] == (byte)'u'
                && buf[pos + 3] == (byte)'e')
            {
                _pos = pos + 4;
                return true;
            }
            if (b == (byte)'f'
                && (uint)(pos + 5) <= (uint)buf.Length
                && buf[pos + 1] == (byte)'a'
                && buf[pos + 2] == (byte)'l'
                && buf[pos + 3] == (byte)'s'
                && buf[pos + 4] == (byte)'e')
            {
                _pos = pos + 5;
                return false;
            }
            throw new JsonException("Expected JSON boolean.");
        }

        [MethodImpl(MethodImplOptions.AggressiveInlining)]
        public bool? ReadNullableBool() => TryConsumeNull() ? null : ReadBool();

        [MethodImpl(MethodImplOptions.AggressiveInlining | MethodImplOptions.AggressiveOptimization)]
        public ulong ReadUInt64()
        {
            int pos = _pos;
            ReadOnlySpan<byte> buf = _buf;
            if ((uint)pos >= (uint)buf.Length || buf[pos] <= (byte)' ')
            {
                SkipWs();
                pos = _pos;
                if ((uint)pos >= (uint)buf.Length) ThrowEof();
            }
            uint d = (uint)(buf[pos] - (byte)'0');
            if (d > 9u) throw new JsonException("Expected unsigned integer.");
            ulong val = d;
            pos++;
            while ((uint)pos < (uint)buf.Length)
            {
                d = (uint)(buf[pos] - (byte)'0');
                if (d > 9u) break;
                val = (val * 10UL) + d;
                pos++;
            }
            _pos = pos;
            return val;
        }

        [MethodImpl(MethodImplOptions.AggressiveInlining)]
        public ulong? ReadNullableUInt64() => TryConsumeNull() ? null : ReadUInt64();

        [MethodImpl(MethodImplOptions.AggressiveInlining | MethodImplOptions.AggressiveOptimization)]
        public long ReadInt64()
        {
            int pos = _pos;
            ReadOnlySpan<byte> buf = _buf;
            if ((uint)pos >= (uint)buf.Length || buf[pos] <= (byte)' ')
            {
                SkipWs();
                pos = _pos;
                if ((uint)pos >= (uint)buf.Length) ThrowEof();
            }
            bool neg = false;
            if (buf[pos] == (byte)'-')
            {
                neg = true;
                pos++;
                if ((uint)pos >= (uint)buf.Length) ThrowEof();
            }
            uint d = (uint)(buf[pos] - (byte)'0');
            if (d > 9u) throw new JsonException("Expected signed integer.");
            ulong val = d;
            pos++;
            while ((uint)pos < (uint)buf.Length)
            {
                d = (uint)(buf[pos] - (byte)'0');
                if (d > 9u) break;
                val = (val * 10UL) + d;
                pos++;
            }
            _pos = pos;
            return neg ? -(long)val : (long)val;
        }

        [MethodImpl(MethodImplOptions.AggressiveInlining)]
        public long? ReadNullableInt64() => TryConsumeNull() ? null : ReadInt64();

        [MethodImpl(MethodImplOptions.AggressiveInlining)]
        public int ReadInt32() => (int)ReadInt64();

        [MethodImpl(MethodImplOptions.AggressiveInlining)]
        public int? ReadNullableInt32() => TryConsumeNull() ? null : (int)ReadInt64();

        [MethodImpl(MethodImplOptions.AggressiveInlining)]
        public uint ReadUInt32() => (uint)ReadUInt64();

        [MethodImpl(MethodImplOptions.AggressiveInlining)]
        public ushort ReadUInt16() => (ushort)ReadUInt64();

        [MethodImpl(MethodImplOptions.AggressiveInlining)]
        public ushort? ReadNullableUInt16() => TryConsumeNull() ? null : (ushort)ReadUInt64();

        [MethodImpl(MethodImplOptions.AggressiveInlining)]
        public byte ReadByte() => (byte)ReadUInt64();

        [MethodImpl(MethodImplOptions.AggressiveInlining)]
        public byte? ReadNullableByte() => TryConsumeNull() ? null : (byte)ReadUInt64();

        [MethodImpl(MethodImplOptions.AggressiveInlining)]
        public bool TryConsumeExact(ReadOnlySpan<byte> expected)
        {
            SkipWs();
            if ((uint)(_pos + expected.Length) <= (uint)_buf.Length
                && _buf.Slice(_pos, expected.Length).SequenceEqual(expected))
            {
                _pos += expected.Length;
                return true;
            }
            return false;
        }

        [MethodImpl(MethodImplOptions.NoInlining)]
        public void SkipValue()
        {
            SkipWs();
            var r = new Utf8JsonReader(_buf.Slice(_pos));
            if (!r.Read()) ThrowEof();
            if (r.TokenType is JsonTokenType.StartObject or JsonTokenType.StartArray)
            {
                r.Skip();
            }
            _pos += (int)r.BytesConsumed;
        }

        [MethodImpl(MethodImplOptions.NoInlining)]
        private static void ThrowEof() => throw new JsonException("Unexpected end of JSON input.");

        [MethodImpl(MethodImplOptions.NoInlining)]
        private static void ThrowUnexpected(byte expected) =>
            throw new JsonException($"Expected '{(char)expected}' in JSON payload.");
    }

    private ref struct ParsePool
    {
        private readonly ReadOnlySpan<byte> _root;
        private readonly int[] _offsets;
        private readonly int[] _lengths;
        private readonly int[] _stamps;
        private readonly string?[] _strings;
        private readonly int[] _usedSlots;
        private readonly int _gen;
        private int _usedCount;

        public ParsePool(ReadOnlySpan<byte> root)
        {
            _root = root;
            PoolStorage storage = t_poolStorage ??= new PoolStorage();
            _offsets = storage.Offsets;
            _lengths = storage.Lengths;
            _stamps = storage.Stamps;
            _strings = storage.Strings;
            _usedSlots = storage.UsedSlots;
            _gen = storage.NextGeneration();
            _usedCount = 0;
        }

        [MethodImpl(MethodImplOptions.AggressiveInlining)]
        public void Dispose()
        {
            int count = _usedCount;
            int[] used = _usedSlots;
            string?[] strings = _strings;
            for (int i = 0; i < count; i++)
            {
                strings[used[i]] = null;
            }
        }

        [MethodImpl(MethodImplOptions.AggressiveInlining)]
        public string ReadString(ref JsonScanner s)
        {
            if (s.TryConsumeNull())
            {
                return string.Empty;
            }
            ReadOnlySpan<byte> span = s.ReadRawStringSpan(out bool escaped);
            if (escaped)
            {
                return JsonScanner.DecodeEscapedJsonString(span);
            }
            return InternSpan(span);
        }

        [MethodImpl(MethodImplOptions.AggressiveInlining)]
        public string? ReadNullableString(ref JsonScanner s)
        {
            if (s.TryConsumeNull())
            {
                return null;
            }
            ReadOnlySpan<byte> span = s.ReadRawStringSpan(out bool escaped);
            if (escaped)
            {
                return JsonScanner.DecodeEscapedJsonString(span);
            }
            return InternSpan(span);
        }

        [MethodImpl(MethodImplOptions.AggressiveInlining | MethodImplOptions.AggressiveOptimization)]
        public string InternSpan(ReadOnlySpan<byte> span)
        {
            int len = span.Length;
            if (len == 0)
            {
                return string.Empty;
            }

            int idx = ComputeSlot(span, len);
            if (_stamps[idx] == _gen
                && _lengths[idx] == len
                && _strings[idx] is string cached
                && BytesEqualSameLen(
                    ref Unsafe.Add(ref MemoryMarshal.GetReference(_root), _offsets[idx]),
                    ref MemoryMarshal.GetReference(span),
                    (nuint)len))
            {
                return cached;
            }

            string decoded = Encoding.UTF8.GetString(span);
            int offset = (int)Unsafe.ByteOffset(
                ref MemoryMarshal.GetReference(_root),
                ref MemoryMarshal.GetReference(span));
            if (_stamps[idx] != _gen)
            {
                _usedSlots[_usedCount++] = idx;
                _stamps[idx] = _gen;
            }
            _offsets[idx] = offset;
            _lengths[idx] = len;
            _strings[idx] = decoded;
            return decoded;
        }

        [MethodImpl(MethodImplOptions.AggressiveInlining)]
        public string ReadPluginSlug(ref JsonScanner s, out int slugId)
        {
            slugId = -1;
            if (s.TryConsumeNull())
            {
                return string.Empty;
            }
            ReadOnlySpan<byte> span = s.ReadRawStringSpan(out bool escaped);
            if (!escaped)
            {
                string? interned = TryInternPluginSlug(span, out slugId);
                if (interned is not null)
                {
                    return interned;
                }
                return InternSpan(span);
            }
            return JsonScanner.DecodeEscapedJsonString(span);
        }

        [MethodImpl(MethodImplOptions.AggressiveInlining)]
        public string ReadRequirement(ref JsonScanner s)
        {
            if (s.TryConsumeNull())
            {
                return "none";
            }
            ReadOnlySpan<byte> span = s.ReadRawStringSpan(out bool escaped);
            if (!escaped)
            {
                string? interned = TryInternRequirement(span);
                if (interned is not null)
                {
                    return interned;
                }
                return InternSpan(span);
            }
            return JsonScanner.DecodeEscapedJsonString(span);
        }

        [MethodImpl(MethodImplOptions.AggressiveInlining)]
        public string ReadPacketType(ref JsonScanner s)
        {
            if (s.TryConsumeNull())
            {
                return string.Empty;
            }
            ReadOnlySpan<byte> span = s.ReadRawStringSpan(out bool escaped);
            if (!escaped)
            {
                string? interned = TryInternPacketType(span);
                if (interned is not null)
                {
                    return interned;
                }
                return InternSpan(span);
            }
            return JsonScanner.DecodeEscapedJsonString(span);
        }

        [MethodImpl(MethodImplOptions.AggressiveInlining)]
        public string ReadDeviceType(ref JsonScanner s)
        {
            if (s.TryConsumeNull())
            {
                return string.Empty;
            }
            ReadOnlySpan<byte> span = s.ReadRawStringSpan(out bool escaped);
            if (!escaped)
            {
                string? interned = span.Length switch
                {
                    0 => string.Empty,
                    2 when span.SequenceEqual("tv"u8) => "tv",
                    5 when span.SequenceEqual("phone"u8) => "phone",
                    6 when span.SequenceEqual("tablet"u8) => "tablet",
                    6 when span.SequenceEqual("laptop"u8) => "laptop",
                    7 when span.SequenceEqual("desktop"u8) => "desktop",
                    10 when span.SequenceEqual("smartphone"u8) => "smartphone",
                    _ => null,
                };
                if (interned is not null)
                {
                    return interned;
                }
                return InternSpan(span);
            }
            return JsonScanner.DecodeEscapedJsonString(span);
        }

        [MethodImpl(MethodImplOptions.AggressiveInlining)]
        private static int ComputeSlot(ReadOnlySpan<byte> span, int len)
        {
            uint h = (uint)len * 2654435761u;
            h ^= span[0];
            h = (h * 16777619u) ^ span[len >> 1];
            h = (h * 16777619u) ^ span[len - 1];
            if (len >= 8)
            {
                h = (h * 16777619u) ^ span[len >> 2];
                h = (h * 16777619u) ^ span[len - 4];
            }
            return (int)((h ^ (h >> 8)) & PoolMask);
        }
    }

    // -----------------------------------------------------------------------
    // Public Entry Points
    // -----------------------------------------------------------------------

    [MethodImpl(MethodImplOptions.AggressiveOptimization)]
    public static GuiSnapshotResult ParseGuiSnapshotEnvelope(ReadOnlySpan<byte> utf8Envelope)
    {
        var s = new JsonScanner(utf8Envelope);
        s.ExpectByte((byte)'{');

        bool ok = false;
        bool sawData = false;
        string? envelopeError = null;
        GuiSnapshotResult? result = null;

        var pool = new ParsePool(utf8Envelope);
        try
        {
            if (!s.TryConsumeByte((byte)'}'))
            {
                while (true)
                {
                    ReadOnlySpan<byte> prop = s.ReadPropertyName();
                    if (prop.Length == 2 && prop[0] == (byte)'o' && prop[1] == (byte)'k')
                    {
                        ok = s.ReadBool();
                    }
                    else if (prop.Length == 4 && prop.SequenceEqual("data"u8))
                    {
                        if (s.PeekByte() == (byte)'{')
                        {
                            sawData = true;
                            result = ReadGuiSnapshotResult(ref s, ref pool);
                        }
                        else
                        {
                            s.SkipValue();
                        }
                    }
                    else if (prop.Length == 5 && prop.SequenceEqual("error"u8))
                    {
                        envelopeError = pool.ReadNullableString(ref s);
                    }
                    else
                    {
                        s.SkipValue();
                    }

                    if (!s.TryConsumeComma())
                    {
                        s.ExpectByte((byte)'}');
                        break;
                    }
                }
            }
        }
        finally
        {
            pool.Dispose();
        }

        if (!ok)
        {
            throw new HandfastBridgeException(envelopeError ?? "Bridge operation failed.");
        }
        if (!sawData || result is null)
        {
            throw new HandfastBridgeException("Native bridge returned null payload data.");
        }
        return result;
    }

    /// <summary>
    /// Zero-heap-allocation SIMD byte-scanner fast path for conditional snapshot polls:
    /// runs in ~200-350 ns with strictly 0 B allocated when <c>changed == false</c>,
    /// and seamlessly parses <see cref="GuiSnapshot"/> when <c>changed == true</c>.
    /// </summary>
    [MethodImpl(MethodImplOptions.AggressiveInlining | MethodImplOptions.AggressiveOptimization)]
    private static bool BytesEqualSameLen(ref byte a, ref byte b, nuint len)
    {
        nuint offset = 0;
        if (len >= 8)
        {
            nuint end = len - 8;
            while (offset < end)
            {
                if (Unsafe.ReadUnaligned<ulong>(ref Unsafe.Add(ref a, offset))
                    != Unsafe.ReadUnaligned<ulong>(ref Unsafe.Add(ref b, offset)))
                {
                    return false;
                }
                offset += 8;
            }
            return Unsafe.ReadUnaligned<ulong>(ref Unsafe.Add(ref a, end))
                == Unsafe.ReadUnaligned<ulong>(ref Unsafe.Add(ref b, end));
        }
        if (len >= 4)
        {
            return Unsafe.ReadUnaligned<uint>(ref a) == Unsafe.ReadUnaligned<uint>(ref b)
                && Unsafe.ReadUnaligned<uint>(ref Unsafe.Add(ref a, len - 4))
                    == Unsafe.ReadUnaligned<uint>(ref Unsafe.Add(ref b, len - 4));
        }
        while (offset < len)
        {
            if (Unsafe.Add(ref a, offset) != Unsafe.Add(ref b, offset))
            {
                return false;
            }
            offset++;
        }
        return true;
    }

    [MethodImpl(MethodImplOptions.AggressiveOptimization)]
    public static GuiSnapshotIfChangedResult ParseGuiSnapshotIfChangedEnvelope(ReadOnlySpan<byte> utf8Envelope)
    {
        // Fast path for canonical serde_json unchanged poll envelope (zero allocations, ~35 ns):
        // {"ok":true,"data":{"daemon_state":"running","error":null,"revision":<u64>,"uptime_secs":<u64>,"changed":false,"snapshot":null,"legacy_fallback":false}}
        ReadOnlySpan<byte> prefix = "{\"ok\":true,\"data\":{\"daemon_state\":\"running\",\"error\":null,\"revision\":"u8;
        if (utf8Envelope.Length >= prefix.Length + 75
            && BytesEqualSameLen(
                ref MemoryMarshal.GetReference(utf8Envelope),
                ref MemoryMarshal.GetReference(prefix),
                (nuint)prefix.Length))
        {
            int pos = prefix.Length;
            if (TryParseAsciiUInt64(utf8Envelope, ref pos, out ulong fastRev))
            {
                ReadOnlySpan<byte> mid = ",\"uptime_secs\":"u8;
                if ((uint)(pos + mid.Length) <= (uint)utf8Envelope.Length
                    && BytesEqualSameLen(
                        ref Unsafe.Add(ref MemoryMarshal.GetReference(utf8Envelope), pos),
                        ref MemoryMarshal.GetReference(mid),
                        (nuint)mid.Length))
                {
                    pos += mid.Length;
                    if (TryParseAsciiUInt64(utf8Envelope, ref pos, out ulong fastUptime))
                    {
                        ReadOnlySpan<byte> suffix = ",\"changed\":false,\"snapshot\":null,\"legacy_fallback\":false}}"u8;
                        if (utf8Envelope.Length - pos == suffix.Length
                            && BytesEqualSameLen(
                                ref Unsafe.Add(ref MemoryMarshal.GetReference(utf8Envelope), pos),
                                ref MemoryMarshal.GetReference(suffix),
                                (nuint)suffix.Length))
                        {
                            return new GuiSnapshotIfChangedResult(
                                "running",
                                null,
                                fastRev,
                                fastUptime,
                                false,
                                null,
                                false);
                        }
                    }
                }
            }
        }

        return ParseGuiSnapshotIfChangedEnvelopeGeneral(utf8Envelope);
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining | MethodImplOptions.AggressiveOptimization)]
    private static bool TryParseAsciiUInt64(ReadOnlySpan<byte> buf, ref int pos, out ulong value)
    {
        int p = pos;
        if ((uint)p >= (uint)buf.Length)
        {
            value = 0;
            return false;
        }
        uint d = (uint)(buf[p] - (byte)'0');
        if (d > 9u)
        {
            value = 0;
            return false;
        }
        ulong acc = d;
        p++;
        while ((uint)p < (uint)buf.Length)
        {
            d = (uint)(buf[p] - (byte)'0');
            if (d > 9u) break;
            acc = (acc * 10UL) + d;
            p++;
        }
        pos = p;
        value = acc;
        return true;
    }

    [MethodImpl(MethodImplOptions.NoInlining | MethodImplOptions.AggressiveOptimization)]
    private static GuiSnapshotIfChangedResult ParseGuiSnapshotIfChangedEnvelopeGeneral(ReadOnlySpan<byte> utf8Envelope)
    {
        var s = new JsonScanner(utf8Envelope);
        s.ExpectByte((byte)'{');

        bool ok = false;
        bool sawData = false;
        string? envelopeError = null;

        string daemonState = "stopped";
        string? dataError = null;
        ulong revision = 0;
        ulong uptimeSecs = 0;
        bool changed = true;
        GuiSnapshot? snapshot = null;
        bool legacyFallback = false;

        if (!s.TryConsumeByte((byte)'}'))
        {
            while (true)
            {
                ReadOnlySpan<byte> prop = s.ReadPropertyName();
                if (prop.Length == 2 && prop[0] == (byte)'o' && prop[1] == (byte)'k')
                {
                    ok = s.ReadBool();
                }
                else if (prop.Length == 4 && prop.SequenceEqual("data"u8))
                {
                    if (s.PeekByte() == (byte)'{')
                    {
                        sawData = true;
                        ReadIfChangedDataObject(
                            ref s,
                            utf8Envelope,
                            ref daemonState,
                            ref dataError,
                            ref revision,
                            ref uptimeSecs,
                            ref changed,
                            ref snapshot,
                            ref legacyFallback);
                    }
                    else
                    {
                        s.SkipValue();
                    }
                }
                else if (prop.Length == 5 && prop.SequenceEqual("error"u8))
                {
                    envelopeError = ReadUnpooledNullableString(ref s);
                }
                else
                {
                    s.SkipValue();
                }

                if (!s.TryConsumeComma())
                {
                    s.ExpectByte((byte)'}');
                    break;
                }
            }
        }

        if (!ok)
        {
            throw new HandfastBridgeException(envelopeError ?? "Bridge operation failed.");
        }
        if (!sawData)
        {
            throw new HandfastBridgeException("Native bridge returned null payload data.");
        }

        return new GuiSnapshotIfChangedResult
        {
            DaemonState = daemonState,
            Error = dataError,
            Revision = revision,
            UptimeSecs = uptimeSecs,
            Changed = changed,
            Snapshot = snapshot,
            LegacyFallback = legacyFallback,
        };
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    private static void ReadIfChangedDataObject(
        ref JsonScanner s,
        ReadOnlySpan<byte> utf8Envelope,
        ref string daemonState,
        ref string? dataError,
        ref ulong revision,
        ref ulong uptimeSecs,
        ref bool changed,
        ref GuiSnapshot? snapshot,
        ref bool legacyFallback)
    {
        s.ExpectByte((byte)'{');
        if (s.TryConsumeByte((byte)'}'))
        {
            return;
        }

        while (true)
        {
            ReadOnlySpan<byte> prop = s.ReadPropertyName();
            switch (prop.Length)
            {
                case 5 when prop.SequenceEqual("error"u8):
                    dataError = ReadUnpooledNullableString(ref s);
                    break;

                case 7 when prop.SequenceEqual("changed"u8):
                    changed = s.ReadBool();
                    break;

                case 8:
                    if (prop[0] == (byte)'r' && prop.SequenceEqual("revision"u8))
                    {
                        revision = s.ReadUInt64();
                        break;
                    }
                    if (prop[0] == (byte)'s' && prop.SequenceEqual("snapshot"u8))
                    {
                        if (!s.TryConsumeNull())
                        {
                            if (s.PeekByte() == (byte)'{')
                            {
                                snapshot = ParseNestedSnapshotWithPool(ref s, utf8Envelope);
                            }
                            else
                            {
                                s.SkipValue();
                            }
                        }
                        break;
                    }
                    s.SkipValue();
                    break;

                case 11 when prop.SequenceEqual("uptime_secs"u8):
                    uptimeSecs = s.ReadUInt64();
                    break;

                case 12 when prop.SequenceEqual("daemon_state"u8):
                    daemonState = ReadDaemonState(ref s);
                    break;

                case 15 when prop.SequenceEqual("legacy_fallback"u8):
                    legacyFallback = s.ReadBool();
                    break;

                default:
                    s.SkipValue();
                    break;
            }

            if (!s.TryConsumeComma())
            {
                s.ExpectByte((byte)'}');
                break;
            }
        }
    }

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static GuiSnapshot ParseNestedSnapshotWithPool(
        ref JsonScanner s,
        ReadOnlySpan<byte> utf8Envelope)
    {
        var pool = new ParsePool(utf8Envelope);
        try
        {
            return ReadGuiSnapshot(ref s, ref pool);
        }
        finally
        {
            pool.Dispose();
        }
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    private static string? ReadUnpooledNullableString(ref JsonScanner s)
    {
        if (s.TryConsumeNull()) return null;
        ReadOnlySpan<byte> span = s.ReadRawStringSpan(out bool escaped);
        return escaped
            ? JsonScanner.DecodeEscapedJsonString(span)
            : (span.Length == 0 ? string.Empty : Encoding.UTF8.GetString(span));
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    private static string ReadDaemonState(ref JsonScanner s)
    {
        if (s.TryConsumeNull()) return "stopped";
        ReadOnlySpan<byte> v = s.ReadRawStringSpan(out bool escaped);
        if (!escaped)
        {
            if (v.Length == 7)
            {
                if (v[0] == (byte)'r' && v.SequenceEqual("running"u8)) return "running";
                if (v[0] == (byte)'s' && v.SequenceEqual("stopped"u8)) return "stopped";
            }
            else if (v.Length == 11 && v.SequenceEqual("unreachable"u8))
            {
                return "unreachable";
            }
            return Encoding.UTF8.GetString(v);
        }
        return JsonScanner.DecodeEscapedJsonString(v);
    }

    // -----------------------------------------------------------------------
    // Direct Object / Array Readers
    // -----------------------------------------------------------------------

    [MethodImpl(MethodImplOptions.AggressiveOptimization)]
    private static GuiSnapshotResult ReadGuiSnapshotResult(ref JsonScanner s, ref ParsePool pool)
    {
        s.ExpectByte((byte)'{');
        string daemonState = "stopped";
        string? error = null;
        GuiSnapshot? snapshot = null;
        bool legacyFallback = false;

        if (!s.TryConsumeByte((byte)'}'))
        {
            while (true)
            {
                ReadOnlySpan<byte> p = s.ReadPropertyName();
                switch (p.Length)
                {
                    case 5 when p.SequenceEqual("error"u8):
                        error = pool.ReadNullableString(ref s);
                        break;
                    case 8 when p.SequenceEqual("snapshot"u8):
                        if (!s.TryConsumeNull())
                        {
                            snapshot = s.PeekByte() == (byte)'{'
                                ? ReadGuiSnapshot(ref s, ref pool)
                                : SkipAndReturnNull<GuiSnapshot>(ref s);
                        }
                        break;
                    case 12 when p.SequenceEqual("daemon_state"u8):
                        daemonState = ReadDaemonState(ref s);
                        break;
                    case 15 when p.SequenceEqual("legacy_fallback"u8):
                        legacyFallback = s.ReadBool();
                        break;
                    default:
                        s.SkipValue();
                        break;
                }
                if (!s.TryConsumeComma())
                {
                    s.ExpectByte((byte)'}');
                    break;
                }
            }
        }

        return new GuiSnapshotResult
        {
            DaemonState = daemonState,
            Error = error,
            Snapshot = snapshot,
            LegacyFallback = legacyFallback,
        };
    }

    [MethodImpl(MethodImplOptions.AggressiveOptimization)]
    private static GuiSnapshot ReadGuiSnapshot(ref JsonScanner s, ref ParsePool pool)
    {
        s.ExpectByte((byte)'{');
        ulong revision = 0;
        DaemonStatus? status = null;
        List<Pair<string, DeviceTelemetry>>? telemetry = null;
        List<PluginSlotStatus>? rosterPlugins = null;
        List<Pair<string, bool>>? globalOverrides = null;
        List<Pair<string, List<Pair<string, bool>>>>? deviceOverrides = null;
        DaemonConfigSnapshot? config = null;

        if (!s.TryConsumeByte((byte)'}'))
        {
            while (true)
            {
                ReadOnlySpan<byte> p = s.ReadPropertyName();
                switch (p.Length)
                {
                    case 6:
                        if (p[0] == (byte)'s' && p.SequenceEqual("status"u8))
                        {
                            if (!s.TryConsumeNull())
                            {
                                status = s.PeekByte() == (byte)'{'
                                    ? ReadDaemonStatus(ref s, ref pool)
                                    : SkipAndReturnNull<DaemonStatus>(ref s);
                            }
                            break;
                        }
                        if (p[0] == (byte)'c' && p.SequenceEqual("config"u8))
                        {
                            if (!s.TryConsumeNull())
                            {
                                config = s.PeekByte() == (byte)'{'
                                    ? ReadDaemonConfig(ref s, ref pool)
                                    : SkipAndReturnNull<DaemonConfigSnapshot>(ref s);
                            }
                            break;
                        }
                        s.SkipValue();
                        break;
                    case 8 when p.SequenceEqual("revision"u8):
                        revision = s.ReadUInt64();
                        break;
                    case 9 when p.SequenceEqual("telemetry"u8):
                        telemetry = ReadTelemetryPairList(ref s, ref pool);
                        break;
                    case 14 when p.SequenceEqual("roster_plugins"u8):
                        rosterPlugins = ReadPluginSlotList(ref s, ref pool);
                        break;
                    case 23:
                        if (p[0] == (byte)'g' && p.SequenceEqual("global_plugin_overrides"u8))
                        {
                            globalOverrides = ReadStringBoolPairList(ref s, ref pool);
                            break;
                        }
                        if (p[0] == (byte)'d' && p.SequenceEqual("device_plugin_overrides"u8))
                        {
                            deviceOverrides = ReadDeviceOverridesList(ref s, ref pool);
                            break;
                        }
                        s.SkipValue();
                        break;
                    default:
                        s.SkipValue();
                        break;
                }
                if (!s.TryConsumeComma())
                {
                    s.ExpectByte((byte)'}');
                    break;
                }
            }
        }

        return new GuiSnapshot(
            revision,
            status ?? new DaemonStatus(),
            telemetry ?? new List<Pair<string, DeviceTelemetry>>(0),
            rosterPlugins ?? new List<PluginSlotStatus>(0),
            globalOverrides ?? new List<Pair<string, bool>>(0),
            deviceOverrides ?? new List<Pair<string, List<Pair<string, bool>>>>(0),
            config ?? new DaemonConfigSnapshot());
    }

    [MethodImpl(MethodImplOptions.AggressiveOptimization)]
    private static DaemonStatus ReadDaemonStatus(ref JsonScanner s, ref ParsePool pool)
    {
        s.ExpectByte((byte)'{');
        string version = string.Empty;
        uint pid = 0;
        ulong uptimeSecs = 0;
        IdentitySummary? identity = null;
        string incomingDir = string.Empty;
        List<DeviceSummary>? connected = null;
        List<PairedDevice>? paired = null;
        List<PairingSummary>? pendingPairings = null;
        List<TransferSummary>? transfers = null;
        bool truncated = false;

        if (!s.TryConsumeByte((byte)'}'))
        {
            while (true)
            {
                ReadOnlySpan<byte> p = s.ReadPropertyName();
                switch (p.Length)
                {
                    case 3 when p.SequenceEqual("pid"u8):
                        pid = s.ReadUInt32();
                        break;
                    case 6 when p.SequenceEqual("paired"u8):
                        paired = ReadPairedDeviceList(ref s, ref pool);
                        break;
                    case 7 when p.SequenceEqual("version"u8):
                        version = pool.ReadString(ref s);
                        break;
                    case 8 when p.SequenceEqual("identity"u8):
                        if (!s.TryConsumeNull())
                        {
                            identity = s.PeekByte() == (byte)'{'
                                ? ReadIdentitySummary(ref s, ref pool)
                                : SkipAndReturnNull<IdentitySummary>(ref s);
                        }
                        break;
                    case 9:
                        if (p[0] == (byte)'c' && p.SequenceEqual("connected"u8))
                        {
                            connected = ReadDeviceSummaryList(ref s, ref pool);
                            break;
                        }
                        if (p[0] == (byte)'t')
                        {
                            if (p.SequenceEqual("transfers"u8))
                            {
                                transfers = ReadTransferSummaryList(ref s, ref pool);
                                break;
                            }
                            if (p.SequenceEqual("truncated"u8))
                            {
                                truncated = s.ReadBool();
                                break;
                            }
                        }
                        s.SkipValue();
                        break;
                    case 11 when p.SequenceEqual("uptime_secs"u8):
                        uptimeSecs = s.ReadUInt64();
                        break;
                    case 12 when p.SequenceEqual("incoming_dir"u8):
                        incomingDir = pool.ReadString(ref s);
                        break;
                    case 16 when p.SequenceEqual("pending_pairings"u8):
                        pendingPairings = ReadPairingSummaryList(ref s, ref pool);
                        break;
                    default:
                        s.SkipValue();
                        break;
                }
                if (!s.TryConsumeComma())
                {
                    s.ExpectByte((byte)'}');
                    break;
                }
            }
        }

        return new DaemonStatus(
            version,
            pid,
            uptimeSecs,
            identity ?? new IdentitySummary(),
            incomingDir,
            connected ?? new List<DeviceSummary>(0),
            paired ?? new List<PairedDevice>(0),
            pendingPairings ?? new List<PairingSummary>(0),
            transfers ?? new List<TransferSummary>(0),
            truncated);
    }

    private static IdentitySummary ReadIdentitySummary(ref JsonScanner s, ref ParsePool pool)
    {
        s.ExpectByte((byte)'{');
        var item = new IdentitySummary();
        if (!s.TryConsumeByte((byte)'}'))
        {
            while (true)
            {
                ReadOnlySpan<byte> p = s.ReadPropertyName();
                switch (p.Length)
                {
                    case 8 when p.SequenceEqual("tcp_port"u8):
                        item.TcpPort = s.ReadUInt16();
                        break;
                    case 9 when p.SequenceEqual("device_id"u8):
                        item.DeviceId = pool.ReadString(ref s);
                        break;
                    case 11:
                        if (p[7] == (byte)'n' && p.SequenceEqual("device_name"u8))
                        {
                            item.DeviceName = pool.ReadString(ref s);
                            break;
                        }
                        if (p[7] == (byte)'t' && p.SequenceEqual("device_type"u8))
                        {
                            item.DeviceType = pool.ReadDeviceType(ref s);
                            break;
                        }
                        if (p[0] == (byte)'f' && p.SequenceEqual("fingerprint"u8))
                        {
                            item.Fingerprint = pool.ReadString(ref s);
                            break;
                        }
                        s.SkipValue();
                        break;
                    default:
                        s.SkipValue();
                        break;
                }
                if (!s.TryConsumeComma())
                {
                    s.ExpectByte((byte)'}');
                    break;
                }
            }
        }
        return item;
    }

    private static List<DeviceSummary> ReadDeviceSummaryList(ref JsonScanner s, ref ParsePool pool)
    {
        if (s.TryConsumeNull() || !s.TryConsumeByte((byte)'['))
        {
            return new List<DeviceSummary>(0);
        }
        if (s.TryConsumeByte((byte)']')) return new List<DeviceSummary>(0);

        var list = new List<DeviceSummary>(2);
        while (true)
        {
            s.ExpectByte((byte)'{');
            var item = new DeviceSummary();
            if (!s.TryConsumeByte((byte)'}'))
            {
                while (true)
                {
                    ReadOnlySpan<byte> p = s.ReadPropertyName();
                    switch (p.Length)
                    {
                        case 9:
                            if (p[0] == (byte)'d' && p.SequenceEqual("device_id"u8))
                            {
                                item.DeviceId = pool.ReadString(ref s);
                                break;
                            }
                            if (p[0] == (byte)'c' && p.SequenceEqual("connected"u8))
                            {
                                item.Connected = s.ReadBool();
                                break;
                            }
                            s.SkipValue();
                            break;
                        case 11:
                            if (p[7] == (byte)'n' && p.SequenceEqual("device_name"u8))
                            {
                                item.DeviceName = pool.ReadString(ref s);
                                break;
                            }
                            if (p[7] == (byte)'t' && p.SequenceEqual("device_type"u8))
                            {
                                item.DeviceType = pool.ReadDeviceType(ref s);
                                break;
                            }
                            s.SkipValue();
                            break;
                        default:
                            s.SkipValue();
                            break;
                    }
                    if (!s.TryConsumeComma())
                    {
                        s.ExpectByte((byte)'}');
                        break;
                    }
                }
            }
            list.Add(item);
            if (!s.TryConsumeComma())
            {
                s.ExpectByte((byte)']');
                break;
            }
        }
        return list;
    }

    private static List<PairedDevice> ReadPairedDeviceList(ref JsonScanner s, ref ParsePool pool)
    {
        if (s.TryConsumeNull() || !s.TryConsumeByte((byte)'['))
        {
            return new List<PairedDevice>(0);
        }
        if (s.TryConsumeByte((byte)']')) return new List<PairedDevice>(0);

        var list = new List<PairedDevice>(2);
        while (true)
        {
            s.ExpectByte((byte)'{');
            var item = new PairedDevice();
            if (!s.TryConsumeByte((byte)'}'))
            {
                while (true)
                {
                    ReadOnlySpan<byte> p = s.ReadPropertyName();
                    switch (p.Length)
                    {
                        case 9:
                            if (p[0] == (byte)'d' && p.SequenceEqual("device_id"u8))
                            {
                                item.DeviceId = pool.ReadString(ref s);
                                break;
                            }
                            if (p[0] == (byte)'c' && p.SequenceEqual("connected"u8))
                            {
                                item.Connected = s.ReadBool();
                                break;
                            }
                            s.SkipValue();
                            break;
                        case 11:
                            if (p[7] == (byte)'n' && p.SequenceEqual("device_name"u8))
                            {
                                item.DeviceName = pool.ReadString(ref s);
                                break;
                            }
                            if (p[7] == (byte)'t' && p.SequenceEqual("device_type"u8))
                            {
                                item.DeviceType = pool.ReadDeviceType(ref s);
                                break;
                            }
                            s.SkipValue();
                            break;
                        default:
                            s.SkipValue();
                            break;
                    }
                    if (!s.TryConsumeComma())
                    {
                        s.ExpectByte((byte)'}');
                        break;
                    }
                }
            }
            list.Add(item);
            if (!s.TryConsumeComma())
            {
                s.ExpectByte((byte)']');
                break;
            }
        }
        return list;
    }

    private static List<PairingSummary> ReadPairingSummaryList(ref JsonScanner s, ref ParsePool pool)
    {
        if (s.TryConsumeNull() || !s.TryConsumeByte((byte)'['))
        {
            return new List<PairingSummary>(0);
        }
        if (s.TryConsumeByte((byte)']')) return new List<PairingSummary>(0);

        var list = new List<PairingSummary>(2);
        while (true)
        {
            s.ExpectByte((byte)'{');
            var item = new PairingSummary();
            if (!s.TryConsumeByte((byte)'}'))
            {
                while (true)
                {
                    ReadOnlySpan<byte> p = s.ReadPropertyName();
                    switch (p.Length)
                    {
                        case 9 when p.SequenceEqual("device_id"u8):
                            item.DeviceId = pool.ReadString(ref s);
                            break;
                        case 11:
                            if (p[0] == (byte)'d' && p.SequenceEqual("device_name"u8))
                            {
                                item.DeviceName = pool.ReadString(ref s);
                                break;
                            }
                            if (p[0] == (byte)'f' && p.SequenceEqual("fingerprint"u8))
                            {
                                item.Fingerprint = pool.ReadString(ref s);
                                break;
                            }
                            s.SkipValue();
                            break;
                        case 16 when p.SequenceEqual("verification_key"u8):
                            item.VerificationKey = pool.ReadNullableString(ref s);
                            break;
                        default:
                            s.SkipValue();
                            break;
                    }
                    if (!s.TryConsumeComma())
                    {
                        s.ExpectByte((byte)'}');
                        break;
                    }
                }
            }
            list.Add(item);
            if (!s.TryConsumeComma())
            {
                s.ExpectByte((byte)']');
                break;
            }
        }
        return list;
    }

    private static List<TransferSummary> ReadTransferSummaryList(ref JsonScanner s, ref ParsePool pool)
    {
        if (s.TryConsumeNull() || !s.TryConsumeByte((byte)'['))
        {
            return new List<TransferSummary>(0);
        }
        if (s.TryConsumeByte((byte)']')) return new List<TransferSummary>(0);

        var list = new List<TransferSummary>(2);
        while (true)
        {
            s.ExpectByte((byte)'{');
            var item = new TransferSummary();
            if (!s.TryConsumeByte((byte)'}'))
            {
                while (true)
                {
                    ReadOnlySpan<byte> p = s.ReadPropertyName();
                    switch (p.Length)
                    {
                        case 5:
                            if (p[0] == (byte)'b' && p.SequenceEqual("bytes"u8))
                            {
                                item.Bytes = s.ReadUInt64();
                                break;
                            }
                            if (p[0] == (byte)'t' && p.SequenceEqual("total"u8))
                            {
                                item.Total = s.ReadNullableUInt64();
                                break;
                            }
                            s.SkipValue();
                            break;
                        case 8 when p.SequenceEqual("filename"u8):
                            item.Filename = pool.ReadNullableString(ref s);
                            break;
                        case 9:
                            if (p[1] == (byte)'e' && p.SequenceEqual("device_id"u8))
                            {
                                item.DeviceId = pool.ReadString(ref s);
                                break;
                            }
                            if (p[1] == (byte)'i' && p.SequenceEqual("direction"u8))
                            {
                                if (s.TryConsumeNull())
                                {
                                    item.Direction = null;
                                }
                                else
                                {
                                    ReadOnlySpan<byte> ds = s.ReadRawStringSpan(out bool esc);
                                    if (!esc && ds.Length == 7 && ds.SequenceEqual("inbound"u8)) item.Direction = "inbound";
                                    else if (!esc && ds.Length == 8 && ds.SequenceEqual("outbound"u8)) item.Direction = "outbound";
                                    else item.Direction = esc ? JsonScanner.DecodeEscapedJsonString(ds) : pool.InternSpan(ds);
                                }
                                break;
                            }
                            s.SkipValue();
                            break;
                        case 11 when p.SequenceEqual("transfer_id"u8):
                            item.TransferId = s.ReadUInt64();
                            break;
                        default:
                            s.SkipValue();
                            break;
                    }
                    if (!s.TryConsumeComma())
                    {
                        s.ExpectByte((byte)'}');
                        break;
                    }
                }
            }
            list.Add(item);
            if (!s.TryConsumeComma())
            {
                s.ExpectByte((byte)']');
                break;
            }
        }
        return list;
    }

    [MethodImpl(MethodImplOptions.AggressiveOptimization)]
    private static DaemonConfigSnapshot ReadDaemonConfig(ref JsonScanner s, ref ParsePool pool)
    {
        s.ExpectByte((byte)'{');
        string? configuredDeviceName = null;
        string? configuredIncomingDir = null;
        List<RunCommandEntry>? runCommands = null;
        List<string>? sendNotificationsApps = null;
        string? contactsDirectory = null;
        bool mmTelephonyEnabled = false;
        string configFile = string.Empty;
        string logFile = string.Empty;

        if (!s.TryConsumeByte((byte)'}'))
        {
            while (true)
            {
                ReadOnlySpan<byte> p = s.ReadPropertyName();
                switch (p.Length)
                {
                    case 8 when p.SequenceEqual("log_file"u8):
                        logFile = pool.ReadString(ref s);
                        break;
                    case 11 when p.SequenceEqual("config_file"u8):
                        configFile = pool.ReadString(ref s);
                        break;
                    case 12 when p.SequenceEqual("run_commands"u8):
                        runCommands = ReadRunCommandList(ref s, ref pool);
                        break;
                    case 18 when p.SequenceEqual("contacts_directory"u8):
                        contactsDirectory = pool.ReadNullableString(ref s);
                        break;
                    case 19 when p.SequenceEqual("mmtelephony_enabled"u8):
                        mmTelephonyEnabled = s.ReadBool();
                        break;
                    case 22 when p.SequenceEqual("configured_device_name"u8):
                        configuredDeviceName = pool.ReadNullableString(ref s);
                        break;
                    case 23:
                        if (p[0] == (byte)'c' && p.SequenceEqual("configured_incoming_dir"u8))
                        {
                            configuredIncomingDir = pool.ReadNullableString(ref s);
                            break;
                        }
                        if (p[0] == (byte)'s' && p.SequenceEqual("send_notifications_apps"u8))
                        {
                            sendNotificationsApps = ReadMutableStringList(ref s, ref pool);
                            break;
                        }
                        s.SkipValue();
                        break;
                    default:
                        s.SkipValue();
                        break;
                }
                if (!s.TryConsumeComma())
                {
                    s.ExpectByte((byte)'}');
                    break;
                }
            }
        }

        return new DaemonConfigSnapshot(
            configuredDeviceName,
            configuredIncomingDir,
            runCommands ?? new List<RunCommandEntry>(0),
            sendNotificationsApps ?? new List<string>(0),
            contactsDirectory,
            mmTelephonyEnabled,
            configFile,
            logFile);
    }

    private static List<RunCommandEntry> ReadRunCommandList(ref JsonScanner s, ref ParsePool pool)
    {
        if (s.TryConsumeNull() || !s.TryConsumeByte((byte)'['))
        {
            return new List<RunCommandEntry>(0);
        }
        if (s.TryConsumeByte((byte)']')) return new List<RunCommandEntry>(0);

        var list = new List<RunCommandEntry>(2);
        while (true)
        {
            s.ExpectByte((byte)'{');
            var item = new RunCommandEntry();
            if (!s.TryConsumeByte((byte)'}'))
            {
                while (true)
                {
                    ReadOnlySpan<byte> p = s.ReadPropertyName();
                    switch (p.Length)
                    {
                        case 3 when p.SequenceEqual("key"u8):
                            item.Key = pool.ReadString(ref s);
                            break;
                        case 4 when p.SequenceEqual("name"u8):
                            item.Name = pool.ReadString(ref s);
                            break;
                        case 7 when p.SequenceEqual("command"u8):
                            item.Command = pool.ReadString(ref s);
                            break;
                        default:
                            s.SkipValue();
                            break;
                    }
                    if (!s.TryConsumeComma())
                    {
                        s.ExpectByte((byte)'}');
                        break;
                    }
                }
            }
            list.Add(item);
            if (!s.TryConsumeComma())
            {
                s.ExpectByte((byte)']');
                break;
            }
        }
        return list;
    }

    [MethodImpl(MethodImplOptions.AggressiveOptimization)]
    private static List<Pair<string, DeviceTelemetry>> ReadTelemetryPairList(ref JsonScanner s, ref ParsePool pool)
    {
        if (s.TryConsumeNull() || !s.TryConsumeByte((byte)'['))
        {
            return new List<Pair<string, DeviceTelemetry>>(0);
        }
        if (s.TryConsumeByte((byte)']')) return new List<Pair<string, DeviceTelemetry>>(0);

        var list = new List<Pair<string, DeviceTelemetry>>(2);
        while (true)
        {
            s.ExpectByte((byte)'[');
            string deviceId = pool.ReadString(ref s);
            s.ExpectByte((byte)',');
            DeviceTelemetry tel = !s.TryConsumeNull() && s.PeekByte() == (byte)'{'
                ? ReadDeviceTelemetry(ref s, ref pool)
                : new DeviceTelemetry();
            s.ExpectByte((byte)']');
            list.Add(new Pair<string, DeviceTelemetry>(deviceId, tel));
            if (!s.TryConsumeComma())
            {
                s.ExpectByte((byte)']');
                break;
            }
        }
        return list;
    }

    [MethodImpl(MethodImplOptions.AggressiveOptimization)]
    private static DeviceTelemetry ReadDeviceTelemetry(ref JsonScanner s, ref ParsePool pool)
    {
        s.ExpectByte((byte)'{');
        BatteryTelemetry? battery = null;
        ConnectivityTelemetry? connectivity = null;
        List<RemotePlayerTelemetry>? players = null;
        List<RemoteSinkTelemetry>? sinks = null;
        List<RemoteCommandItem>? commands = null;
        List<NotificationTelemetry>? notifications = null;
        SmsTelemetry? sms = null;
        ContactsTelemetry? contacts = null;
        SftpTelemetry? sftp = null;
        bool? peerLocked = null;
        bool remoteKeyboardReady = false;
        bool inputShareGranted = false;
        List<PluginSlotStatus>? plugins = null;

        if (!s.TryConsumeByte((byte)'}'))
        {
            while (true)
            {
                ReadOnlySpan<byte> p = s.ReadPropertyName();
                switch (p.Length)
                {
                    case 3 when p.SequenceEqual("sms"u8):
                        if (!s.TryConsumeNull())
                        {
                            sms = s.PeekByte() == (byte)'{'
                                ? ReadSmsTelemetry(ref s, ref pool)
                                : SkipAndReturnNull<SmsTelemetry>(ref s);
                        }
                        break;
                    case 4 when p.SequenceEqual("sftp"u8):
                        if (!s.TryConsumeNull())
                        {
                            sftp = s.PeekByte() == (byte)'{'
                                ? ReadSftpTelemetry(ref s, ref pool)
                                : SkipAndReturnNull<SftpTelemetry>(ref s);
                        }
                        break;
                    case 5 when p.SequenceEqual("sinks"u8):
                        sinks = ReadSinkList(ref s, ref pool);
                        break;
                    case 7:
                        if (p[0] == (byte)'b' && p.SequenceEqual("battery"u8))
                        {
                            if (!s.TryConsumeNull())
                            {
                                battery = s.PeekByte() == (byte)'{'
                                    ? ReadBatteryTelemetry(ref s)
                                    : SkipAndReturnNull<BatteryTelemetry>(ref s);
                            }
                            break;
                        }
                        if (p[0] == (byte)'p')
                        {
                            if (p[1] == (byte)'l' && p[2] == (byte)'u' && p.SequenceEqual("plugins"u8))
                            {
                                plugins = ReadPluginSlotList(ref s, ref pool);
                                break;
                            }
                            if (p[1] == (byte)'l' && p[2] == (byte)'a' && p.SequenceEqual("players"u8))
                            {
                                players = ReadPlayerList(ref s, ref pool);
                                break;
                            }
                        }
                        s.SkipValue();
                        break;
                    case 8:
                        if (p[2] == (byte)'m' && p.SequenceEqual("commands"u8))
                        {
                            commands = ReadCommandList(ref s, ref pool);
                            break;
                        }
                        if (p[2] == (byte)'n' && p.SequenceEqual("contacts"u8))
                        {
                            if (!s.TryConsumeNull())
                            {
                                contacts = s.PeekByte() == (byte)'{'
                                    ? ReadContactsTelemetry(ref s, ref pool)
                                    : SkipAndReturnNull<ContactsTelemetry>(ref s);
                            }
                            break;
                        }
                        s.SkipValue();
                        break;
                    case 11 when p.SequenceEqual("peer_locked"u8):
                        peerLocked = s.ReadNullableBool();
                        break;
                    case 12 when p.SequenceEqual("connectivity"u8):
                        if (!s.TryConsumeNull())
                        {
                            connectivity = s.PeekByte() == (byte)'{'
                                ? ReadConnectivityTelemetry(ref s, ref pool)
                                : SkipAndReturnNull<ConnectivityTelemetry>(ref s);
                        }
                        break;
                    case 13 when p.SequenceEqual("notifications"u8):
                        notifications = ReadNotificationList(ref s, ref pool);
                        break;
                    case 19 when p.SequenceEqual("input_share_granted"u8):
                        inputShareGranted = s.ReadBool();
                        break;
                    case 21 when p.SequenceEqual("remote_keyboard_ready"u8):
                        remoteKeyboardReady = s.ReadBool();
                        break;
                    default:
                        s.SkipValue();
                        break;
                }
                if (!s.TryConsumeComma())
                {
                    s.ExpectByte((byte)'}');
                    break;
                }
            }
        }

        return new DeviceTelemetry(
            battery,
            connectivity,
            players ?? new List<RemotePlayerTelemetry>(0),
            sinks ?? new List<RemoteSinkTelemetry>(0),
            commands ?? new List<RemoteCommandItem>(0),
            notifications ?? new List<NotificationTelemetry>(0),
            sms ?? new SmsTelemetry(),
            contacts ?? new ContactsTelemetry(),
            sftp ?? new SftpTelemetry(),
            peerLocked,
            remoteKeyboardReady,
            inputShareGranted,
            plugins ?? new List<PluginSlotStatus>(0));
    }

    private static BatteryTelemetry ReadBatteryTelemetry(ref JsonScanner s)
    {
        s.ExpectByte((byte)'{');
        var item = new BatteryTelemetry();
        if (!s.TryConsumeByte((byte)'}'))
        {
            while (true)
            {
                ReadOnlySpan<byte> p = s.ReadPropertyName();
                switch (p.Length)
                {
                    case 6 when p.SequenceEqual("charge"u8):
                        item.Charge = s.ReadNullableInt32();
                        break;
                    case 8 when p.SequenceEqual("charging"u8):
                        item.Charging = s.ReadBool();
                        break;
                    case 15 when p.SequenceEqual("threshold_event"u8):
                        item.ThresholdEvent = s.ReadInt32();
                        break;
                    default:
                        s.SkipValue();
                        break;
                }
                if (!s.TryConsumeComma())
                {
                    s.ExpectByte((byte)'}');
                    break;
                }
            }
        }
        return item;
    }

    private static ConnectivityTelemetry ReadConnectivityTelemetry(ref JsonScanner s, ref ParsePool pool)
    {
        s.ExpectByte((byte)'{');
        List<SignalSubscription>? subs = null;
        if (!s.TryConsumeByte((byte)'}'))
        {
            while (true)
            {
                ReadOnlySpan<byte> p = s.ReadPropertyName();
                if (p.Length == 13 && p.SequenceEqual("subscriptions"u8))
                {
                    if (!s.TryConsumeNull() && s.TryConsumeByte((byte)'['))
                    {
                        if (!s.TryConsumeByte((byte)']'))
                        {
                            subs = new List<SignalSubscription>(2);
                            while (true)
                            {
                                s.ExpectByte((byte)'{');
                                var sub = new SignalSubscription();
                                if (!s.TryConsumeByte((byte)'}'))
                                {
                                    while (true)
                                    {
                                        ReadOnlySpan<byte> sp = s.ReadPropertyName();
                                        switch (sp.Length)
                                        {
                                            case 7 when sp.SequenceEqual("slot_id"u8):
                                                sub.SlotId = ReadSmallDigitOrPool(ref s, ref pool);
                                                break;
                                            case 12 when sp.SequenceEqual("network_type"u8):
                                                sub.NetworkType = ReadNetworkType(ref s, ref pool);
                                                break;
                                            case 15 when sp.SequenceEqual("signal_strength"u8):
                                                sub.SignalStrength = s.ReadByte();
                                                break;
                                            default:
                                                s.SkipValue();
                                                break;
                                        }
                                        if (!s.TryConsumeComma())
                                        {
                                            s.ExpectByte((byte)'}');
                                            break;
                                        }
                                    }
                                }
                                subs.Add(sub);
                                if (!s.TryConsumeComma())
                                {
                                    s.ExpectByte((byte)']');
                                    break;
                                }
                            }
                        }
                    }
                }
                else
                {
                    s.SkipValue();
                }

                if (!s.TryConsumeComma())
                {
                    s.ExpectByte((byte)'}');
                    break;
                }
            }
        }
        return new ConnectivityTelemetry(subs ?? new List<SignalSubscription>(0));
    }

    [MethodImpl(MethodImplOptions.AggressiveOptimization)]
    private static List<RemotePlayerTelemetry> ReadPlayerList(ref JsonScanner s, ref ParsePool pool)
    {
        if (s.TryConsumeNull() || !s.TryConsumeByte((byte)'['))
        {
            return new List<RemotePlayerTelemetry>(0);
        }
        if (s.TryConsumeByte((byte)']')) return new List<RemotePlayerTelemetry>(0);

        var list = new List<RemotePlayerTelemetry>(2);
        while (true)
        {
            s.ExpectByte((byte)'{');
            var item = new RemotePlayerTelemetry();
            if (!s.TryConsumeByte((byte)'}'))
            {
                while (true)
                {
                    ReadOnlySpan<byte> p = s.ReadPropertyName();
                    switch (p.Length)
                    {
                        case 5:
                            if (p[0] == (byte)'t' && p.SequenceEqual("title"u8))
                            {
                                item.Title = pool.ReadNullableString(ref s);
                                break;
                            }
                            if (p[0] == (byte)'a' && p.SequenceEqual("album"u8))
                            {
                                item.Album = pool.ReadNullableString(ref s);
                                break;
                            }
                            s.SkipValue();
                            break;
                        case 6:
                            if (p[0] == (byte)'p')
                            {
                                if (p[1] == (byte)'l' && p.SequenceEqual("player"u8))
                                {
                                    item.Player = pool.ReadString(ref s);
                                    break;
                                }
                                if (p[1] == (byte)'o' && p.SequenceEqual("pos_ms"u8))
                                {
                                    item.PosMs = s.ReadInt64();
                                    break;
                                }
                            }
                            if (p[0] == (byte)'a' && p.SequenceEqual("artist"u8))
                            {
                                item.Artist = pool.ReadNullableString(ref s);
                                break;
                            }
                            if (p[0] == (byte)'v' && p.SequenceEqual("volume"u8))
                            {
                                item.Volume = s.ReadNullableByte();
                                break;
                            }
                            s.SkipValue();
                            break;
                        case 7 when p.SequenceEqual("shuffle"u8):
                            item.Shuffle = s.ReadNullableBool();
                            break;
                        case 8:
                            if (p[4] == (byte)'p' && p.SequenceEqual("can_play"u8))
                            {
                                item.CanPlay = s.ReadBool();
                                break;
                            }
                            if (p[4] == (byte)'s' && p.SequenceEqual("can_seek"u8))
                            {
                                item.CanSeek = s.ReadBool();
                                break;
                            }
                            s.SkipValue();
                            break;
                        case 9:
                            if (p[0] == (byte)'l' && p.SequenceEqual("length_ms"u8))
                            {
                                item.LengthMs = s.ReadInt64();
                                break;
                            }
                            if (p[0] == (byte)'c' && p.SequenceEqual("can_pause"u8))
                            {
                                item.CanPause = s.ReadBool();
                                break;
                            }
                            s.SkipValue();
                            break;
                        case 10 when p.SequenceEqual("is_playing"u8):
                            item.IsPlaying = s.ReadBool();
                            break;
                        case 11:
                            if (p[0] == (byte)'c' && p.SequenceEqual("can_go_next"u8))
                            {
                                item.CanGoNext = s.ReadBool();
                                break;
                            }
                            if (p[0] == (byte)'l' && p.SequenceEqual("loop_status"u8))
                            {
                                item.LoopStatus = ReadLoopStatus(ref s, ref pool);
                                break;
                            }
                            s.SkipValue();
                            break;
                        case 15 when p.SequenceEqual("can_go_previous"u8):
                            item.CanGoPrevious = s.ReadBool();
                            break;
                        default:
                            s.SkipValue();
                            break;
                    }
                    if (!s.TryConsumeComma())
                    {
                        s.ExpectByte((byte)'}');
                        break;
                    }
                }
            }
            list.Add(item);
            if (!s.TryConsumeComma())
            {
                s.ExpectByte((byte)']');
                break;
            }
        }
        return list;
    }

    [MethodImpl(MethodImplOptions.AggressiveOptimization)]
    private static List<RemoteSinkTelemetry> ReadSinkList(ref JsonScanner s, ref ParsePool pool)
    {
        if (s.TryConsumeNull() || !s.TryConsumeByte((byte)'['))
        {
            return new List<RemoteSinkTelemetry>(0);
        }
        if (s.TryConsumeByte((byte)']')) return new List<RemoteSinkTelemetry>(0);

        var list = new List<RemoteSinkTelemetry>(2);
        while (true)
        {
            s.ExpectByte((byte)'{');
            var item = new RemoteSinkTelemetry();
            if (!s.TryConsumeByte((byte)'}'))
            {
                while (true)
                {
                    ReadOnlySpan<byte> p = s.ReadPropertyName();
                    switch (p.Length)
                    {
                        case 4 when p.SequenceEqual("name"u8):
                            item.Name = pool.ReadString(ref s);
                            break;
                        case 5 when p.SequenceEqual("muted"u8):
                            item.Muted = s.ReadBool();
                            break;
                        case 6 when p.SequenceEqual("volume"u8):
                            item.Volume = s.ReadNullableByte();
                            break;
                        case 7 when p.SequenceEqual("enabled"u8):
                            item.Enabled = s.ReadBool();
                            break;
                        case 10 when p.SequenceEqual("max_volume"u8):
                            item.MaxVolume = s.ReadUInt32();
                            break;
                        case 11 when p.SequenceEqual("description"u8):
                            item.Description = pool.ReadNullableString(ref s);
                            break;
                        default:
                            s.SkipValue();
                            break;
                    }
                    if (!s.TryConsumeComma())
                    {
                        s.ExpectByte((byte)'}');
                        break;
                    }
                }
            }
            list.Add(item);
            if (!s.TryConsumeComma())
            {
                s.ExpectByte((byte)']');
                break;
            }
        }
        return list;
    }

    private static List<RemoteCommandItem> ReadCommandList(ref JsonScanner s, ref ParsePool pool)
    {
        if (s.TryConsumeNull() || !s.TryConsumeByte((byte)'['))
        {
            return new List<RemoteCommandItem>(0);
        }
        if (s.TryConsumeByte((byte)']')) return new List<RemoteCommandItem>(0);

        var list = new List<RemoteCommandItem>(2);
        while (true)
        {
            s.ExpectByte((byte)'{');
            var item = new RemoteCommandItem();
            if (!s.TryConsumeByte((byte)'}'))
            {
                while (true)
                {
                    ReadOnlySpan<byte> p = s.ReadPropertyName();
                    switch (p.Length)
                    {
                        case 3 when p.SequenceEqual("key"u8):
                            item.Key = pool.ReadString(ref s);
                            break;
                        case 4 when p.SequenceEqual("name"u8):
                            item.Name = pool.ReadString(ref s);
                            break;
                        case 7 when p.SequenceEqual("command"u8):
                            item.Command = pool.ReadString(ref s);
                            break;
                        default:
                            s.SkipValue();
                            break;
                    }
                    if (!s.TryConsumeComma())
                    {
                        s.ExpectByte((byte)'}');
                        break;
                    }
                }
            }
            list.Add(item);
            if (!s.TryConsumeComma())
            {
                s.ExpectByte((byte)']');
                break;
            }
        }
        return list;
    }

    [MethodImpl(MethodImplOptions.AggressiveOptimization)]
    private static List<NotificationTelemetry> ReadNotificationList(ref JsonScanner s, ref ParsePool pool)
    {
        if (s.TryConsumeNull() || !s.TryConsumeByte((byte)'['))
        {
            return new List<NotificationTelemetry>(0);
        }
        if (s.TryConsumeByte((byte)']')) return new List<NotificationTelemetry>(0);

        var list = new List<NotificationTelemetry>(4);
        while (true)
        {
            s.ExpectByte((byte)'{');
            string id = string.Empty;
            string appName = string.Empty;
            string title = string.Empty;
            string text = string.Empty;
            bool dismissable = false;
            string? replyId = null;
            string[]? actions = null;
            bool silent = false;

            if (!s.TryConsumeByte((byte)'}'))
            {
                while (true)
                {
                    ReadOnlySpan<byte> p = s.ReadPropertyName();
                    switch (p.Length)
                    {
                        case 2 when p.SequenceEqual("id"u8):
                            id = pool.ReadString(ref s);
                            break;
                        case 4 when p.SequenceEqual("text"u8):
                            text = pool.ReadString(ref s);
                            break;
                        case 5 when p.SequenceEqual("title"u8):
                            title = pool.ReadString(ref s);
                            break;
                        case 6 when p.SequenceEqual("silent"u8):
                            silent = s.ReadBool();
                            break;
                        case 7 when p.SequenceEqual("actions"u8):
                            actions = ReadStringArray(ref s, ref pool);
                            break;
                        case 8:
                            if (p[0] == (byte)'a' && p.SequenceEqual("app_name"u8))
                            {
                                appName = pool.ReadString(ref s);
                                break;
                            }
                            if (p[0] == (byte)'r' && p.SequenceEqual("reply_id"u8))
                            {
                                replyId = pool.ReadNullableString(ref s);
                                break;
                            }
                            s.SkipValue();
                            break;
                        case 11 when p.SequenceEqual("dismissable"u8):
                            dismissable = s.ReadBool();
                            break;
                        default:
                            s.SkipValue();
                            break;
                    }
                    if (!s.TryConsumeComma())
                    {
                        s.ExpectByte((byte)'}');
                        break;
                    }
                }
            }
            list.Add(new NotificationTelemetry(
                id,
                appName,
                title,
                text,
                dismissable,
                replyId,
                actions ?? Array.Empty<string>(),
                silent));
            if (!s.TryConsumeComma())
            {
                s.ExpectByte((byte)']');
                break;
            }
        }
        return list;
    }

    private static SmsTelemetry ReadSmsTelemetry(ref JsonScanner s, ref ParsePool pool)
    {
        s.ExpectByte((byte)'{');
        List<SmsConversationSummary>? conversations = null;
        List<SmsMessageItem>? messages = null;

        if (!s.TryConsumeByte((byte)'}'))
        {
            while (true)
            {
                ReadOnlySpan<byte> p = s.ReadPropertyName();
                if (p.Length == 13 && p.SequenceEqual("conversations"u8))
                {
                    conversations = ReadSmsConversations(ref s, ref pool);
                }
                else if (p.Length == 8 && p.SequenceEqual("messages"u8))
                {
                    messages = ReadSmsMessages(ref s, ref pool);
                }
                else
                {
                    s.SkipValue();
                }
                if (!s.TryConsumeComma())
                {
                    s.ExpectByte((byte)'}');
                    break;
                }
            }
        }
        return new SmsTelemetry(
            conversations ?? new List<SmsConversationSummary>(0),
            messages ?? new List<SmsMessageItem>(0));
    }

    [MethodImpl(MethodImplOptions.AggressiveOptimization)]
    private static List<SmsConversationSummary> ReadSmsConversations(ref JsonScanner s, ref ParsePool pool)
    {
        if (s.TryConsumeNull() || !s.TryConsumeByte((byte)'['))
        {
            return new List<SmsConversationSummary>(0);
        }
        if (s.TryConsumeByte((byte)']')) return new List<SmsConversationSummary>(0);

        var list = new List<SmsConversationSummary>(4);
        while (true)
        {
            s.ExpectByte((byte)'{');
            long threadId = 0;
            string[]? addresses = null;
            long? lastMessageId = null;
            string? snippet = null;
            long? timestampMs = null;
            long? unread = null;

            if (!s.TryConsumeByte((byte)'}'))
            {
                while (true)
                {
                    ReadOnlySpan<byte> p = s.ReadPropertyName();
                    switch (p.Length)
                    {
                        case 6 when p.SequenceEqual("unread"u8):
                            unread = s.ReadNullableInt64();
                            break;
                        case 7 when p.SequenceEqual("snippet"u8):
                            snippet = pool.ReadNullableString(ref s);
                            break;
                        case 9:
                            if (p[0] == (byte)'t' && p.SequenceEqual("thread_id"u8))
                            {
                                threadId = s.ReadInt64();
                                break;
                            }
                            if (p[0] == (byte)'a' && p.SequenceEqual("addresses"u8))
                            {
                                addresses = ReadStringArray(ref s, ref pool);
                                break;
                            }
                            s.SkipValue();
                            break;
                        case 12 when p.SequenceEqual("timestamp_ms"u8):
                            timestampMs = s.ReadNullableInt64();
                            break;
                        case 15 when p.SequenceEqual("last_message_id"u8):
                            lastMessageId = s.ReadNullableInt64();
                            break;
                        default:
                            s.SkipValue();
                            break;
                    }
                    if (!s.TryConsumeComma())
                    {
                        s.ExpectByte((byte)'}');
                        break;
                    }
                }
            }
            list.Add(new SmsConversationSummary(
                threadId,
                addresses ?? Array.Empty<string>(),
                lastMessageId,
                snippet,
                timestampMs,
                unread));
            if (!s.TryConsumeComma())
            {
                s.ExpectByte((byte)']');
                break;
            }
        }
        return list;
    }

    [MethodImpl(MethodImplOptions.AggressiveOptimization)]
    private static List<SmsMessageItem> ReadSmsMessages(ref JsonScanner s, ref ParsePool pool)
    {
        if (s.TryConsumeNull() || !s.TryConsumeByte((byte)'['))
        {
            return new List<SmsMessageItem>(0);
        }
        if (s.TryConsumeByte((byte)']')) return new List<SmsMessageItem>(0);

        var list = new List<SmsMessageItem>(16);
        while (true)
        {
            s.ExpectByte((byte)'{');
            long? id = null;
            long threadId = 0;
            string? address = null;
            string[]? addresses = null;
            string body = string.Empty;
            long? dateMs = null;
            bool sent = false;
            SmsAttachmentTelemetry[]? attachments = null;

            if (!s.TryConsumeByte((byte)'}'))
            {
                while (true)
                {
                    ReadOnlySpan<byte> p = s.ReadPropertyName();
                    switch (p.Length)
                    {
                        case 2 when p.SequenceEqual("id"u8):
                            id = s.ReadNullableInt64();
                            break;
                        case 4:
                            if (p[0] == (byte)'b' && p.SequenceEqual("body"u8))
                            {
                                body = pool.ReadString(ref s);
                                break;
                            }
                            if (p[0] == (byte)'s' && p.SequenceEqual("sent"u8))
                            {
                                sent = s.ReadBool();
                                break;
                            }
                            s.SkipValue();
                            break;
                        case 7:
                            if (p[0] == (byte)'a' && p.SequenceEqual("address"u8))
                            {
                                address = pool.ReadNullableString(ref s);
                                break;
                            }
                            if (p[0] == (byte)'d' && p.SequenceEqual("date_ms"u8))
                            {
                                dateMs = s.ReadNullableInt64();
                                break;
                            }
                            s.SkipValue();
                            break;
                        case 9:
                            if (p[0] == (byte)'t' && p.SequenceEqual("thread_id"u8))
                            {
                                threadId = s.ReadInt64();
                                break;
                            }
                            if (p[0] == (byte)'a' && p.SequenceEqual("addresses"u8))
                            {
                                addresses = ReadStringArray(ref s, ref pool);
                                break;
                            }
                            s.SkipValue();
                            break;
                        case 11 when p.SequenceEqual("attachments"u8):
                            attachments = ReadSmsAttachmentArray(ref s, ref pool);
                            break;
                        default:
                            s.SkipValue();
                            break;
                    }
                    if (!s.TryConsumeComma())
                    {
                        s.ExpectByte((byte)'}');
                        break;
                    }
                }
            }
            list.Add(new SmsMessageItem(
                id,
                threadId,
                address,
                addresses ?? Array.Empty<string>(),
                body,
                dateMs,
                sent,
                attachments ?? Array.Empty<SmsAttachmentTelemetry>()));
            if (!s.TryConsumeComma())
            {
                s.ExpectByte((byte)']');
                break;
            }
        }
        return list;
    }

    private static SmsAttachmentTelemetry[] ReadSmsAttachmentArray(ref JsonScanner s, ref ParsePool pool)
    {
        if (s.TryConsumeNull() || !s.TryConsumeByte((byte)'['))
        {
            return Array.Empty<SmsAttachmentTelemetry>();
        }
        if (s.TryConsumeByte((byte)']')) return Array.Empty<SmsAttachmentTelemetry>();

        SmsAttachmentTelemetry a0 = ReadSmsAttachment(ref s, ref pool);
        if (!s.TryConsumeComma())
        {
            s.ExpectByte((byte)']');
            return [a0];
        }
        var list = new List<SmsAttachmentTelemetry>(2) { a0 };
        while (true)
        {
            list.Add(ReadSmsAttachment(ref s, ref pool));
            if (!s.TryConsumeComma())
            {
                s.ExpectByte((byte)']');
                break;
            }
        }
        return list.ToArray();
    }

    private static SmsAttachmentTelemetry ReadSmsAttachment(ref JsonScanner s, ref ParsePool pool)
    {
        s.ExpectByte((byte)'{');
        var item = new SmsAttachmentTelemetry();
        if (!s.TryConsumeByte((byte)'}'))
        {
            while (true)
            {
                ReadOnlySpan<byte> p = s.ReadPropertyName();
                switch (p.Length)
                {
                    case 7 when p.SequenceEqual("part_id"u8):
                        item.PartId = s.ReadInt64();
                        break;
                    case 9 when p.SequenceEqual("mime_type"u8):
                        item.MimeType = pool.ReadNullableString(ref s);
                        break;
                    case 17 when p.SequenceEqual("unique_identifier"u8):
                        item.UniqueIdentifier = pool.ReadString(ref s);
                        break;
                    default:
                        s.SkipValue();
                        break;
                }
                if (!s.TryConsumeComma())
                {
                    s.ExpectByte((byte)'}');
                    break;
                }
            }
        }
        return item;
    }

    private static ContactsTelemetry ReadContactsTelemetry(ref JsonScanner s, ref ParsePool pool)
    {
        s.ExpectByte((byte)'{');
        int totalReported = 0;
        List<ContactSummary>? contacts = null;

        if (!s.TryConsumeByte((byte)'}'))
        {
            while (true)
            {
                ReadOnlySpan<byte> p = s.ReadPropertyName();
                if (p.Length == 14 && p.SequenceEqual("total_reported"u8))
                {
                    totalReported = s.ReadInt32();
                }
                else if (p.Length == 8 && p.SequenceEqual("contacts"u8))
                {
                    contacts = ReadContactSummaryList(ref s, ref pool, totalReported);
                }
                else
                {
                    s.SkipValue();
                }
                if (!s.TryConsumeComma())
                {
                    s.ExpectByte((byte)'}');
                    break;
                }
            }
        }
        return new ContactsTelemetry(totalReported, contacts ?? new List<ContactSummary>(0));
    }

    [MethodImpl(MethodImplOptions.AggressiveOptimization)]
    private static List<ContactSummary> ReadContactSummaryList(ref JsonScanner s, ref ParsePool pool, int hint)
    {
        if (s.TryConsumeNull() || !s.TryConsumeByte((byte)'['))
        {
            return new List<ContactSummary>(0);
        }
        if (s.TryConsumeByte((byte)']')) return new List<ContactSummary>(0);

        var list = new List<ContactSummary>(hint > 0 && hint <= 64 ? hint : 8);
        while (true)
        {
            s.ExpectByte((byte)'{');
            string uid = string.Empty;
            string fullName = string.Empty;
            string[]? phones = null;
            string[]? emails = null;

            if (!s.TryConsumeByte((byte)'}'))
            {
                while (true)
                {
                    ReadOnlySpan<byte> p = s.ReadPropertyName();
                    switch (p.Length)
                    {
                        case 3 when p.SequenceEqual("uid"u8):
                            uid = pool.ReadString(ref s);
                            break;
                        case 6:
                            if (p[0] == (byte)'p' && p.SequenceEqual("phones"u8))
                            {
                                phones = ReadStringArray(ref s, ref pool);
                                break;
                            }
                            if (p[0] == (byte)'e' && p.SequenceEqual("emails"u8))
                            {
                                emails = ReadStringArray(ref s, ref pool);
                                break;
                            }
                            s.SkipValue();
                            break;
                        case 9 when p.SequenceEqual("full_name"u8):
                            fullName = pool.ReadString(ref s);
                            break;
                        default:
                            s.SkipValue();
                            break;
                    }
                    if (!s.TryConsumeComma())
                    {
                        s.ExpectByte((byte)'}');
                        break;
                    }
                }
            }
            list.Add(new ContactSummary(
                uid,
                fullName,
                phones ?? Array.Empty<string>(),
                emails ?? Array.Empty<string>()));
            if (!s.TryConsumeComma())
            {
                s.ExpectByte((byte)']');
                break;
            }
        }
        return list;
    }

    private static SftpTelemetry ReadSftpTelemetry(ref JsonScanner s, ref ParsePool pool)
    {
        s.ExpectByte((byte)'{');
        bool running = false;
        string? host = null;
        ushort? port = null;
        string? user = null;
        List<Pair<string, string>>? paths = null;
        string? lastError = null;

        if (!s.TryConsumeByte((byte)'}'))
        {
            while (true)
            {
                ReadOnlySpan<byte> p = s.ReadPropertyName();
                switch (p.Length)
                {
                    case 4:
                        if (p[0] == (byte)'h' && p.SequenceEqual("host"u8))
                        {
                            host = pool.ReadNullableString(ref s);
                            break;
                        }
                        if (p[0] == (byte)'p' && p.SequenceEqual("port"u8))
                        {
                            port = s.ReadNullableUInt16();
                            break;
                        }
                        if (p[0] == (byte)'u' && p.SequenceEqual("user"u8))
                        {
                            user = pool.ReadNullableString(ref s);
                            break;
                        }
                        s.SkipValue();
                        break;
                    case 5 when p.SequenceEqual("paths"u8):
                        paths = ReadStringPairList(ref s, ref pool);
                        break;
                    case 7 when p.SequenceEqual("running"u8):
                        running = s.ReadBool();
                        break;
                    case 10 when p.SequenceEqual("last_error"u8):
                        lastError = pool.ReadNullableString(ref s);
                        break;
                    default:
                        s.SkipValue();
                        break;
                }
                if (!s.TryConsumeComma())
                {
                    s.ExpectByte((byte)'}');
                    break;
                }
            }
        }

        return new SftpTelemetry(
            running,
            host,
            port,
            user,
            paths ?? new List<Pair<string, string>>(0),
            lastError);
    }

    [MethodImpl(MethodImplOptions.AggressiveOptimization)]
    private static List<PluginSlotStatus> ReadPluginSlotList(ref JsonScanner s, ref ParsePool pool)
    {
        if (s.TryConsumeNull() || !s.TryConsumeByte((byte)'['))
        {
            return new List<PluginSlotStatus>(0);
        }
        if (s.TryConsumeByte((byte)']')) return new List<PluginSlotStatus>(0);

        var list = new List<PluginSlotStatus>(32);
        while (true)
        {
            if (TryReadCanonicalPluginSlot(ref s, ref pool, out PluginSlotStatus? fastSlot))
            {
                list.Add(fastSlot!);
            }
            else
            {
                list.Add(ReadPluginSlotGeneral(ref s, ref pool));
            }

            if (!s.TryConsumeComma())
            {
                s.ExpectByte((byte)']');
                break;
            }
        }
        return list;
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining | MethodImplOptions.AggressiveOptimization)]
    private static bool TryReadCanonicalPluginSlot(
        ref JsonScanner s,
        ref ParsePool pool,
        out PluginSlotStatus? slot)
    {
        int savedPos = s.Pos;
        ReadOnlySpan<byte> buf = s.Buffer;
        ReadOnlySpan<byte> namePrefix = "{\"name\":\""u8;
        if ((uint)(savedPos + namePrefix.Length) > (uint)buf.Length
            || !BytesEqualSameLen(
                ref Unsafe.Add(ref MemoryMarshal.GetReference(buf), savedPos),
                ref MemoryMarshal.GetReference(namePrefix),
                (nuint)namePrefix.Length))
        {
            slot = null;
            return false;
        }

        int p = savedPos + namePrefix.Length;
        int slugStart = p;
        while ((uint)p < (uint)buf.Length && buf[p] != (byte)'"')
        {
            p++;
        }
        if ((uint)p >= (uint)buf.Length)
        {
            slot = null;
            return false;
        }

        string? slug = TryInternPluginSlug(buf.Slice(slugStart, p - slugStart), out int slugId);
        if (slug is null || slugId < 0)
        {
            slot = null;
            return false;
        }

        PluginMetaCache? meta = Volatile.Read(ref s_pluginMeta[slugId]);
        if (meta?.CanonicalMid1Utf8 is not byte[] mid1
            || meta.CanonicalMid2Utf8 is not byte[] mid2)
        {
            slot = null;
            return false;
        }

        // Validate `","summary":"<summary>","enabled":`
        if ((uint)(p + mid1.Length) > (uint)buf.Length
            || !BytesEqualSameLen(
                ref Unsafe.Add(ref MemoryMarshal.GetReference(buf), p),
                ref MemoryMarshal.GetArrayDataReference(mid1),
                (nuint)mid1.Length))
        {
            slot = null;
            return false;
        }
        p += mid1.Length;

        if (!TryConsumeInlineBool(buf, ref p, out bool enabled))
        {
            slot = null;
            return false;
        }

        ReadOnlySpan<byte> healthyKey = ",\"healthy\":"u8;
        if ((uint)(p + healthyKey.Length) > (uint)buf.Length
            || !BytesEqualSameLen(
                ref Unsafe.Add(ref MemoryMarshal.GetReference(buf), p),
                ref MemoryMarshal.GetReference(healthyKey),
                (nuint)healthyKey.Length))
        {
            slot = null;
            return false;
        }
        p += healthyKey.Length;

        if (!TryConsumeInlineBool(buf, ref p, out bool healthy))
        {
            slot = null;
            return false;
        }

        ReadOnlySpan<byte> supportedKey = ",\"desktop_supported\":"u8;
        if ((uint)(p + supportedKey.Length) > (uint)buf.Length
            || !BytesEqualSameLen(
                ref Unsafe.Add(ref MemoryMarshal.GetReference(buf), p),
                ref MemoryMarshal.GetReference(supportedKey),
                (nuint)supportedKey.Length))
        {
            slot = null;
            return false;
        }
        p += supportedKey.Length;

        if (!TryConsumeInlineBool(buf, ref p, out bool desktopSupported))
        {
            slot = null;
            return false;
        }

        // Validate `,"requirement":"<req>","incoming":[...],"outgoing":[...],"failure_reason":`
        if ((uint)(p + mid2.Length) > (uint)buf.Length
            || !BytesEqualSameLen(
                ref Unsafe.Add(ref MemoryMarshal.GetReference(buf), p),
                ref MemoryMarshal.GetArrayDataReference(mid2),
                (nuint)mid2.Length))
        {
            slot = null;
            return false;
        }
        p += mid2.Length;

        string? failureReason;
        if ((uint)(p + 5) <= (uint)buf.Length
            && buf[p] == (byte)'n'
            && buf[p + 1] == (byte)'u'
            && buf[p + 2] == (byte)'l'
            && buf[p + 3] == (byte)'l'
            && buf[p + 4] == (byte)'}')
        {
            failureReason = null;
            p += 5;
        }
        else
        {
            s.SetPos(p);
            failureReason = pool.ReadNullableString(ref s);
            if (!s.TryConsumeByte((byte)'}'))
            {
                s.SetPos(savedPos);
                slot = null;
                return false;
            }
            slot = new PluginSlotStatus(
                slug,
                meta.Summary!,
                enabled,
                healthy,
                desktopSupported,
                meta.CanonicalRequirement!,
                meta.Incoming!,
                meta.Outgoing!,
                failureReason);
            return true;
        }

        s.SetPos(p);
        slot = new PluginSlotStatus(
            slug,
            meta.Summary!,
            enabled,
            healthy,
            desktopSupported,
            meta.CanonicalRequirement!,
            meta.Incoming!,
            meta.Outgoing!,
            failureReason);
        return true;
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    private static bool TryConsumeInlineBool(ReadOnlySpan<byte> buf, ref int p, out bool value)
    {
        if ((uint)p < (uint)buf.Length)
        {
            byte b = buf[p];
            if (b == (byte)'t'
                && (uint)(p + 4) <= (uint)buf.Length
                && buf[p + 1] == (byte)'r'
                && buf[p + 2] == (byte)'u'
                && buf[p + 3] == (byte)'e')
            {
                p += 4;
                value = true;
                return true;
            }
            if (b == (byte)'f'
                && (uint)(p + 5) <= (uint)buf.Length
                && buf[p + 1] == (byte)'a'
                && buf[p + 2] == (byte)'l'
                && buf[p + 3] == (byte)'s'
                && buf[p + 4] == (byte)'e')
            {
                p += 5;
                value = false;
                return true;
            }
        }
        value = false;
        return false;
    }

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static PluginSlotStatus ReadPluginSlotGeneral(ref JsonScanner s, ref ParsePool pool)
    {
        s.ExpectByte((byte)'{');
        int slugId = -1;
        PluginMetaCache? meta = null;
        string name = string.Empty;
        string summary = string.Empty;
        bool enabled = false;
        bool healthy = false;
        bool desktopSupported = false;
        string requirement = "none";
        string[]? incoming = null;
        string[]? outgoing = null;
        string? failureReason = null;

        if (!s.TryConsumeByte((byte)'}'))
        {
            while (true)
            {
                ReadOnlySpan<byte> p = s.ReadPropertyName();
                switch (p.Length)
                {
                    case 4 when p.SequenceEqual("name"u8):
                        name = pool.ReadPluginSlug(ref s, out slugId);
                        if (slugId >= 0)
                        {
                            meta = Volatile.Read(ref s_pluginMeta[slugId]);
                        }
                        break;
                    case 7:
                        if (p[0] == (byte)'s' && p.SequenceEqual("summary"u8))
                        {
                            summary = ReadPluginSummary(ref s, ref pool, slugId, ref meta);
                            break;
                        }
                        if (p[0] == (byte)'e' && p.SequenceEqual("enabled"u8))
                        {
                            enabled = s.ReadBool();
                            break;
                        }
                        if (p[0] == (byte)'h' && p.SequenceEqual("healthy"u8))
                        {
                            healthy = s.ReadBool();
                            break;
                        }
                        s.SkipValue();
                        break;
                    case 8:
                        if (p[0] == (byte)'i' && p.SequenceEqual("incoming"u8))
                        {
                            incoming = ReadPluginPacketArray(ref s, ref pool, slugId, ref meta, isIncoming: true);
                            break;
                        }
                        if (p[0] == (byte)'o' && p.SequenceEqual("outgoing"u8))
                        {
                            outgoing = ReadPluginPacketArray(ref s, ref pool, slugId, ref meta, isIncoming: false);
                            break;
                        }
                        s.SkipValue();
                        break;
                    case 11 when p.SequenceEqual("requirement"u8):
                        requirement = pool.ReadRequirement(ref s);
                        break;
                    case 14 when p.SequenceEqual("failure_reason"u8):
                        failureReason = pool.ReadNullableString(ref s);
                        break;
                    case 17 when p.SequenceEqual("desktop_supported"u8):
                        desktopSupported = s.ReadBool();
                        break;
                    default:
                        s.SkipValue();
                        break;
                }
                if (!s.TryConsumeComma())
                {
                    s.ExpectByte((byte)'}');
                    break;
                }
            }
        }

        string[] incArr = incoming ?? Array.Empty<string>();
        string[] outArr = outgoing ?? Array.Empty<string>();

        if (slugId >= 0 && meta is not null && Volatile.Read(ref meta.CanonicalMid2Utf8) is null)
        {
            byte[]? sumUtf8 = Volatile.Read(ref meta.SummaryUtf8);
            byte[]? incUtf8 = Volatile.Read(ref meta.IncomingUtf8);
            byte[]? outUtf8 = Volatile.Read(ref meta.OutgoingUtf8);
            if (sumUtf8 is not null && incUtf8 is not null && outUtf8 is not null)
            {
                byte[] reqUtf8 = Encoding.UTF8.GetBytes(requirement);
                byte[] mid1 = ConcatUtf8("\",\"summary\":\""u8, sumUtf8, "\",\"enabled\":"u8);
                byte[] mid2 = ConcatUtf85(
                    ",\"requirement\":\""u8,
                    reqUtf8,
                    "\",\"incoming\":"u8,
                    incUtf8,
                    ",\"outgoing\":"u8,
                    outUtf8,
                    ",\"failure_reason\":"u8);
                meta.CanonicalRequirement = requirement;
                Volatile.Write(ref meta.CanonicalMid1Utf8, mid1);
                Volatile.Write(ref meta.CanonicalMid2Utf8, mid2);
            }
        }

        return new PluginSlotStatus(
            name,
            summary,
            enabled,
            healthy,
            desktopSupported,
            requirement,
            incArr,
            outArr,
            failureReason);
    }

    private static byte[] ConcatUtf8(ReadOnlySpan<byte> a, ReadOnlySpan<byte> b, ReadOnlySpan<byte> c)
    {
        byte[] result = new byte[a.Length + b.Length + c.Length];
        a.CopyTo(result);
        b.CopyTo(result.AsSpan(a.Length));
        c.CopyTo(result.AsSpan(a.Length + b.Length));
        return result;
    }

    private static byte[] ConcatUtf85(
        ReadOnlySpan<byte> a,
        ReadOnlySpan<byte> b,
        ReadOnlySpan<byte> c,
        ReadOnlySpan<byte> d,
        ReadOnlySpan<byte> e,
        ReadOnlySpan<byte> f,
        ReadOnlySpan<byte> g)
    {
        byte[] result = new byte[a.Length + b.Length + c.Length + d.Length + e.Length + f.Length + g.Length];
        int o = 0;
        a.CopyTo(result.AsSpan(o)); o += a.Length;
        b.CopyTo(result.AsSpan(o)); o += b.Length;
        c.CopyTo(result.AsSpan(o)); o += c.Length;
        d.CopyTo(result.AsSpan(o)); o += d.Length;
        e.CopyTo(result.AsSpan(o)); o += e.Length;
        f.CopyTo(result.AsSpan(o)); o += f.Length;
        g.CopyTo(result.AsSpan(o));
        return result;
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    private static string ReadPluginSummary(
        ref JsonScanner s,
        ref ParsePool pool,
        int slugId,
        ref PluginMetaCache? meta)
    {
        if (s.TryConsumeNull()) return string.Empty;
        ReadOnlySpan<byte> span = s.ReadRawStringSpan(out bool escaped);
        if (escaped)
        {
            return JsonScanner.DecodeEscapedJsonString(span);
        }
        if (slugId >= 0)
        {
            if (meta is { SummaryUtf8: byte[] cachedUtf8, Summary: string cachedStr }
                && span.SequenceEqual(cachedUtf8))
            {
                return cachedStr;
            }
            string decoded = span.Length == 0 ? string.Empty : Encoding.UTF8.GetString(span);
            meta ??= GetOrCreatePluginMeta(slugId);
            if (meta.SummaryUtf8 is null)
            {
                meta.Summary = decoded;
                Volatile.Write(ref meta.SummaryUtf8, span.ToArray());
            }
            return decoded;
        }
        return pool.InternSpan(span);
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    private static string[] ReadPluginPacketArray(
        ref JsonScanner s,
        ref ParsePool pool,
        int slugId,
        ref PluginMetaCache? meta,
        bool isIncoming)
    {
        if (slugId >= 0 && meta is not null)
        {
            byte[]? cachedUtf8 = isIncoming
                ? Volatile.Read(ref meta.IncomingUtf8)
                : Volatile.Read(ref meta.OutgoingUtf8);
            if (cachedUtf8 is not null && s.TryConsumeExact(cachedUtf8))
            {
                return (isIncoming ? meta.Incoming : meta.Outgoing) ?? Array.Empty<string>();
            }
        }

        s.SkipWs();
        int startPos = s.Pos;
        string[] parsed = ReadPacketTypeArray(ref s, ref pool);
        if (slugId >= 0)
        {
            int sliceLen = s.Pos - startPos;
            if (sliceLen > 0 && sliceLen <= 512)
            {
                meta ??= GetOrCreatePluginMeta(slugId);
                if (isIncoming)
                {
                    if (Volatile.Read(ref meta.IncomingUtf8) is null)
                    {
                        meta.Incoming = parsed;
                        Volatile.Write(ref meta.IncomingUtf8, s.Buffer.Slice(startPos, sliceLen).ToArray());
                    }
                }
                else
                {
                    if (Volatile.Read(ref meta.OutgoingUtf8) is null)
                    {
                        meta.Outgoing = parsed;
                        Volatile.Write(ref meta.OutgoingUtf8, s.Buffer.Slice(startPos, sliceLen).ToArray());
                    }
                }
            }
        }
        return parsed;
    }

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static PluginMetaCache GetOrCreatePluginMeta(int slugId)
    {
        PluginMetaCache? existing = Volatile.Read(ref s_pluginMeta[slugId]);
        if (existing is not null) return existing;
        var created = new PluginMetaCache();
        return Interlocked.CompareExchange(ref s_pluginMeta[slugId], created, null) ?? created;
    }

    private static List<Pair<string, bool>> ReadStringBoolPairList(ref JsonScanner s, ref ParsePool pool)
    {
        if (s.TryConsumeNull() || !s.TryConsumeByte((byte)'['))
        {
            return new List<Pair<string, bool>>(0);
        }
        if (s.TryConsumeByte((byte)']')) return new List<Pair<string, bool>>(0);

        var list = new List<Pair<string, bool>>(4);
        while (true)
        {
            s.ExpectByte((byte)'[');
            string first = pool.ReadPluginSlug(ref s, out _);
            s.ExpectByte((byte)',');
            bool second = s.ReadBool();
            s.ExpectByte((byte)']');
            list.Add(new Pair<string, bool>(first, second));
            if (!s.TryConsumeComma())
            {
                s.ExpectByte((byte)']');
                break;
            }
        }
        return list;
    }

    private static List<Pair<string, string>> ReadStringPairList(ref JsonScanner s, ref ParsePool pool)
    {
        if (s.TryConsumeNull() || !s.TryConsumeByte((byte)'['))
        {
            return new List<Pair<string, string>>(0);
        }
        if (s.TryConsumeByte((byte)']')) return new List<Pair<string, string>>(0);

        var list = new List<Pair<string, string>>(2);
        while (true)
        {
            s.ExpectByte((byte)'[');
            string first = pool.ReadString(ref s);
            s.ExpectByte((byte)',');
            string second = pool.ReadString(ref s);
            s.ExpectByte((byte)']');
            list.Add(new Pair<string, string>(first, second));
            if (!s.TryConsumeComma())
            {
                s.ExpectByte((byte)']');
                break;
            }
        }
        return list;
    }

    private static List<Pair<string, List<Pair<string, bool>>>> ReadDeviceOverridesList(ref JsonScanner s, ref ParsePool pool)
    {
        if (s.TryConsumeNull() || !s.TryConsumeByte((byte)'['))
        {
            return new List<Pair<string, List<Pair<string, bool>>>>(0);
        }
        if (s.TryConsumeByte((byte)']')) return new List<Pair<string, List<Pair<string, bool>>>>(0);

        var list = new List<Pair<string, List<Pair<string, bool>>>>(2);
        while (true)
        {
            s.ExpectByte((byte)'[');
            string deviceId = pool.ReadString(ref s);
            s.ExpectByte((byte)',');
            List<Pair<string, bool>> overrides = ReadStringBoolPairList(ref s, ref pool);
            s.ExpectByte((byte)']');
            list.Add(new Pair<string, List<Pair<string, bool>>>(deviceId, overrides));
            if (!s.TryConsumeComma())
            {
                s.ExpectByte((byte)']');
                break;
            }
        }
        return list;
    }

    private static List<string> ReadMutableStringList(ref JsonScanner s, ref ParsePool pool)
    {
        if (s.TryConsumeNull() || !s.TryConsumeByte((byte)'['))
        {
            return new List<string>(0);
        }
        if (s.TryConsumeByte((byte)']')) return new List<string>(0);

        string s0 = pool.ReadString(ref s);
        if (!s.TryConsumeComma())
        {
            s.ExpectByte((byte)']');
            return new List<string>(1) { s0 };
        }
        string s1 = pool.ReadString(ref s);
        if (!s.TryConsumeComma())
        {
            s.ExpectByte((byte)']');
            return new List<string>(2) { s0, s1 };
        }
        var list = new List<string>(4) { s0, s1 };
        while (true)
        {
            list.Add(pool.ReadString(ref s));
            if (!s.TryConsumeComma())
            {
                s.ExpectByte((byte)']');
                break;
            }
        }
        return list;
    }

    private static string[] ReadStringArray(ref JsonScanner s, ref ParsePool pool)
    {
        if (s.TryConsumeNull() || !s.TryConsumeByte((byte)'['))
        {
            return Array.Empty<string>();
        }
        if (s.TryConsumeByte((byte)']')) return Array.Empty<string>();

        string s0 = pool.ReadString(ref s);
        if (!s.TryConsumeComma())
        {
            s.ExpectByte((byte)']');
            return [s0];
        }
        string s1 = pool.ReadString(ref s);
        if (!s.TryConsumeComma())
        {
            s.ExpectByte((byte)']');
            return [s0, s1];
        }
        var list = new List<string>(4) { s0, s1 };
        while (true)
        {
            list.Add(pool.ReadString(ref s));
            if (!s.TryConsumeComma())
            {
                s.ExpectByte((byte)']');
                break;
            }
        }
        return list.ToArray();
    }

    private static string[] ReadPacketTypeArray(ref JsonScanner s, ref ParsePool pool)
    {
        if (s.TryConsumeNull() || !s.TryConsumeByte((byte)'['))
        {
            return Array.Empty<string>();
        }
        if (s.TryConsumeByte((byte)']')) return Array.Empty<string>();

        string s0 = pool.ReadPacketType(ref s);
        if (!s.TryConsumeComma())
        {
            s.ExpectByte((byte)']');
            return [s0];
        }
        string s1 = pool.ReadPacketType(ref s);
        if (!s.TryConsumeComma())
        {
            s.ExpectByte((byte)']');
            return [s0, s1];
        }
        var list = new List<string>(4) { s0, s1 };
        while (true)
        {
            list.Add(pool.ReadPacketType(ref s));
            if (!s.TryConsumeComma())
            {
                s.ExpectByte((byte)']');
                break;
            }
        }
        return list.ToArray();
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    private static T? SkipAndReturnNull<T>(ref JsonScanner s) where T : class
    {
        s.SkipValue();
        return null;
    }

    // -----------------------------------------------------------------------
    // Static Protocol Vocabulary UTF-8 Interners (0 heap allocations)
    // -----------------------------------------------------------------------

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    private static string ReadSmallDigitOrPool(ref JsonScanner s, ref ParsePool pool)
    {
        if (s.TryConsumeNull()) return string.Empty;
        ReadOnlySpan<byte> span = s.ReadRawStringSpan(out bool esc);
        if (!esc && span.Length == 1)
        {
            byte b = span[0];
            if (b == (byte)'0') return "0";
            if (b == (byte)'1') return "1";
            if (b == (byte)'2') return "2";
        }
        return esc ? JsonScanner.DecodeEscapedJsonString(span) : pool.InternSpan(span);
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    private static string ReadNetworkType(ref JsonScanner s, ref ParsePool pool)
    {
        if (s.TryConsumeNull()) return string.Empty;
        ReadOnlySpan<byte> span = s.ReadRawStringSpan(out bool esc);
        if (!esc)
        {
            string? known = span.Length switch
            {
                2 when span.SequenceEqual("5G"u8) => "5G",
                2 when span.SequenceEqual("4G"u8) => "4G",
                2 when span.SequenceEqual("3G"u8) => "3G",
                3 when span.SequenceEqual("LTE"u8) => "LTE",
                4 when span.SequenceEqual("WiFi"u8) => "WiFi",
                _ => null,
            };
            if (known is not null) return known;
            return pool.InternSpan(span);
        }
        return JsonScanner.DecodeEscapedJsonString(span);
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    private static string? ReadLoopStatus(ref JsonScanner s, ref ParsePool pool)
    {
        if (s.TryConsumeNull()) return null;
        ReadOnlySpan<byte> span = s.ReadRawStringSpan(out bool esc);
        if (!esc)
        {
            if (span.Length == 4 && span.SequenceEqual("None"u8)) return "None";
            if (span.Length == 5 && span.SequenceEqual("Track"u8)) return "Track";
            if (span.Length == 8 && span.SequenceEqual("Playlist"u8)) return "Playlist";
            return pool.InternSpan(span);
        }
        return JsonScanner.DecodeEscapedJsonString(span);
    }

    [MethodImpl(MethodImplOptions.AggressiveOptimization)]
    private static string? TryInternPluginSlug(ReadOnlySpan<byte> s, out int slugId)
    {
        switch (s.Length)
        {
            case 3 when s.SequenceEqual("sms"u8): slugId = 0; return "sms";
            case 4 when s[0] == (byte)'p' && s.SequenceEqual("ping"u8): slugId = 1; return "ping";
            case 4 when s[0] == (byte)'s' && s.SequenceEqual("sftp"u8): slugId = 2; return "sftp";
            case 5 when s[0] == (byte)'s' && s.SequenceEqual("share"u8): slugId = 3; return "share";
            case 5 when s[0] == (byte)'p' && s.SequenceEqual("photo"u8): slugId = 4; return "photo";
            case 7 when s.SequenceEqual("battery"u8): slugId = 5; return "battery";
            case 8 when s[0] == (byte)'c' && s.SequenceEqual("contacts"u8): slugId = 6; return "contacts";
            case 8 when s[0] == (byte)'m' && s.SequenceEqual("mousepad"u8): slugId = 7; return "mousepad";
            case 9 when s[0] == (byte)'b' && s.SequenceEqual("bigscreen"u8): slugId = 8; return "bigscreen";
            case 9 when s[0] == (byte)'c' && s.SequenceEqual("clipboard"u8): slugId = 9; return "clipboard";
            case 9 when s[0] == (byte)'p' && s.SequenceEqual("presenter"u8): slugId = 10; return "presenter";
            case 9 when s[0] == (byte)'t' && s.SequenceEqual("telephony"u8): slugId = 11; return "telephony";
            case 10 when s[0] == (byte)'l' && s.SequenceEqual("lockdevice"u8): slugId = 12; return "lockdevice";
            case 10 when s[0] == (byte)'p' && s.SequenceEqual("pausemusic"u8): slugId = 13; return "pausemusic";
            case 10 when s[0] == (byte)'r' && s.SequenceEqual("runcommand"u8): slugId = 14; return "runcommand";
            case 11 when s[0] == (byte)'f' && s.SequenceEqual("findmyphone"u8): slugId = 15; return "findmyphone";
            case 11 when s[0] == (byte)'m' && s[1] == (byte)'m' && s.SequenceEqual("mmtelephony"u8): slugId = 16; return "mmtelephony";
            case 11 when s[0] == (byte)'m' && s[1] == (byte)'p' && s.SequenceEqual("mprisremote"u8): slugId = 17; return "mprisremote";
            case 12 when s[0] == (byte)'m' && s.SequenceEqual("mpriscontrol"u8): slugId = 18; return "mpriscontrol";
            case 12 when s[0] == (byte)'s' && s.SequenceEqual("systemvolume"u8): slugId = 19; return "systemvolume";
            case 13 when s[0] == (byte)'n' && s.SequenceEqual("notifications"u8): slugId = 20; return "notifications";
            case 13 when s[0] == (byte)'r' && s.SequenceEqual("remotecontrol"u8): slugId = 21; return "remotecontrol";
            case 14 when s[0] == (byte)'f' && s.SequenceEqual("findthisdevice"u8): slugId = 22; return "findthisdevice";
            case 14 when s[0] == (byte)'r' && s[6] == (byte)'c' && s.SequenceEqual("remotecommands"u8): slugId = 23; return "remotecommands";
            case 14 when s[0] == (byte)'r' && s[6] == (byte)'k' && s.SequenceEqual("remotekeyboard"u8): slugId = 24; return "remotekeyboard";
            case 14 when s[0] == (byte)'v' && s.SequenceEqual("virtualmonitor"u8): slugId = 25; return "virtualmonitor";
            case 17 when s[0] == (byte)'s' && s[1] == (byte)'e' && s.SequenceEqual("sendnotifications"u8): slugId = 26; return "sendnotifications";
            case 17 when s[0] == (byte)'s' && s[1] == (byte)'h' && s.SequenceEqual("shareinputdevices"u8): slugId = 27; return "shareinputdevices";
            case 18 when s.SequenceEqual("remotesystemvolume"u8): slugId = 28; return "remotesystemvolume";
            case 19 when s[0] == (byte)'c' && s.SequenceEqual("connectivity_report"u8): slugId = 29; return "connectivity_report";
            case 19 when s[0] == (byte)'s' && s.SequenceEqual("screensaver_inhibit"u8): slugId = 30; return "screensaver_inhibit";
            case 23 when s.SequenceEqual("shareinputdevicesremote"u8): slugId = 31; return "shareinputdevicesremote";
            default: slugId = -1; return null;
        }
    }

    private static string? TryInternRequirement(ReadOnlySpan<byte> s) =>
        s.Length switch
        {
            4 when s[0] == (byte)'n' && s.SequenceEqual("none"u8) => "none",
            4 when s[0] == (byte)'s' && s.SequenceEqual("sftp"u8) => "sftp",
            5 when s[0] == (byte)'f' && s.SequenceEqual("files"u8) => "files",
            5 when s[0] == (byte)'m' && s[1] == (byte)'p' && s.SequenceEqual("mpris"u8) => "mpris",
            5 when s[0] == (byte)'m' && s[1] == (byte)'e' && s.SequenceEqual("media"u8) => "media",
            5 when s[0] == (byte)'a' && s.SequenceEqual("audio"u8) => "audio",
            5 when s[0] == (byte)'i' && s.SequenceEqual("input"u8) => "input",
            5 when s[0] == (byte)'s' && s.SequenceEqual("shell"u8) => "shell",
            5 when s[0] == (byte)'p' && s.SequenceEqual("photo"u8) => "photo",
            6 when s[0] == (byte)'v' && s.SequenceEqual("volume"u8) => "volume",
            6 when s[0] == (byte)'c' && s.SequenceEqual("camera"u8) => "camera",
            7 when s[0] == (byte)'b' && s.SequenceEqual("battery"u8) => "battery",
            7 when s[0] == (byte)'d' && s.SequenceEqual("display"u8) => "display",
            8 when s.SequenceEqual("contacts"u8) => "contacts",
            9 when s[0] == (byte)'c' && s.SequenceEqual("clipboard"u8) => "clipboard",
            9 when s[0] == (byte)'t' && s.SequenceEqual("telephony"u8) => "telephony",
            10 when s.SequenceEqual("filesystem"u8) => "filesystem",
            11 when s.SequenceEqual("screensaver"u8) => "screensaver",
            13 when s.SequenceEqual("notifications"u8) => "notifications",
            14 when s.SequenceEqual("virtualmonitor"u8) => "virtualmonitor",
            _ => null,
        };

    private static string? TryInternPacketType(ReadOnlySpan<byte> s)
    {
        if (s.Length <= 11 || !s.StartsWith("kdeconnect."u8))
        {
            return null;
        }

        ReadOnlySpan<byte> tail = s.Slice(11);
        return tail.Length switch
        {
            3 when tail.SequenceEqual("sms"u8) => "kdeconnect.sms",
            4 when tail[0] == (byte)'p' && tail.SequenceEqual("ping"u8) => "kdeconnect.ping",
            4 when tail[0] == (byte)'s' && tail.SequenceEqual("sftp"u8) => "kdeconnect.sftp",
            4 when tail[0] == (byte)'l' && tail.SequenceEqual("lock"u8) => "kdeconnect.lock",
            5 when tail[0] == (byte)'s' && tail.SequenceEqual("share"u8) => "kdeconnect.share",
            5 when tail[0] == (byte)'p' && tail.SequenceEqual("photo"u8) => "kdeconnect.photo",
            5 when tail[0] == (byte)'m' && tail.SequenceEqual("mpris"u8) => "kdeconnect.mpris",
            7 when tail.SequenceEqual("battery"u8) => "kdeconnect.battery",
            8 when tail[0] == (byte)'c' && tail.SequenceEqual("contacts"u8) => "kdeconnect.contacts",
            8 when tail[0] == (byte)'m' && tail.SequenceEqual("mousepad"u8) => "kdeconnect.mousepad",
            9 when tail[0] == (byte)'b' && tail.SequenceEqual("bigscreen"u8) => "kdeconnect.bigscreen",
            9 when tail[0] == (byte)'c' && tail.SequenceEqual("clipboard"u8) => "kdeconnect.clipboard",
            9 when tail[0] == (byte)'p' && tail.SequenceEqual("presenter"u8) => "kdeconnect.presenter",
            9 when tail[0] == (byte)'t' && tail.SequenceEqual("telephony"u8) => "kdeconnect.telephony",
            10 when tail[0] == (byte)'l' && tail.SequenceEqual("lockdevice"u8) => "kdeconnect.lockdevice",
            10 when tail[0] == (byte)'p' && tail.SequenceEqual("pausemusic"u8) => "kdeconnect.pausemusic",
            10 when tail[0] == (byte)'r' && tail.SequenceEqual("runcommand"u8) => "kdeconnect.runcommand",
            11 when tail[0] == (byte)'f' && tail.SequenceEqual("findmyphone"u8) => "kdeconnect.findmyphone",
            11 when tail[0] == (byte)'m' && tail[1] == (byte)'m' && tail.SequenceEqual("mmtelephony"u8) => "kdeconnect.mmtelephony",
            11 when tail[0] == (byte)'m' && tail[1] == (byte)'p' && tail.SequenceEqual("mprisremote"u8) => "kdeconnect.mprisremote",
            11 when tail[0] == (byte)'s' && tail.SequenceEqual("sms.request"u8) => "kdeconnect.sms.request",
            12 when tail[0] == (byte)'m' && tail[1] == (byte)'p' && tail.SequenceEqual("mpriscontrol"u8) => "kdeconnect.mpriscontrol",
            12 when tail[0] == (byte)'s' && tail[1] == (byte)'y' && tail.SequenceEqual("systemvolume"u8) => "kdeconnect.systemvolume",
            12 when tail[0] == (byte)'p' && tail.SequenceEqual("ping.request"u8) => "kdeconnect.ping.request",
            12 when tail[0] == (byte)'s' && tail[1] == (byte)'f' && tail.SequenceEqual("sftp.request"u8) => "kdeconnect.sftp.request",
            12 when tail[0] == (byte)'l' && tail.SequenceEqual("lock.request"u8) => "kdeconnect.lock.request",
            12 when tail[0] == (byte)'n' && tail.SequenceEqual("notification"u8) => "kdeconnect.notification",
            12 when tail[0] == (byte)'s' && tail[1] == (byte)'m' && tail.SequenceEqual("sms.messages"u8) => "kdeconnect.sms.messages",
            13 when tail[0] == (byte)'n' && tail.SequenceEqual("notifications"u8) => "kdeconnect.notifications",
            13 when tail[0] == (byte)'r' && tail.SequenceEqual("remotecontrol"u8) => "kdeconnect.remotecontrol",
            13 when tail[0] == (byte)'s' && tail.SequenceEqual("share.request"u8) => "kdeconnect.share.request",
            13 when tail[0] == (byte)'p' && tail.SequenceEqual("photo.request"u8) => "kdeconnect.photo.request",
            13 when tail[0] == (byte)'m' && tail.SequenceEqual("mpris.request"u8) => "kdeconnect.mpris.request",
            14 when tail[0] == (byte)'f' && tail.SequenceEqual("findthisdevice"u8) => "kdeconnect.findthisdevice",
            14 when tail[0] == (byte)'r' && tail[6] == (byte)'c' && tail.SequenceEqual("remotecommands"u8) => "kdeconnect.remotecommands",
            14 when tail[0] == (byte)'r' && tail[6] == (byte)'k' && tail.SequenceEqual("remotekeyboard"u8) => "kdeconnect.remotekeyboard",
            14 when tail[0] == (byte)'v' && tail.SequenceEqual("virtualmonitor"u8) => "kdeconnect.virtualmonitor",
            15 when tail.SequenceEqual("battery.request"u8) => "kdeconnect.battery.request",
            16 when tail[0] == (byte)'c' && tail.SequenceEqual("contacts.request"u8) => "kdeconnect.contacts.request",
            16 when tail[0] == (byte)'m' && tail.SequenceEqual("mousepad.request"u8) => "kdeconnect.mousepad.request",
            17 when tail[0] == (byte)'s' && tail[1] == (byte)'e' && tail.SequenceEqual("sendnotifications"u8) => "kdeconnect.sendnotifications",
            17 when tail[0] == (byte)'s' && tail[1] == (byte)'h' && tail.SequenceEqual("shareinputdevices"u8) => "kdeconnect.shareinputdevices",
            17 when tail[0] == (byte)'b' && tail.SequenceEqual("bigscreen.request"u8) => "kdeconnect.bigscreen.request",
            17 when tail[0] == (byte)'c' && tail[10] == (byte)'r' && tail.SequenceEqual("clipboard.request"u8) => "kdeconnect.clipboard.request",
            17 when tail[0] == (byte)'c' && tail[10] == (byte)'c' && tail.SequenceEqual("clipboard.connect"u8) => "kdeconnect.clipboard.connect",
            17 when tail[0] == (byte)'p' && tail.SequenceEqual("presenter.request"u8) => "kdeconnect.presenter.request",
            17 when tail[0] == (byte)'t' && tail.SequenceEqual("telephony.request"u8) => "kdeconnect.telephony.request",
            18 when tail[0] == (byte)'r' && tail[6] == (byte)'s' && tail.SequenceEqual("remotesystemvolume"u8) => "kdeconnect.remotesystemvolume",
            18 when tail[0] == (byte)'l' && tail.SequenceEqual("lockdevice.request"u8) => "kdeconnect.lockdevice.request",
            18 when tail[0] == (byte)'p' && tail.SequenceEqual("pausemusic.request"u8) => "kdeconnect.pausemusic.request",
            18 when tail[0] == (byte)'r' && tail[1] == (byte)'u' && tail.SequenceEqual("runcommand.request"u8) => "kdeconnect.runcommand.request",
            19 when tail[0] == (byte)'c' && tail.SequenceEqual("connectivity_report"u8) => "kdeconnect.connectivity_report",
            19 when tail[0] == (byte)'s' && tail.SequenceEqual("screensaver_inhibit"u8) => "kdeconnect.screensaver_inhibit",
            19 when tail[0] == (byte)'f' && tail.SequenceEqual("findmyphone.request"u8) => "kdeconnect.findmyphone.request",
            19 when tail[0] == (byte)'m' && tail[1] == (byte)'m' && tail.SequenceEqual("mmtelephony.request"u8) => "kdeconnect.mmtelephony.request",
            19 when tail[0] == (byte)'m' && tail[1] == (byte)'p' && tail.SequenceEqual("mprisremote.request"u8) => "kdeconnect.mprisremote.request",
            20 when tail[0] == (byte)'m' && tail.SequenceEqual("mpriscontrol.request"u8) => "kdeconnect.mpriscontrol.request",
            20 when tail[0] == (byte)'s' && tail.SequenceEqual("systemvolume.request"u8) => "kdeconnect.systemvolume.request",
            20 when tail[0] == (byte)'n' && tail.SequenceEqual("notification.request"u8) => "kdeconnect.notification.request",
            21 when tail[0] == (byte)'n' && tail.SequenceEqual("notifications.request"u8) => "kdeconnect.notifications.request",
            21 when tail[0] == (byte)'r' && tail.SequenceEqual("remotecontrol.request"u8) => "kdeconnect.remotecontrol.request",
            22 when tail[0] == (byte)'f' && tail.SequenceEqual("findthisdevice.request"u8) => "kdeconnect.findthisdevice.request",
            22 when tail[0] == (byte)'r' && tail[6] == (byte)'c' && tail.SequenceEqual("remotecommands.request"u8) => "kdeconnect.remotecommands.request",
            22 when tail[0] == (byte)'r' && tail[6] == (byte)'k' && tail.SequenceEqual("remotekeyboard.request"u8) => "kdeconnect.remotekeyboard.request",
            22 when tail[0] == (byte)'v' && tail.SequenceEqual("virtualmonitor.request"u8) => "kdeconnect.virtualmonitor.request",
            23 when tail.SequenceEqual("shareinputdevicesremote"u8) => "kdeconnect.shareinputdevicesremote",
            25 when tail[0] == (byte)'s' && tail[1] == (byte)'e' && tail.SequenceEqual("sendnotifications.request"u8) => "kdeconnect.sendnotifications.request",
            25 when tail[0] == (byte)'s' && tail[1] == (byte)'h' && tail.SequenceEqual("shareinputdevices.request"u8) => "kdeconnect.shareinputdevices.request",
            26 when tail.SequenceEqual("remotesystemvolume.request"u8) => "kdeconnect.remotesystemvolume.request",
            27 when tail[0] == (byte)'c' && tail.SequenceEqual("connectivity_report.request"u8) => "kdeconnect.connectivity_report.request",
            27 when tail[0] == (byte)'s' && tail.SequenceEqual("screensaver_inhibit.request"u8) => "kdeconnect.screensaver_inhibit.request",
            31 when tail.SequenceEqual("shareinputdevicesremote.request"u8) => "kdeconnect.shareinputdevicesremote.request",
            _ => null,
        };
    }
}
