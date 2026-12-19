package soulshale;

import java.nio.charset.StandardCharsets;

/**
 * Reads a packed event record: its fields in order, little-endian; strings and bytes as a u32
 * length and the bytes, lists as a u32 count and the elements. Past the end it answers zero
 * values and marks the record bad.
 */
final class Reader {
    private final byte[] block;
    private int at;
    /** The record was shorter than its fields. */
    boolean bad;

    Reader(byte[] block) {
        this.block = block;
    }

    private long take(int n) {
        if (block.length - at < n) {
            bad = true;
            at = block.length;
            return 0;
        }
        long v = 0;
        for (int i = 0; i < n; i++) {
            v |= (block[at + i] & 0xFFL) << (8 * i);
        }
        at += n;
        return v;
    }

    boolean bool() {
        return take(1) != 0;
    }

    int u8() {
        return (int) take(1);
    }

    byte s8() {
        return (byte) take(1);
    }

    int u16() {
        return (int) take(2);
    }

    short s16() {
        return (short) take(2);
    }

    int s32() {
        return (int) take(4);
    }

    long u64() {
        return take(8);
    }

    long s64() {
        return take(8);
    }

    float f32() {
        return Float.intBitsToFloat((int) take(4));
    }

    double f64() {
        return Double.longBitsToDouble(take(8));
    }

    byte[] bytes() {
        long n = take(4);
        if (n > block.length - at) {
            bad = true;
            at = block.length;
            return new byte[0];
        }
        byte[] b = java.util.Arrays.copyOfRange(block, at, at + (int) n);
        at += (int) n;
        return b;
    }

    String str() {
        return new String(bytes(), StandardCharsets.UTF_8);
    }

    /** The count of a list; never more than the bytes left, so a bad count cannot make a large allocation. */
    int count() {
        long n = take(4);
        if (n > block.length - at) {
            bad = true;
            return 0;
        }
        return (int) n;
    }
}
