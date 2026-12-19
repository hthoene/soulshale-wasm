package soulshale.internal;

import java.nio.charset.StandardCharsets;
import org.teavm.interop.Address;
import org.teavm.interop.Import;

/**
 * The linear memory of the canonical ABI for the generated bindings (internal). Lowered values
 * and the host's copies live in an arena: an imported call releases what it took when it
 * returns, an export when it is done (after its post-return), so nothing leaks and no call
 * frees what another one still reads.
 */
public final class Canon {
    private Canon() {
    }

    @Import(module = "soulshale-teavm", name = "teavm.malloc")
    private static native int malloc(int size);

    @Import(module = "soulshale-teavm", name = "teavm.free")
    private static native void free(int address);

    /** The size of an arena chunk. */
    private static final int CHUNK = 64 * 1024;

    private static int[] bases = new int[8];
    private static int[] ends = new int[8];
    /** The chunks taken from the heap. */
    private static int count;
    /** The chunk in use, -1 for none. */
    private static int current = -1;
    /** The next free byte of the current chunk. */
    private static int top;
    /** The exports running (more than one while an import calls back). */
    private static int depth;

    /** The length of the string or list lowered last. */
    public static int length;

    /** The arena's state, to release to. */
    public static long mark() {
        return ((long) current << 32) | (top & 0xFFFFFFFFL);
    }

    /** Frees what the arena took since {@code mark}. */
    public static void release(long mark) {
        current = (int) (mark >> 32);
        top = (int) mark;
        while (count > Math.max(current + 1, 1)) {
            free(bases[--count]);
        }
    }

    /** An export starts. */
    public static void enter() {
        depth++;
    }

    /** An export is done: the outermost one empties the arena. */
    public static void exit() {
        if (--depth <= 0) {
            depth = 0;
            release(-1L << 32);
        }
    }

    /** {@code size} bytes aligned to {@code align} (a power of two up to 8) in the arena. */
    public static int alloc(int size, int align) {
        if (size < 0) {
            throw new IllegalArgumentException("a negative size");
        }
        if (current >= 0) {
            int p = (top + align - 1) & -align;
            if (size <= ends[current] - p) {
                top = p + size;
                return p;
            }
        }
        int next = current + 1;
        int need = size + align;
        if (next >= count || ends[next] - bases[next] < need) {
            while (count > next) {
                free(bases[--count]);
            }
            int bytes = Math.max(CHUNK, need);
            int base = malloc(bytes);
            if (base == 0) {
                throw new OutOfMemoryError("the plugin's memory is used up");
            }
            if (count == bases.length) {
                bases = java.util.Arrays.copyOf(bases, count * 2);
                ends = java.util.Arrays.copyOf(ends, count * 2);
            }
            bases[count] = base;
            ends[count] = base + bytes;
            count++;
        }
        current = next;
        int p = (bases[current] + align - 1) & -align;
        top = p + size;
        return p;
    }

    /** The canonical ABI's {@code cabi_realloc}: the allocator the host lowers into. */
    public static int realloc(int old, int oldSize, int align, int newSize) {
        int p = alloc(newSize, align);
        if (old != 0) {
            Address.moveMemoryBlock(Address.fromInt(old), Address.fromInt(p), Math.min(oldSize, newSize));
        }
        return p;
    }

    /** Lowers a string (null as empty); its length is in {@link #length}. */
    public static int string(String s) {
        return bytes(s == null ? null : s.getBytes(StandardCharsets.UTF_8));
    }

    /** Lowers bytes (null as none); their count is in {@link #length}. */
    public static int bytes(byte[] b) {
        int n = b == null ? 0 : b.length;
        int p = alloc(n, 1);
        for (int i = 0; i < n; i++) {
            Address.fromInt(p + i).putByte(b[i]);
        }
        length = n;
        return p;
    }

    /** Lifts a string of {@code n} UTF-8 bytes at {@code p}. */
    public static String liftString(int p, int n) {
        return new String(liftBytes(p, n), StandardCharsets.UTF_8);
    }

    /** Lifts {@code n} bytes at {@code p}. */
    public static byte[] liftBytes(int p, int n) {
        byte[] b = new byte[count(n)];
        for (int i = 0; i < b.length; i++) {
            b[i] = Address.fromInt(p + i).getByte();
        }
        return b;
    }

    /** The element count of a lifted list. */
    public static int count(int n) {
        if (n < 0) {
            throw new IllegalArgumentException("a list longer than the memory");
        }
        return n;
    }
}
