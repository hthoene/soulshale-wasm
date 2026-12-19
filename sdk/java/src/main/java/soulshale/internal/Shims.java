package soulshale.internal;

import java.nio.charset.StandardCharsets;
import org.teavm.interop.Address;
import org.teavm.interop.Export;
import org.teavm.interop.Import;

/**
 * What TeaVM's class library asks of a JavaScript host, without one (internal):
 * {@code soulshale-wasm componentize-java} calls these exports where TeaVM imports
 * {@code <module>.<name>}. The clock and random numbers come from WASI, {@code Math} from
 * {@link Fdlibm}, and {@code System.out} and {@code System.err} go to the server's log.
 */
public final class Shims {
    private Shims() {
    }

    /** Makes TeaVM keep the exports. */
    public static void keep() {
    }

    @Import(module = "wasi:clocks/wall-clock@0.2.0", name = "now")
    private static native void now(int result);

    @Import(module = "wasi:random/random@0.2.0", name = "get-random-u64")
    private static native long randomU64();

    @Export(name = "soulshale-shim.teavmDate.currentTimeMillis")
    public static double currentTimeMillis() {
        long m = Canon.mark();
        try {
            int r = Canon.alloc(16, 8);
            now(r);
            long seconds = Address.fromInt(r).getLong();
            int nanos = Address.fromInt(r + 8).getInt();
            return seconds * 1000 + nanos / 1_000_000;
        } finally {
            Canon.release(m);
        }
    }

    @Export(name = "soulshale-shim.teavmMath.random")
    public static double random() {
        return (randomU64() >>> 11) * 0x1.0p-53;
    }

    @Export(name = "soulshale-shim.teavmMath.sin")
    public static double sin(double x) {
        return Fdlibm.sin(x);
    }

    @Export(name = "soulshale-shim.teavmMath.cos")
    public static double cos(double x) {
        return Fdlibm.cos(x);
    }

    @Export(name = "soulshale-shim.teavmMath.tan")
    public static double tan(double x) {
        return Fdlibm.tan(x);
    }

    @Export(name = "soulshale-shim.teavmMath.asin")
    public static double asin(double x) {
        return Fdlibm.asin(x);
    }

    @Export(name = "soulshale-shim.teavmMath.acos")
    public static double acos(double x) {
        return Fdlibm.acos(x);
    }

    @Export(name = "soulshale-shim.teavmMath.atan")
    public static double atan(double x) {
        return Fdlibm.atan(x);
    }

    @Export(name = "soulshale-shim.teavmMath.atan2")
    public static double atan2(double y, double x) {
        return Fdlibm.atan2(y, x);
    }

    @Export(name = "soulshale-shim.teavmMath.exp")
    public static double exp(double x) {
        return Fdlibm.exp(x);
    }

    @Export(name = "soulshale-shim.teavmMath.log")
    public static double log(double x) {
        return Fdlibm.log(x);
    }

    @Export(name = "soulshale-shim.teavmMath.log10")
    public static double log10(double x) {
        return Fdlibm.log10(x);
    }

    @Export(name = "soulshale-shim.teavmMath.pow")
    public static double pow(double x, double y) {
        return Fdlibm.pow(x, y);
    }

    private static final Line OUT = new Line(soulshale.Abi.LogLevel.INFO);
    private static final Line ERR = new Line(soulshale.Abi.LogLevel.WARN);

    @Export(name = "soulshale-shim.teavmConsole.putcharStdout")
    public static void putcharStdout(int c) {
        OUT.put(c);
    }

    @Export(name = "soulshale-shim.teavmConsole.putcharStderr")
    public static void putcharStderr(int c) {
        ERR.put(c);
    }

    /** The bytes of a line written so far; a newline logs it. */
    private static final class Line {
        private final int level;
        private byte[] bytes = new byte[128];
        private int length;

        Line(int level) {
            this.level = level;
        }

        void put(int c) {
            if (c == '\n') {
                String line = new String(bytes, 0, length, StandardCharsets.UTF_8);
                length = 0;
                soulshale.wit.CoreHost.log(level, line);
                return;
            }
            if (length == bytes.length) {
                bytes = java.util.Arrays.copyOf(bytes, length * 2);
            }
            bytes[length++] = (byte) c;
        }
    }
}
