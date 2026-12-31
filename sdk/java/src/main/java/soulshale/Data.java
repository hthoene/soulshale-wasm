package soulshale;

import java.io.ByteArrayOutputStream;
import java.nio.ByteBuffer;
import java.nio.CharBuffer;
import java.nio.charset.CharacterCodingException;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

/**
 * A request or an answer between plugins: named fields. A value is null, a Boolean, an Integer or
 * Long (read as Long), a Double, a String, a byte[], a List or a Data:
 * {@code new Data().with("item", "diamond").with("count", 3)}
 *
 * <p>The methods that name a type throw when the field is missing or of another type. In the answer of
 * a call the code is {@code InteropStatus.UNCLEAR}: the function ran, so never call again. Everywhere
 * else it is {@code Status.INVALID_ARGUMENT}.
 */
public final class Data {
    // As bytes this is CBOR (RFC 8949) with exactly these types. It is written in the shortest form,
    // fields in the order of their names' bytes, numbers with a point as 64 bits. Read are numbers
    // with a point of every length; tags, lengths left open, other keys than text and a field that
    // comes twice are refused.

    private static final int MAX_DEPTH = 32;

    private final Map<String, Object> fields = new LinkedHashMap<>();
    /** Whether it is the answer of a call, or lies in one. */
    private final boolean answer;

    /** Without fields so far. */
    public Data() {
        this(false);
    }

    private Data(boolean answer) {
        this.answer = answer;
    }

    /** Sets a field and answers this. */
    public Data with(String name, Object value) {
        fields.put(name, value);
        return this;
    }

    /** All fields, by their names. */
    public Map<String, Object> fields() {
        return fields;
    }

    /** A field; null where there is none. */
    public Object get(String name) {
        return fields.get(name);
    }

    /** A field that is a text. */
    public String text(String name) {
        return get(name) instanceof String v ? v : missing(name, "text");
    }

    /** A field that is a whole number. */
    public long integer(String name) {
        return get(name) instanceof Number v && !(v instanceof Double) ? v.longValue() : missing(name, "whole number");
    }

    /** A field that is true or false. */
    public boolean bool(String name) {
        return get(name) instanceof Boolean v ? v : missing(name, "boolean");
    }

    /** A field that is a number. */
    public double number(String name) {
        return get(name) instanceof Number v ? v.doubleValue() : missing(name, "number");
    }

    private <T> T missing(String name, String type) {
        String why = "the field " + name + " is missing or no " + type;
        throw answer ? unreadable(why) : invalid(why);
    }

    private static SoulshaleException unreadable(String why) {
        return new SoulshaleException(Abi.InteropStatus.UNCLEAR,
                "the function ran, but its answer cannot be read: " + why);
    }

    private static SoulshaleException invalid(String why) {
        return new SoulshaleException(Abi.Status.INVALID_ARGUMENT, why);
    }

    private static SoulshaleException broken(String why) {
        return invalid("the data is not readable: " + why);
    }

    byte[] encode() {
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        write(out, this, 0);
        return out.toByteArray();
    }

    static Data decode(byte[] bytes) {
        return decode(bytes, false);
    }

    /** The answer of a function that ran. */
    static Data decodeAnswer(byte[] bytes) {
        try {
            return decode(bytes, true);
        } catch (SoulshaleException e) {
            throw unreadable(e.getMessage());
        }
    }

    private static Data decode(byte[] bytes, boolean answer) {
        Reader reader = new Reader(bytes, answer);
        Object value = reader.value(0);
        if (reader.at != bytes.length) {
            throw broken("there is more behind it");
        }
        if (value instanceof Data data) {
            return data;
        }
        throw broken("it has no fields");
    }

    /** The last {@code length} bytes of {@code n}. */
    private static void number(ByteArrayOutputStream out, int length, long n) {
        for (int i = length - 1; i >= 0; i--) {
            out.write((int) (n >>> (8 * i)));
        }
    }

    private static void head(ByteArrayOutputStream out, int kind, long n) {
        int low = n < 24 ? (int) n : n < 1L << 8 ? 24 : n < 1L << 16 ? 25 : n < 1L << 32 ? 26 : 27;
        out.write(kind << 5 | low);
        if (low >= 24) {
            number(out, 1 << (low - 24), n);
        }
    }

    private static void bytes(ByteArrayOutputStream out, int kind, byte[] bytes) {
        head(out, kind, bytes.length);
        out.write(bytes, 0, bytes.length);
    }

    private static byte[] utf8(String text) {
        try {
            ByteBuffer out = StandardCharsets.UTF_8.newEncoder().encode(CharBuffer.wrap(text));
            byte[] bytes = new byte[out.remaining()];
            out.get(bytes);
            return bytes;
        } catch (CharacterCodingException e) {
            throw invalid("a text to send is not Unicode");
        }
    }

    private static void write(ByteArrayOutputStream out, Object value, int depth) {
        if ((value instanceof Data || value instanceof List) && depth == MAX_DEPTH) {
            throw new SoulshaleException(Abi.Status.LIMIT, "the data lies too deep");
        }
        if (value == null) {
            out.write(0xf6);
        } else if (value instanceof Boolean v) {
            out.write(v ? 0xf5 : 0xf4);
        } else if (value instanceof Integer || value instanceof Long) {
            long v = ((Number) value).longValue();
            head(out, v < 0 ? 1 : 0, v < 0 ? -1 - v : v);
        } else if (value instanceof Double v) {
            out.write(0xfb);
            number(out, 8, Double.doubleToRawLongBits(v));
        } else if (value instanceof String v) {
            bytes(out, 3, utf8(v));
        } else if (value instanceof byte[] v) {
            bytes(out, 2, v);
        } else if (value instanceof List<?> list) {
            head(out, 4, list.size());
            for (Object item : list) {
                write(out, item, depth + 1);
            }
        } else if (value instanceof Data data) {
            List<Map.Entry<byte[], Object>> named = new ArrayList<>();
            data.fields.forEach((name, item) -> named.add(new java.util.AbstractMap.SimpleEntry<>(utf8(name), item)));
            named.sort((a, b) -> compare(a.getKey(), b.getKey()));
            head(out, 5, named.size());
            for (Map.Entry<byte[], Object> field : named) {
                bytes(out, 3, field.getKey());
                write(out, field.getValue(), depth + 1);
            }
        } else {
            throw invalid("a value of the type " + value.getClass().getName() + " cannot be sent");
        }
    }

    private static int compare(byte[] a, byte[] b) {
        for (int i = 0; i < a.length && i < b.length; i++) {
            if (a[i] != b[i]) {
                return (a[i] & 0xff) - (b[i] & 0xff);
            }
        }
        return a.length - b.length;
    }

    private static final class Reader {
        private final byte[] bytes;
        private final boolean answer;
        private int at;
        /** The low bits of the first byte of the last head. */
        private int low;
        /** The number of the last head. */
        private long n;

        Reader(byte[] bytes, boolean answer) {
            this.bytes = bytes;
            this.answer = answer;
        }

        /** Goes over {@code count} bytes (unsigned) and answers where they start. */
        private int skip(long count) {
            if (count < 0 || count > bytes.length - at) {
                throw broken("it ends too early");
            }
            int start = at;
            at += (int) count;
            return start;
        }

        /** Reads the start of a value and answers its kind. */
        private int head() {
            int first = bytes[skip(1)] & 0xff;
            low = first & 0x1f;
            n = low;
            if (low > 27) {
                throw broken("a length is left open");
            }
            if (low >= 24) {
                int length = 1 << (low - 24);
                int start = skip(length);
                n = 0;
                for (int i = 0; i < length; i++) {
                    n = n << 8 | bytes[start + i] & 0xff;
                }
            }
            return first >> 5;
        }

        private byte[] take(long count) {
            int start = skip(count);
            return Arrays.copyOfRange(bytes, start, at);
        }

        private String text() {
            try {
                return StandardCharsets.UTF_8.newDecoder().decode(ByteBuffer.wrap(take(n))).toString();
            } catch (CharacterCodingException e) {
                throw broken("a text is not UTF-8");
            }
        }

        Object value(int depth) {
            int kind = head();
            if (kind <= 1 && n < 0) {
                throw broken("a number has more than 64 bits");
            }
            if ((kind == 4 || kind == 5) && depth == MAX_DEPTH) {
                throw broken("it lies too deep");
            }
            // Every item takes a byte at least, so a wrong count ends with the data.
            long count = n;
            switch (kind) {
                case 0:
                    return n;
                case 1:
                    return -1 - n;
                case 2:
                    return take(n);
                case 3:
                    return text();
                case 4:
                    List<Object> list = new ArrayList<>();
                    for (long i = 0; i != count; i++) {
                        list.add(value(depth + 1));
                    }
                    return list;
                case 5:
                    Data data = new Data(answer);
                    for (long i = 0; i != count; i++) {
                        if (head() != 3) {
                            throw broken("a field's name is no text");
                        }
                        String name = text();
                        if (data.fields.containsKey(name)) {
                            throw broken("a field is there twice");
                        }
                        data.fields.put(name, value(depth + 1));
                    }
                    return data;
                case 7:
                    return simple();
                default:
                    throw broken("it has a tag");
            }
        }

        private Object simple() {
            switch (low) {
                case 20:
                    return false;
                case 21:
                    return true;
                case 22:
                    return null;
                case 25:
                    return half((int) n);
                case 26:
                    return (double) Float.intBitsToFloat((int) n);
                case 27:
                    return Double.longBitsToDouble(n);
                default:
                    throw broken("it has a type plugins do not exchange");
            }
        }

        /** A number with a point of 16 bits. */
        private static double half(int bits) {
            int exponent = bits >> 10 & 0x1f;
            int fraction = bits & 0x3ff;
            double value;
            if (exponent == 0) {
                value = fraction * 0x1p-24;
            } else if (exponent == 31) {
                value = fraction == 0 ? Double.POSITIVE_INFINITY : Double.NaN;
            } else {
                value = (fraction + 1024) * Math.pow(2, exponent - 25);
            }
            return (bits & 0x8000) == 0 ? value : -value;
        }
    }
}
