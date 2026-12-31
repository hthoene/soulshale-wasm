// The data plugins send each other, as bytes: CBOR (RFC 8949) with exactly the types of Data. It is
// written in the shortest form, fields in the order of their names' bytes, numbers with a point as
// 64 bits. Read are numbers with a point of every length; tags, lengths left open, other keys than
// text and a field that comes twice are refused.

#nullable enable

using System;
using System.Buffers.Binary;
using System.Collections.Generic;
using System.IO;
using System.Text;

namespace Soulshale
{
    /// <summary>A request or an answer between plugins: named fields. A value is null, a bool, an
    /// int, uint or long (read as long), a double, a string, a byte[], a List&lt;object?&gt; or a
    /// Data: <code>new Data { ["item"] = "diamond", ["count"] = 3 }</code>
    /// <para>The methods that name a type throw when the field is missing or of another type. In the
    /// answer of a call the code is <c>InteropStatus.Unclear</c>: the function ran, so never call
    /// again. Everywhere else it is <c>Status.InvalidArgument</c>.</para></summary>
    public sealed class Data : Dictionary<string, object?>
    {
        private const int MaxDepth = 32;
        private static readonly UTF8Encoding Utf8 = new(false, true);

        /// Whether it is the answer of a call, or lies in one.
        private bool answer;

        /// <summary>A field that is a text.</summary>
        public string Text(string name) => Field<string>(name);

        /// <summary>A field that is a whole number.</summary>
        public long Int(string name) => Field<long>(name);

        /// <summary>A field that is true or false.</summary>
        public bool Bool(string name) => Field<bool>(name);

        /// <summary>A field that is a number.</summary>
        public double Float(string name) =>
            TryGetValue(name, out var v) && v is long whole ? whole : Field<double>(name);

        private T Field<T>(string name) => TryGetValue(name, out var v) && v is T value
            ? value
            : throw Missing($"the field {name} is missing or no {typeof(T).Name}");

        private SoulshaleException Missing(string why) => answer ? Unreadable(why) : Invalid(why);

        private static SoulshaleException Unreadable(string why) =>
            new(Abi.InteropStatus.Unclear, "the function ran, but its answer cannot be read: " + why);

        private static SoulshaleException Invalid(string why) => new(Abi.Status.InvalidArgument, why);

        private static SoulshaleException Broken(string why) => Invalid("the data is not readable: " + why);

        internal byte[] Encode()
        {
            var output = new MemoryStream();
            Write(output, this, 0);
            return output.ToArray();
        }

        internal static Data Decode(byte[] bytes) => Decode(bytes, false);

        /// <summary>The answer of a function that ran.</summary>
        internal static Data DecodeAnswer(byte[] bytes)
        {
            try
            {
                return Decode(bytes, true);
            }
            catch (SoulshaleException e)
            {
                throw Unreadable(e.Message);
            }
        }

        private static Data Decode(byte[] bytes, bool answer)
        {
            var reader = new Reader(bytes, answer);
            var value = reader.Value(0);
            if (!reader.AtEnd)
            {
                throw Broken("there is more behind it");
            }
            return value as Data ?? throw Broken("it has no fields");
        }

        private static void Head(Stream output, int kind, ulong n)
        {
            kind <<= 5;
            Span<byte> number = stackalloc byte[8];
            BinaryPrimitives.WriteUInt64BigEndian(number, n);
            var (low, length) = n switch
            {
                < 24 => ((int)n, 0),
                <= byte.MaxValue => (24, 1),
                <= ushort.MaxValue => (25, 2),
                <= uint.MaxValue => (26, 4),
                _ => (27, 8),
            };
            output.WriteByte((byte)(kind | low));
            output.Write(number.Slice(8 - length));
        }

        private static byte[] TextBytes(string text)
        {
            try
            {
                return Utf8.GetBytes(text);
            }
            catch (EncoderFallbackException)
            {
                throw Invalid("a text to send is not Unicode");
            }
        }

        private static void WriteBytes(Stream output, int kind, byte[] bytes)
        {
            Head(output, kind, (ulong)bytes.Length);
            output.Write(bytes);
        }

        private static void Write(Stream output, object? value, int depth)
        {
            if (value is Data or List<object?> && depth == MaxDepth)
            {
                throw new SoulshaleException(Abi.Status.Limit, "the data lies too deep");
            }
            switch (value)
            {
                case null:
                    output.WriteByte(0xf6);
                    break;
                case bool v:
                    output.WriteByte((byte)(v ? 0xf5 : 0xf4));
                    break;
                case int v:
                    Write(output, (long)v, depth);
                    break;
                case uint v:
                    Write(output, (long)v, depth);
                    break;
                case long v:
                    Head(output, v < 0 ? 1 : 0, (ulong)(v < 0 ? -1 - v : v));
                    break;
                case float v:
                    Write(output, (double)v, depth);
                    break;
                case double v:
                    output.WriteByte(0xfb);
                    Span<byte> number = stackalloc byte[8];
                    BinaryPrimitives.WriteDoubleBigEndian(number, v);
                    output.Write(number);
                    break;
                case string v:
                    WriteBytes(output, 3, TextBytes(v));
                    break;
                case byte[] v:
                    WriteBytes(output, 2, v);
                    break;
                case List<object?> list:
                    Head(output, 4, (ulong)list.Count);
                    foreach (var item in list)
                    {
                        Write(output, item, depth + 1);
                    }
                    break;
                case Data data:
                    var fields = new List<(byte[] Name, object? Value)>();
                    foreach (var (name, item) in data)
                    {
                        fields.Add((TextBytes(name), item));
                    }
                    fields.Sort((a, b) => a.Name.AsSpan().SequenceCompareTo(b.Name));
                    Head(output, 5, (ulong)fields.Count);
                    foreach (var (name, item) in fields)
                    {
                        WriteBytes(output, 3, name);
                        Write(output, item, depth + 1);
                    }
                    break;
                default:
                    throw Invalid($"a value of the type {value.GetType().Name} cannot be sent");
            }
        }

        private sealed class Reader
        {
            private readonly byte[] bytes;
            private readonly bool answer;
            private int at;

            internal Reader(byte[] bytes, bool answer) => (this.bytes, this.answer) = (bytes, answer);

            internal bool AtEnd => at == bytes.Length;

            private ReadOnlySpan<byte> Take(ulong n)
            {
                if (n > (ulong)(bytes.Length - at))
                {
                    throw Broken("it ends too early");
                }
                var taken = new ReadOnlySpan<byte>(bytes, at, (int)n);
                at += (int)n;
                return taken;
            }

            /// <summary>The start of a value: its kind, the low bits of its first byte and its
            /// number.</summary>
            private (int Kind, int Low, ulong N) Head()
            {
                int first = Take(1)[0];
                var low = first & 0x1f;
                if (low < 24)
                {
                    return (first >> 5, low, (ulong)low);
                }
                if (low > 27)
                {
                    throw Broken("a length is left open");
                }
                ulong n = 0;
                foreach (var b in Take(1UL << (low - 24)))
                {
                    n = n << 8 | b;
                }
                return (first >> 5, low, n);
            }

            private string Text(ulong n)
            {
                try
                {
                    return Utf8.GetString(Take(n));
                }
                catch (DecoderFallbackException)
                {
                    throw Broken("a text is not UTF-8");
                }
            }

            internal object? Value(int depth)
            {
                var (kind, low, n) = Head();
                if (kind <= 1 && n > long.MaxValue)
                {
                    throw Broken("a number has more than 64 bits");
                }
                if (kind is 4 or 5 && depth == MaxDepth)
                {
                    throw Broken("it lies too deep");
                }
                switch (kind)
                {
                    case 0:
                        return (long)n;
                    case 1:
                        return -1 - (long)n;
                    case 2:
                        return Take(n).ToArray();
                    case 3:
                        return Text(n);
                    case 4:
                        // Every item takes a byte at least, so a wrong count ends with the data.
                        var list = new List<object?>();
                        for (; n > 0; n--)
                        {
                            list.Add(Value(depth + 1));
                        }
                        return list;
                    case 5:
                        var data = new Data { answer = answer };
                        for (; n > 0; n--)
                        {
                            var (nameKind, _, length) = Head();
                            if (nameKind != 3)
                            {
                                throw Broken("a field's name is no text");
                            }
                            if (!data.TryAdd(Text(length), Value(depth + 1)))
                            {
                                throw Broken("a field is there twice");
                            }
                        }
                        return data;
                    case 7:
                        return low switch
                        {
                            20 => false,
                            21 => true,
                            22 => null,
                            25 => (double)BitConverter.UInt16BitsToHalf((ushort)n),
                            26 => (double)BitConverter.UInt32BitsToSingle((uint)n),
                            27 => BitConverter.UInt64BitsToDouble(n),
                            _ => throw Broken("it has a type plugins do not exchange"),
                        };
                    default:
                        throw Broken("it has a tag");
                }
            }
        }
    }
}
