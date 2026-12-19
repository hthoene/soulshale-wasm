// Ported from the Rust libm crate 0.2.16 (MIT), itself from musl and FreeBSD msun, which derive
// from fdlibm: "Copyright (C) 1993 by Sun Microsystems, Inc. All rights reserved. Developed at
// SunPro, a Sun Microsystems, Inc. business. Permission to use, copy, modify, and distribute
// this software is freely granted, provided that this notice is preserved."
// (e_pow.c: "Copyright (C) 2004 by Sun Microsystems, Inc. All rights reserved." under the same
// terms.) musl: "Copyright (c) 2005-2020 Rich Felker, et al." (MIT).
//
// Rust libm crate: Copyright (c) 2018 Jorge Aparicio
//
// Permission is hereby granted, free of charge, to any person obtaining a copy of this software
// and associated documentation files (the "Software"), to deal in the Software without
// restriction, including without limitation the rights to use, copy, modify, merge, publish,
// distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the
// Software is furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice shall be included in all copies or
// substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING
// BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND
// NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM,
// DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.

package soulshale.internal;

/**
 * Pure-Java elementary functions (sin, cos, tan, asin, acos, atan, atan2, exp, log, log10, pow),
 * ported from the Rust libm crate (musl / FreeBSD msun / fdlibm). Used where the platform's
 * java.lang.Math would delegate to JavaScript. Statements that only raise floating-point
 * exception flags in the original are omitted, since Java has no such flags. pow follows the
 * java.lang.Math special cases where they differ from C (1**NaN and (+-1)**+-Inf are NaN).
 */
final class Fdlibm {
    private Fdlibm() {}

    // ---- bit helpers ----

    private static int hi(double x) {
        return (int) (Double.doubleToRawLongBits(x) >>> 32);
    }

    private static int lo(double x) {
        return (int) Double.doubleToRawLongBits(x);
    }

    private static double withHi(double x, int hi) {
        long bits = Double.doubleToRawLongBits(x);
        return Double.longBitsToDouble(((long) hi << 32) | (bits & 0xFFFFFFFFL));
    }

    private static double zeroLow(double x) {
        return Double.longBitsToDouble(Double.doubleToRawLongBits(x) & 0xFFFFFFFF00000000L);
    }

    /** x * 2^n, computed exactly where representable (musl scalbn). */
    static double scalbn(double x, int n) {
        double y = x;
        if (n > 1023) {
            y *= 0x1p1023;
            n -= 1023;
            if (n > 1023) {
                y *= 0x1p1023;
                n -= 1023;
                if (n > 1023) {
                    n = 1023;
                }
            }
        } else if (n < -1022) {
            // keep the final n < -53 to avoid double rounding in the subnormal range
            y *= 0x1p-1022 * 0x1p53;
            n += 1022 - 53;
            if (n < -1022) {
                y *= 0x1p-1022 * 0x1p53;
                n += 1022 - 53;
                if (n < -1022) {
                    n = -1022;
                }
            }
        }
        return y * Double.longBitsToDouble((long) (0x3ff + n) << 52);
    }

    // ---- kernels for sin/cos/tan on [-pi/4, pi/4] ----

    private static final double S1 = -1.66666666666666324348e-01; // 0xBFC55555, 0x55555549
    private static final double S2 = 8.33333333332248946124e-03; // 0x3F811111, 0x1110F8A6
    private static final double S3 = -1.98412698298579493134e-04; // 0xBF2A01A0, 0x19C161D5
    private static final double S4 = 2.75573137070700676789e-06; // 0x3EC71DE3, 0x57B1FE7D
    private static final double S5 = -2.50507602534068634195e-08; // 0xBE5AE5E6, 0x8A2B9CEB
    private static final double S6 = 1.58969099521155010221e-10; // 0x3DE5D93A, 0x5ACFD57C

    private static double kSin(double x, double y, int iy) {
        double z = x * x;
        double w = z * z;
        double r = S2 + z * (S3 + z * S4) + z * w * (S5 + z * S6);
        double v = z * x;
        if (iy == 0) {
            return x + v * (S1 + z * r);
        }
        return x - ((z * (0.5 * y - v * r) - y) - v * S1);
    }

    private static final double C1 = 4.16666666666666019037e-02; // 0x3FA55555, 0x5555554C
    private static final double C2 = -1.38888888888741095749e-03; // 0xBF56C16C, 0x16C15177
    private static final double C3 = 2.48015872894767294178e-05; // 0x3EFA01A0, 0x19CB1590
    private static final double C4 = -2.75573143513906633035e-07; // 0xBE927E4F, 0x809C52AD
    private static final double C5 = 2.08757232129817482790e-09; // 0x3E21EE9E, 0xBDB4B1C4
    private static final double C6 = -1.13596475577881948265e-11; // 0xBDA8FAE9, 0xBE8838D4

    private static double kCos(double x, double y) {
        double z = x * x;
        double w = z * z;
        double r = z * (C1 + z * (C2 + z * C3)) + w * w * (C4 + z * (C5 + z * C6));
        double hz = 0.5 * z;
        w = 1.0 - hz;
        return w + (((1.0 - w) - hz) + (z * r - x * y));
    }

    private static final double[] T = {
        3.33333333333334091986e-01, // 3FD55555, 55555563
        1.33333333333201242699e-01, // 3FC11111, 1110FE7A
        5.39682539762260521377e-02, // 3FABA1BA, 1BB341FE
        2.18694882948595424599e-02, // 3F9664F4, 8406D637
        8.86323982359930005737e-03, // 3F8226E3, E96E8493
        3.59207910759131235356e-03, // 3F6D6D22, C9560328
        1.45620945432529025516e-03, // 3F57DBC8, FEE08315
        5.88041240820264096874e-04, // 3F4344D8, F2F26501
        2.46463134818469906812e-04, // 3F3026F7, 1A8D1068
        7.81794442939557092300e-05, // 3F147E88, A03792A6
        7.14072491382608190305e-05, // 3F12B80F, 32F0A7E9
        -1.85586374855275456654e-05, // BEF375CB, DB605373
        2.59073051863633712884e-05, // 3EFB2A70, 74BF7AD4
    };
    private static final double PIO4 = 7.85398163397448278999e-01; // 3FE921FB, 54442D18
    private static final double PIO4_LO = 3.06161699786838301793e-17; // 3C81A626, 33145C07

    private static double kTan(double x, double y, int odd) {
        int hx = hi(x);
        boolean big = (hx & 0x7fffffff) >= 0x3FE59428; // |x| >= 0.6744
        if (big) {
            if (hx < 0) {
                x = -x;
                y = -y;
            }
            x = (PIO4 - x) + (PIO4_LO - y);
            y = 0.0;
        }
        double z = x * x;
        double w = z * z;
        // x^5*(T[1]+x^2*T[2]+...) split into odd and even polynomials
        double r = T[1] + w * (T[3] + w * (T[5] + w * (T[7] + w * (T[9] + w * T[11]))));
        double v = z * (T[2] + w * (T[4] + w * (T[6] + w * (T[8] + w * (T[10] + w * T[12])))));
        double s = z * x;
        r = y + z * (s * (r + v) + y) + s * T[0];
        w = x + r;
        if (big) {
            s = 1.0 - 2.0 * odd;
            v = s - 2.0 * (x + (r - w * w / (w + s)));
            return hx < 0 ? -v : v;
        }
        if (odd == 0) {
            return w;
        }
        // -1.0/(x+r) has up to 2ulp error, so compute it accurately
        double w0 = zeroLow(w);
        v = r - (w0 - x); // w0+v = r+x
        double a = -1.0 / w;
        double a0 = zeroLow(a);
        return a0 + a * (1.0 + a0 * w0 + a0 * v);
    }

    // ---- argument reduction: x rem pi/2 ----

    private static final double TO_INT = 1.5 / 2.2204460492503131e-16;
    private static final double INV_PIO2 = 6.36619772367581382433e-01; // 0x3FE45F30, 0x6DC9C883
    private static final double PIO2_1 = 1.57079632673412561417e+00; // 0x3FF921FB, 0x54400000
    private static final double PIO2_1T = 6.07710050650619224932e-11; // 0x3DD0B461, 0x1A626331
    private static final double PIO2_2 = 6.07710050630396597660e-11; // 0x3DD0B461, 0x1A600000
    private static final double PIO2_2T = 2.02226624879595063154e-21; // 0x3BA3198A, 0x2E037073
    private static final double PIO2_3 = 2.02226624871116645580e-21; // 0x3BA3198A, 0x2E000000
    private static final double PIO2_3T = 8.47842766036889956997e-32; // 0x397B839A, 0x252049C1

    /**
     * Returns n and stores y[0]+y[1] = x - n*pi/2 with |y| ~<= pi/4. Caller handles |x| ~<= pi/4.
     */
    private static int remPio2(double x, double[] y) {
        long bits = Double.doubleToRawLongBits(x);
        boolean neg = bits < 0;
        int ix = (int) (bits >>> 32) & 0x7fffffff;

        if (ix <= 0x400f6a7a) { // |x| ~<= 5pi/4
            if ((ix & 0xfffff) == 0x921fb) { // |x| ~= pi/2 or 2pi/2
                return remPio2Medium(x, ix, y); // cancellation -- use medium case
            }
            if (ix <= 0x4002d97c) { // |x| ~<= 3pi/4
                return remPio2Small(x, neg, 1, y);
            }
            return remPio2Small(x, neg, 2, y);
        }
        if (ix <= 0x401c463b) { // |x| ~<= 9pi/4
            if (ix <= 0x4015fdbc) { // |x| ~<= 7pi/4
                if (ix == 0x4012d97c) { // |x| ~= 3pi/2
                    return remPio2Medium(x, ix, y);
                }
                return remPio2Small(x, neg, 3, y);
            }
            if (ix == 0x401921fb) { // |x| ~= 4pi/2
                return remPio2Medium(x, ix, y);
            }
            return remPio2Small(x, neg, 4, y);
        }
        if (ix < 0x413921fb) { // |x| ~< 2^20*(pi/2), medium size
            return remPio2Medium(x, ix, y);
        }
        if (ix >= 0x7ff00000) { // x is inf or NaN
            y[0] = x - x;
            y[1] = y[0];
            return 0;
        }
        // set z = scalbn(|x|, -ilogb(x) + 23)
        long ui = (bits & 0x000FFFFFFFFFFFFFL) | ((long) (0x3ff + 23) << 52);
        double z = Double.longBitsToDouble(ui);
        double[] tx = new double[3];
        for (int i = 0; i < 2; i++) {
            tx[i] = (double) (int) z;
            z = (z - tx[i]) * 0x1p24;
        }
        tx[2] = z;
        // skip zero terms, first term is non-zero
        int nx = 3;
        while (nx > 1 && tx[nx - 1] == 0.0) {
            nx--;
        }
        double[] ty = new double[2];
        int n = remPio2Large(tx, nx, ty, (ix >> 20) - (0x3ff + 23));
        if (neg) {
            y[0] = -ty[0];
            y[1] = -ty[1];
            return -n;
        }
        y[0] = ty[0];
        y[1] = ty[1];
        return n;
    }

    /** x - k*pi/2 for k in 1..4 with one round, good to 85 bits. */
    private static int remPio2Small(double x, boolean neg, int k, double[] y) {
        double p1 = k * PIO2_1;
        double p1t = k * PIO2_1T;
        if (!neg) {
            double z = x - p1;
            y[0] = z - p1t;
            y[1] = (z - y[0]) - p1t;
            return k;
        }
        double z = x + p1;
        y[0] = z + p1t;
        y[1] = (z - y[0]) + p1t;
        return -k;
    }

    private static int remPio2Medium(double x, int ix, double[] y) {
        // rint(x/(pi/2)), assumes round-to-nearest
        double fn = (x * INV_PIO2 + TO_INT) - TO_INT;
        int n = (int) fn;
        double r = x - fn * PIO2_1;
        double w = fn * PIO2_1T; // 1st round, good to 85 bits
        double y0 = r - w;
        int ey = (hi(y0) >> 20) & 0x7ff;
        int ex = ix >> 20;
        if (ex - ey > 16) { // 2nd round, good to 118 bits
            double t = r;
            w = fn * PIO2_2;
            r = t - w;
            w = fn * PIO2_2T - ((t - r) - w);
            y0 = r - w;
            ey = (hi(y0) >> 20) & 0x7ff;
            if (ex - ey > 49) { // 3rd round, good to 151 bits, covers all cases
                t = r;
                w = fn * PIO2_3;
                r = t - w;
                w = fn * PIO2_3T - ((t - r) - w);
                y0 = r - w;
            }
        }
        y[0] = y0;
        y[1] = (r - y0) - w;
        return n;
    }

    // 2/pi in 24-bit chunks: IPIO2[i] * 2^(-24(i+1)). Enough for all doubles (e0 <= 1000).
    private static final int[] IPIO2 = {
        0xA2F983, 0x6E4E44, 0x1529FC, 0x2757D1, 0xF534DD, 0xC0DB62, 0x95993C, 0x439041, 0xFE5163,
        0xABDEBB, 0xC561B7, 0x246E3A, 0x424DD2, 0xE00649, 0x2EEA09, 0xD1921C, 0xFE1DEB, 0x1CB129,
        0xA73EE8, 0x8235F5, 0x2EBB44, 0x84E99C, 0x7026B4, 0x5F7E41, 0x3991D6, 0x398353, 0x39F49C,
        0x845F8B, 0xBDF928, 0x3B1FF8, 0x97FFDE, 0x05980F, 0xEF2F11, 0x8B5A0A, 0x6D1F6D, 0x367ECF,
        0x27CB09, 0xB74F46, 0x3F669E, 0x5FEA2D, 0x7527BA, 0xC7EBE5, 0xF17B3D, 0x0739F7, 0x8A5292,
        0xEA6BFB, 0x5FB11F, 0x8D5D08, 0x560330, 0x46FC7B, 0x6BABF0, 0xCFBC20, 0x9AF436, 0x1DA9E3,
        0x91615E, 0xE61B08, 0x659985, 0x5F14A0, 0x68408D, 0xFFD880, 0x4D7327, 0x310606, 0x1556CA,
        0x73A8C9, 0x60E27B, 0xC08C6B,
    };

    // pi/2 in 24-bit chunks
    private static final double[] PIO2 = {
        1.57079625129699707031e+00, // 0x3FF921FB, 0x40000000
        7.54978941586159635335e-08, // 0x3E74442D, 0x00000000
        5.39030252995776476554e-15, // 0x3CF84698, 0x80000000
        3.28200341580791294123e-22, // 0x3B78CC51, 0x60000000
        1.27065575308067607349e-29, // 0x39F01B83, 0x80000000
        1.22933308981111328932e-36, // 0x387A2520, 0x40000000
        2.73370053816464559624e-44, // 0x36E38222, 0x80000000
        2.16741683877804819444e-51, // 0x3569F31D, 0x00000000
    };

    private static final int JK = 4; // terms of IPIO2 for 53-bit precision (jk + 1 used)

    /**
     * Large-argument reduction (k_rem_pio2, 53-bit precision). x[0..nx) are 24-bit chunks of |x|,
     * e0 the exponent of x[0]. Stores the remainder in y[0]+y[1], returns n & 7.
     */
    private static int remPio2Large(double[] x, int nx, double[] y, int e0) {
        double[] f = new double[20];
        double[] q = new double[20];
        int[] iq = new int[20];
        int jx = nx - 1;
        int jv = (e0 - 3) / 24;
        if (jv < 0) {
            jv = 0;
        }
        int q0 = e0 - 24 * (jv + 1);

        // set up f[0] to f[jx+jk] where f[jx+jk] = IPIO2[jv+jk]
        int j = jv - jx;
        for (int i = 0; i <= jx + JK; i++, j++) {
            f[i] = j < 0 ? 0.0 : (double) IPIO2[j];
        }
        // compute q[0],q[1],...q[jk]
        for (int i = 0; i <= JK; i++) {
            double fw = 0.0;
            for (j = 0; j <= jx; j++) {
                fw += x[j] * f[jx + i - j];
            }
            q[i] = fw;
        }

        int jz = JK;
        int n;
        int ih;
        double z;
        while (true) {
            // distill q[] into iq[] reversingly
            z = q[jz];
            for (int i = 0, k = jz; k > 0; i++, k--) {
                double fw = (double) (int) (0x1p-24 * z);
                iq[i] = (int) (z - 0x1p24 * fw);
                z = q[k - 1] + fw;
            }
            // compute n
            z = scalbn(z, q0); // actual value of z
            z -= 8.0 * Math.floor(z * 0.125); // trim off integer >= 8
            n = (int) z;
            z -= n;
            ih = 0;
            if (q0 > 0) { // need iq[jz-1] to determine n
                int i = iq[jz - 1] >> (24 - q0);
                n += i;
                iq[jz - 1] -= i << (24 - q0);
                ih = iq[jz - 1] >> (23 - q0);
            } else if (q0 == 0) {
                ih = iq[jz - 1] >> 23;
            } else if (z >= 0.5) {
                ih = 2;
            }
            if (ih > 0) { // q > 0.5
                n += 1;
                int carry = 0;
                for (int i = 0; i < jz; i++) { // compute 1-q
                    int v = iq[i];
                    if (carry == 0) {
                        if (v != 0) {
                            carry = 1;
                            iq[i] = 0x1000000 - v;
                        }
                    } else {
                        iq[i] = 0xffffff - v;
                    }
                }
                if (q0 == 1) { // rare case: chance is 1 in 12
                    iq[jz - 1] &= 0x7fffff;
                } else if (q0 == 2) {
                    iq[jz - 1] &= 0x3fffff;
                }
                if (ih == 2) {
                    z = 1.0 - z;
                    if (carry != 0) {
                        z -= scalbn(1.0, q0);
                    }
                }
            }
            // check if recomputation is needed
            if (z == 0.0) {
                int acc = 0;
                for (int i = jz - 1; i >= JK; i--) {
                    acc |= iq[i];
                }
                if (acc == 0) { // need recomputation
                    int k = 1;
                    while (iq[JK - k] == 0) {
                        k++; // k = no. of terms needed
                    }
                    for (int i = jz + 1; i <= jz + k; i++) { // add q[jz+1] to q[jz+k]
                        f[jx + i] = (double) IPIO2[jv + i];
                        double fw = 0.0;
                        for (j = 0; j <= jx; j++) {
                            fw += x[j] * f[jx + i - j];
                        }
                        q[i] = fw;
                    }
                    jz += k;
                    continue;
                }
            }
            break;
        }

        // chop off zero terms
        if (z == 0.0) {
            jz -= 1;
            q0 -= 24;
            while (iq[jz] == 0) {
                jz--;
                q0 -= 24;
            }
        } else { // break z into 24-bit if necessary
            z = scalbn(z, -q0);
            if (z >= 0x1p24) {
                double fw = (double) (int) (0x1p-24 * z);
                iq[jz] = (int) (z - 0x1p24 * fw);
                jz += 1;
                q0 += 24;
                iq[jz] = (int) fw;
            } else {
                iq[jz] = (int) z;
            }
        }
        remPio2LargeFinish(iq, jz, q0, ih, y);
        return n & 7;
    }

    /** Converts the 24-bit chunks iq[0..jz] (scale 2^q0) to y[0]+y[1] times pi/2. */
    private static void remPio2LargeFinish(int[] iq, int jz, int q0, int ih, double[] y) {
        double[] q = new double[20];
        double[] fq = new double[20];
        // convert integer "bit" chunk to floating-point value
        double fw = scalbn(1.0, q0);
        for (int i = jz; i >= 0; i--) {
            q[i] = fw * (double) iq[i];
            fw *= 0x1p-24;
        }
        // compute PIO2[0,...,jp]*q[jz,...,0]
        for (int i = jz; i >= 0; i--) {
            fw = 0.0;
            for (int k = 0; k <= JK && k <= jz - i; k++) {
                fw += PIO2[k] * q[i + k];
            }
            fq[jz - i] = fw;
        }
        // compress fq[] into y[]
        fw = 0.0;
        for (int i = jz; i >= 0; i--) {
            fw += fq[i];
        }
        y[0] = ih == 0 ? fw : -fw;
        fw = fq[0] - fw;
        for (int i = 1; i <= jz; i++) {
            fw += fq[i];
        }
        y[1] = ih == 0 ? fw : -fw;
    }

    // ---- sin, cos, tan ----

    public static double sin(double x) {
        int ix = hi(x) & 0x7fffffff;
        if (ix <= 0x3fe921fb) { // |x| ~< pi/4
            if (ix < 0x3e500000) { // |x| < 2**-26
                return x;
            }
            return kSin(x, 0.0, 0);
        }
        if (ix >= 0x7ff00000) { // sin(Inf or NaN) is NaN
            return x - x;
        }
        double[] y = new double[2];
        int n = remPio2(x, y);
        switch (n & 3) {
            case 0:
                return kSin(y[0], y[1], 1);
            case 1:
                return kCos(y[0], y[1]);
            case 2:
                return -kSin(y[0], y[1], 1);
            default:
                return -kCos(y[0], y[1]);
        }
    }

    public static double cos(double x) {
        int ix = hi(x) & 0x7fffffff;
        if (ix <= 0x3fe921fb) { // |x| ~< pi/4
            if (ix < 0x3e46a09e) { // |x| < 2**-27 * sqrt(2)
                if ((int) x == 0) {
                    return 1.0;
                }
            }
            return kCos(x, 0.0);
        }
        if (ix >= 0x7ff00000) { // cos(Inf or NaN) is NaN
            return x - x;
        }
        double[] y = new double[2];
        int n = remPio2(x, y);
        switch (n & 3) {
            case 0:
                return kCos(y[0], y[1]);
            case 1:
                return -kSin(y[0], y[1], 1);
            case 2:
                return -kCos(y[0], y[1]);
            default:
                return kSin(y[0], y[1], 1);
        }
    }

    public static double tan(double x) {
        int ix = hi(x) & 0x7fffffff;
        if (ix <= 0x3fe921fb) { // |x| ~< pi/4
            if (ix < 0x3e400000) { // |x| < 2**-27
                return x;
            }
            return kTan(x, 0.0, 0);
        }
        if (ix >= 0x7ff00000) { // tan(Inf or NaN) is NaN
            return x - x;
        }
        double[] y = new double[2];
        int n = remPio2(x, y);
        return kTan(y[0], y[1], n & 1);
    }

    // ---- asin, acos ----

    private static final double PIO2_HI = 1.57079632679489655800e+00; // 0x3FF921FB, 0x54442D18
    private static final double PIO2_LO = 6.12323399573676603587e-17; // 0x3C91A626, 0x33145C07
    private static final double P_S0 = 1.66666666666666657415e-01; // 0x3FC55555, 0x55555555
    private static final double P_S1 = -3.25565818622400915405e-01; // 0xBFD4D612, 0x03EB6F7D
    private static final double P_S2 = 2.01212532134862925881e-01; // 0x3FC9C155, 0x0E884455
    private static final double P_S3 = -4.00555345006794114027e-02; // 0xBFA48228, 0xB5688F3B
    private static final double P_S4 = 7.91534994289814532176e-04; // 0x3F49EFE0, 0x7501B288
    private static final double P_S5 = 3.47933107596021167570e-05; // 0x3F023DE1, 0x0DFDF709
    private static final double Q_S1 = -2.40339491173441421878e+00; // 0xC0033A27, 0x1C8A2D4B
    private static final double Q_S2 = 2.02094576023350569471e+00; // 0x40002AE5, 0x9C598AC8
    private static final double Q_S3 = -6.88283971605453293030e-01; // 0xBFE6066C, 0x1B8D0159
    private static final double Q_S4 = 7.70381505559019352791e-02; // 0x3FB3B8C5, 0xB12E9282

    /** Rational approximation R(z) for asin/acos. */
    private static double asinR(double z) {
        double p = z * (P_S0 + z * (P_S1 + z * (P_S2 + z * (P_S3 + z * (P_S4 + z * P_S5)))));
        double q = 1.0 + z * (Q_S1 + z * (Q_S2 + z * (Q_S3 + z * Q_S4)));
        return p / q;
    }

    public static double asin(double x) {
        int hx = hi(x);
        int ix = hx & 0x7fffffff;
        if (ix >= 0x3ff00000) { // |x| >= 1 or nan
            if (((ix - 0x3ff00000) | lo(x)) == 0) { // asin(1) = +-pi/2 with inexact
                return x * PIO2_HI + 0x1p-120;
            }
            return 0.0 / (x - x);
        }
        if (ix < 0x3fe00000) { // |x| < 0.5
            if (ix >= 0x00100000 && ix < 0x3e500000) { // 0x1p-1022 <= |x| < 0x1p-26
                return x;
            }
            return x + x * asinR(x * x);
        }
        // 1 > |x| >= 0.5
        double z = (1.0 - Math.abs(x)) * 0.5;
        double s = Math.sqrt(z);
        double r = asinR(z);
        if (ix >= 0x3fef3333) { // |x| > 0.975
            x = PIO2_HI - (2.0 * (s + s * r) - PIO2_LO);
        } else {
            double f = zeroLow(s); // f+c = sqrt(z)
            double c = (z - f * f) / (s + f);
            x = 0.5 * PIO2_HI - (2.0 * s * r - (PIO2_LO - 2.0 * c) - (0.5 * PIO2_HI - 2.0 * f));
        }
        return hx < 0 ? -x : x;
    }

    public static double acos(double x) {
        int hx = hi(x);
        int ix = hx & 0x7fffffff;
        if (ix >= 0x3ff00000) { // |x| >= 1 or nan
            if (((ix - 0x3ff00000) | lo(x)) == 0) { // acos(1)=0, acos(-1)=pi
                if (hx < 0) {
                    return 2.0 * PIO2_HI + 0x1p-120;
                }
                return 0.0;
            }
            return 0.0 / (x - x);
        }
        if (ix < 0x3fe00000) { // |x| < 0.5
            if (ix <= 0x3c600000) { // |x| < 2**-57
                return PIO2_HI + 0x1p-120;
            }
            return PIO2_HI - (x - (PIO2_LO - x * asinR(x * x)));
        }
        if (hx < 0) { // x < -0.5
            double z = (1.0 + x) * 0.5;
            double s = Math.sqrt(z);
            double w = asinR(z) * s - PIO2_LO;
            return 2.0 * (PIO2_HI - (s + w));
        }
        // x > 0.5
        double z = (1.0 - x) * 0.5;
        double s = Math.sqrt(z);
        double df = zeroLow(s);
        double c = (z - df * df) / (s + df);
        double w = asinR(z) * s + c;
        return 2.0 * (df + w);
    }

    // ---- atan, atan2 ----

    private static final double[] ATANHI = {
        4.63647609000806093515e-01, // atan(0.5)hi 0x3FDDAC67, 0x0561BB4F
        7.85398163397448278999e-01, // atan(1.0)hi 0x3FE921FB, 0x54442D18
        9.82793723247329054082e-01, // atan(1.5)hi 0x3FEF730B, 0xD281F69B
        1.57079632679489655800e+00, // atan(inf)hi 0x3FF921FB, 0x54442D18
    };
    private static final double[] ATANLO = {
        2.26987774529616870924e-17, // atan(0.5)lo 0x3C7A2B7F, 0x222F65E2
        3.06161699786838301793e-17, // atan(1.0)lo 0x3C81A626, 0x33145C07
        1.39033110312309984516e-17, // atan(1.5)lo 0x3C700788, 0x7AF0CBBD
        6.12323399573676603587e-17, // atan(inf)lo 0x3C91A626, 0x33145C07
    };
    private static final double[] AT = {
        3.33333333333329318027e-01, // 0x3FD55555, 0x5555550D
        -1.99999999998764832476e-01, // 0xBFC99999, 0x9998EBC4
        1.42857142725034663711e-01, // 0x3FC24924, 0x920083FF
        -1.11111104054623557880e-01, // 0xBFBC71C6, 0xFE231671
        9.09088713343650656196e-02, // 0x3FB745CD, 0xC54C206E
        -7.69187620504482999495e-02, // 0xBFB3B0F2, 0xAF749A6D
        6.66107313738753120669e-02, // 0x3FB10D66, 0xA0D03D51
        -5.83357013379057348645e-02, // 0xBFADDE2D, 0x52DEFD9A
        4.97687799461593236017e-02, // 0x3FA97B4B, 0x24760DEB
        -3.65315727442169155270e-02, // 0xBFA2B444, 0x2C6A6C2F
        1.62858201153657823623e-02, // 0x3F90AD3A, 0xE322DA11
    };

    public static double atan(double x) {
        int ix = hi(x);
        boolean neg = ix < 0;
        ix &= 0x7fffffff;
        if (ix >= 0x44100000) { // |x| >= 2^66
            if (x != x) {
                return x;
            }
            double z = ATANHI[3] + Double.longBitsToDouble(0x03800000L);
            return neg ? -z : z;
        }
        int id;
        if (ix < 0x3fdc0000) { // |x| < 0.4375
            if (ix < 0x3e400000) { // |x| < 2^-27
                return x;
            }
            id = -1;
        } else {
            x = Math.abs(x);
            if (ix < 0x3ff30000) { // |x| < 1.1875
                if (ix < 0x3fe60000) { // 7/16 <= |x| < 11/16
                    x = (2.0 * x - 1.0) / (2.0 + x);
                    id = 0;
                } else { // 11/16 <= |x| < 19/16
                    x = (x - 1.0) / (x + 1.0);
                    id = 1;
                }
            } else if (ix < 0x40038000) { // |x| < 2.4375
                x = (x - 1.5) / (1.0 + 1.5 * x);
                id = 2;
            } else { // 2.4375 <= |x| < 2^66
                x = -1.0 / x;
                id = 3;
            }
        }
        double z = x * x;
        double w = z * z;
        // break sum from i=0 to 10 AT[i]z**(i+1) into odd and even poly
        double s1 = z * (AT[0] + w * (AT[2] + w * (AT[4] + w * (AT[6] + w * (AT[8] + w * AT[10])))));
        double s2 = w * (AT[1] + w * (AT[3] + w * (AT[5] + w * (AT[7] + w * AT[9]))));
        if (id < 0) {
            return x - x * (s1 + s2);
        }
        z = ATANHI[id] - (x * (s1 + s2) - ATANLO[id] - x);
        return neg ? -z : z;
    }

    private static final double PI = 3.1415926535897931160E+00; // 0x400921FB, 0x54442D18
    private static final double PI_LO = 1.2246467991473531772E-16; // 0x3CA1A626, 0x33145C07

    public static double atan2(double y, double x) {
        if (x != x || y != y) {
            return x + y;
        }
        int ix = hi(x);
        int lx = lo(x);
        int iy = hi(y);
        int ly = lo(y);
        if (((ix - 0x3ff00000) | lx) == 0) { // x = 1.0
            return atan(y);
        }
        int m = ((iy >>> 31) & 1) | ((ix >>> 30) & 2); // 2*sign(x)+sign(y)
        ix &= 0x7fffffff;
        iy &= 0x7fffffff;

        if ((iy | ly) == 0) { // y = 0
            switch (m) {
                case 0:
                case 1:
                    return y; // atan(+-0,+anything)=+-0
                case 2:
                    return PI; // atan(+0,-anything) = PI
                default:
                    return -PI; // atan(-0,-anything) =-PI
            }
        }
        if ((ix | lx) == 0) { // x = 0
            return (m & 1) != 0 ? -PI / 2.0 : PI / 2.0;
        }
        if (ix == 0x7ff00000) { // x is INF
            if (iy == 0x7ff00000) {
                switch (m) {
                    case 0:
                        return PI / 4.0; // atan(+INF,+INF)
                    case 1:
                        return -PI / 4.0; // atan(-INF,+INF)
                    case 2:
                        return 3.0 * PI / 4.0; // atan(+INF,-INF)
                    default:
                        return -3.0 * PI / 4.0; // atan(-INF,-INF)
                }
            }
            switch (m) {
                case 0:
                    return 0.0; // atan(+...,+INF)
                case 1:
                    return -0.0; // atan(-...,+INF)
                case 2:
                    return PI; // atan(+...,-INF)
                default:
                    return -PI; // atan(-...,-INF)
            }
        }
        // |y/x| > 0x1p64
        if (Integer.compareUnsigned(ix + (64 << 20), iy) < 0 || iy == 0x7ff00000) {
            return (m & 1) != 0 ? -PI / 2.0 : PI / 2.0;
        }
        // z = atan(|y/x|) without spurious underflow
        double z;
        if ((m & 2) != 0 && Integer.compareUnsigned(iy + (64 << 20), ix) < 0) {
            z = 0.0; // |y/x| < 0x1p-64, x<0
        } else {
            z = atan(Math.abs(y / x));
        }
        switch (m) {
            case 0:
                return z; // atan(+,+)
            case 1:
                return -z; // atan(-,+)
            case 2:
                return PI - (z - PI_LO); // atan(+,-)
            default:
                return (z - PI_LO) - PI; // atan(-,-)
        }
    }

    // ---- exp ----

    private static final double LN2HI = 6.93147180369123816490e-01; // 0x3fe62e42, 0xfee00000
    private static final double LN2LO = 1.90821492927058770002e-10; // 0x3dea39ef, 0x35793c76
    private static final double INVLN2 = 1.44269504088896338700e+00; // 0x3ff71547, 0x652b82fe
    private static final double P1 = 1.66666666666666019037e-01; // 0x3FC55555, 0x5555553E
    private static final double P2 = -2.77777777770155933842e-03; // 0xBF66C16C, 0x16BEBD93
    private static final double P3 = 6.61375632143793436117e-05; // 0x3F11566A, 0xAF25DE2C
    private static final double P4 = -1.65339022054652515390e-06; // 0xBEBBBD41, 0xC5D26BF1
    private static final double P5 = 4.13813679705723846039e-08; // 0x3E663769, 0x72BEA4D0

    public static double exp(double x) {
        int hx = hi(x);
        int sign = hx >>> 31;
        hx &= 0x7fffffff; // high word of |x|

        if (hx >= 0x4086232b) { // |x| >= 708.39... or NaN
            if (x != x) {
                return x;
            }
            if (x > 709.782712893383973096) { // overflow if x != inf
                return x * 0x1p1023;
            }
            if (x < -745.13321910194110842) { // underflow
                return 0.0;
            }
        }
        double hi;
        double lo;
        int k;
        if (hx > 0x3fd62e42) { // |x| > 0.5 ln2
            if (hx >= 0x3ff0a2b2) { // |x| >= 1.5 ln2
                k = (int) (INVLN2 * x + (sign == 0 ? 0.5 : -0.5));
            } else {
                k = 1 - sign - sign;
            }
            hi = x - k * LN2HI; // k*ln2hi is exact here
            lo = k * LN2LO;
            x = hi - lo;
        } else if (hx > 0x3e300000) { // |x| > 2**-28
            k = 0;
            hi = x;
            lo = 0.0;
        } else {
            return 1.0 + x;
        }
        // x is now in primary range
        double xx = x * x;
        double c = x - xx * (P1 + xx * (P2 + xx * (P3 + xx * (P4 + xx * P5))));
        double y = 1.0 + (x * c / (2.0 - c) - lo + hi);
        return k == 0 ? y : scalbn(y, k);
    }

    // ---- log, log10 ----

    private static final double LN2_HI = 6.93147180369123816490e-01; // 3fe62e42 fee00000
    private static final double LN2_LO = 1.90821492927058770002e-10; // 3dea39ef 35793c76
    private static final double LG1 = 6.666666666666735130e-01; // 3FE55555 55555593
    private static final double LG2 = 3.999999999940941908e-01; // 3FD99999 9997FA04
    private static final double LG3 = 2.857142874366239149e-01; // 3FD24924 94229359
    private static final double LG4 = 2.222219843214978396e-01; // 3FCC71C5 1D8E78AF
    private static final double LG5 = 1.818357216161805012e-01; // 3FC74664 96CB03DE
    private static final double LG6 = 1.531383769920937332e-01; // 3FC39A09 D078C69F
    private static final double LG7 = 1.479819860511658591e-01; // 3FC2F112 DF3E5244

    public static double log(double x) {
        long ui = Double.doubleToRawLongBits(x);
        int hx = (int) (ui >>> 32);
        int k = 0;
        if (hx < 0x00100000) { // x < 2**-1022 or x negative (sign bit set)
            if (ui << 1 == 0) {
                return -1.0 / (x * x); // log(+-0)=-inf
            }
            if (hx < 0) {
                return (x - x) / 0.0; // log(-#) = NaN
            }
            // subnormal number, scale x up
            k -= 54;
            x *= 0x1p54;
            ui = Double.doubleToRawLongBits(x);
            hx = (int) (ui >>> 32);
        } else if (hx >= 0x7ff00000) {
            return x;
        } else if (hx == 0x3ff00000 && ui << 32 == 0) {
            return 0.0;
        }
        // reduce x into [sqrt(2)/2, sqrt(2)]
        hx += 0x3ff00000 - 0x3fe6a09e;
        k += (hx >> 20) - 0x3ff;
        hx = (hx & 0x000fffff) + 0x3fe6a09e;
        x = Double.longBitsToDouble(((long) hx << 32) | (ui & 0xffffffffL));
        double f = x - 1.0;
        double hfsq = 0.5 * f * f;
        double s = f / (2.0 + f);
        double z = s * s;
        double w = z * z;
        double t1 = w * (LG2 + w * (LG4 + w * LG6));
        double t2 = z * (LG1 + w * (LG3 + w * (LG5 + w * LG7)));
        double r = t2 + t1;
        double dk = k;
        return s * (hfsq + r) + dk * LN2_LO - hfsq + f + dk * LN2_HI;
    }

    private static final double IVLN10HI = 4.34294481878168880939e-01; // 0x3fdbcb7b, 0x15200000
    private static final double IVLN10LO = 2.50829467116452752298e-11; // 0x3dbb9438, 0xca9aadd5
    private static final double LOG10_2HI = 3.01029995663611771306e-01; // 0x3FD34413, 0x509F6000
    private static final double LOG10_2LO = 3.69423907715893078616e-13; // 0x3D59FEF3, 0x11F12B36

    public static double log10(double x) {
        long ui = Double.doubleToRawLongBits(x);
        int hx = (int) (ui >>> 32);
        int k = 0;
        if (hx < 0x00100000) { // x < 2**-1022 or x negative (sign bit set)
            if (ui << 1 == 0) {
                return -1.0 / (x * x); // log(+-0)=-inf
            }
            if (hx < 0) {
                return (x - x) / 0.0; // log(-#) = NaN
            }
            // subnormal number, scale x up
            k -= 54;
            x *= 0x1p54;
            ui = Double.doubleToRawLongBits(x);
            hx = (int) (ui >>> 32);
        } else if (hx >= 0x7ff00000) {
            return x;
        } else if (hx == 0x3ff00000 && ui << 32 == 0) {
            return 0.0;
        }
        // reduce x into [sqrt(2)/2, sqrt(2)]
        hx += 0x3ff00000 - 0x3fe6a09e;
        k += (hx >> 20) - 0x3ff;
        hx = (hx & 0x000fffff) + 0x3fe6a09e;
        x = Double.longBitsToDouble(((long) hx << 32) | (ui & 0xffffffffL));
        double f = x - 1.0;
        double hfsq = 0.5 * f * f;
        double s = f / (2.0 + f);
        double z = s * s;
        double w = z * z;
        double t1 = w * (LG2 + w * (LG4 + w * LG6));
        double t2 = z * (LG1 + w * (LG3 + w * (LG5 + w * LG7)));
        double r = t2 + t1;
        // hi+lo = f - hfsq + s*(hfsq+R) ~ log(1+f)
        double hi = zeroLow(f - hfsq);
        double lo = f - hi - hfsq + s * (hfsq + r);
        // valHi+valLo ~ log10(1+f) + k*log10(2)
        double valHi = hi * IVLN10HI;
        double dk = k;
        double y = dk * LOG10_2HI;
        double valLo = dk * LOG10_2LO + (lo + hi) * IVLN10LO + lo * IVLN10HI;
        // extra precision for adding y
        w = y + valHi;
        valLo += (y - w) + valHi;
        valHi = w;
        return valLo + valHi;
    }

    // ---- pow ----

    private static final double[] BP = {1.0, 1.5};
    private static final double[] DP_H = {0.0, 5.84962487220764160156e-01}; // 0x3fe2b803_40000000
    private static final double[] DP_L = {0.0, 1.35003920212974897128e-08}; // 0x3E4CFDEB, 0x43CFD006
    private static final double TWO53 = 9007199254740992.0; // 0x43400000_00000000
    private static final double HUGE = 1.0e300;
    private static final double TINY = 1.0e-300;
    // poly coefs for (3/2)*(log(x)-2s-2/3*s**3
    private static final double L1 = 5.99999999999994648725e-01; // 0x3fe33333_33333303
    private static final double L2 = 4.28571428578550184252e-01; // 0x3fdb6db6_db6fabff
    private static final double L3 = 3.33333329818377432918e-01; // 0x3fd55555_518f264d
    private static final double L4 = 2.72728123808534006489e-01; // 0x3fd17460_a91d4101
    private static final double L5 = 2.30660745775561754067e-01; // 0x3fcd864a_93c9db65
    private static final double L6 = 2.06975017800338417784e-01; // 0x3fca7e28_4a454eef
    private static final double LG2_ = 6.93147180559945286227e-01; // 0x3fe62e42_fefa39ef
    private static final double LG2_H = 6.93147182464599609375e-01; // 0x3fe62e43_00000000
    private static final double LG2_L = -1.90465429995776804525e-09; // 0xbe205c61_0ca86c39
    private static final double OVT = 8.0085662595372944372e-017; // -(1024-log2(ovfl+.5ulp))
    private static final double CP = 9.61796693925975554329e-01; // 0x3feec709_dc3a03fd =2/(3ln2)
    private static final double CP_H = 9.61796700954437255859e-01; // 0x3feec709_e0000000
    private static final double CP_L = -7.02846165095275826516e-09; // 0xbe3e2fe0_145b01f5
    private static final double IVLN2 = 1.44269504088896338700e+00; // 0x3ff71547_652b82fe
    private static final double IVLN2_H = 1.44269502162933349609e+00; // 0x3ff71547_60000000
    private static final double IVLN2_L = 1.92596299112661746887e-08; // 0x3e54ae0b_f85ddf44

    public static double pow(double x, double y) {
        int hx = hi(x);
        int lx = lo(x);
        int hy = hi(y);
        int ly = lo(y);
        int ix = hx & 0x7fffffff;
        int iy = hy & 0x7fffffff;

        // x**0 = 1, even if x is NaN
        if ((iy | ly) == 0) {
            return 1.0;
        }
        // Java (unlike C): x**NaN is NaN even for x == 1, and (+-1)**+-Inf is NaN
        if (y != y) {
            return x + y;
        }
        if (iy == 0x7ff00000 && ly == 0 && ix == 0x3ff00000 && lx == 0) {
            return y - y;
        }
        // 1**y = 1
        if (hx == 0x3ff00000 && lx == 0) {
            return 1.0;
        }
        // NaN if either arg is NaN
        if (ix > 0x7ff00000 || (ix == 0x7ff00000 && lx != 0)
                || iy > 0x7ff00000 || (iy == 0x7ff00000 && ly != 0)) {
            return x + y;
        }
        // yisint: 0 = y not an integer, 1 = odd integer, 2 = even integer (only when x < 0)
        int yisint = 0;
        if (hx < 0) {
            if (iy >= 0x43400000) {
                yisint = 2; // even integer y
            } else if (iy >= 0x3ff00000) {
                int k = (iy >> 20) - 0x3ff; // exponent
                if (k > 20) {
                    int j = ly >>> (52 - k);
                    if ((j << (52 - k)) == ly) {
                        yisint = 2 - (j & 1);
                    }
                } else if (ly == 0) {
                    int j = iy >> (20 - k);
                    if ((j << (20 - k)) == iy) {
                        yisint = 2 - (j & 1);
                    }
                }
            }
        }
        if (ly == 0) { // special value of y
            if (iy == 0x7ff00000) { // y is +-inf
                if (((ix - 0x3ff00000) | lx) == 0) {
                    return 1.0; // (-1)**+-inf is 1 (not reached: handled above for Java)
                } else if (ix >= 0x3ff00000) { // (|x|>1)**+-inf = inf,0
                    return hy >= 0 ? y : 0.0;
                } else { // (|x|<1)**+-inf = 0,inf
                    return hy >= 0 ? 0.0 : -y;
                }
            }
            if (iy == 0x3ff00000) { // y is +-1
                return hy >= 0 ? x : 1.0 / x;
            }
            if (hy == 0x40000000) { // y is 2
                return x * x;
            }
            if (hy == 0x3fe00000 && hx >= 0) { // y is 0.5, x >= +0
                return Math.sqrt(x);
            }
        }
        double ax = Math.abs(x);
        if (lx == 0 && (ix == 0x7ff00000 || ix == 0 || ix == 0x3ff00000)) {
            // x is +-0,+-inf,+-1
            double z = ax;
            if (hy < 0) {
                z = 1.0 / z; // z = (1/|x|)
            }
            if (hx < 0) {
                if (((ix - 0x3ff00000) | yisint) == 0) {
                    z = (z - z) / (z - z); // (-1)**non-int is NaN
                } else if (yisint == 1) {
                    z = -z; // (x<0)**odd = -(|x|**odd)
                }
            }
            return z;
        }
        double s = 1.0; // sign of result
        if (hx < 0) {
            if (yisint == 0) { // (x<0)**(non-int) is NaN
                return (x - x) / (x - x);
            }
            if (yisint == 1) { // (x<0)**(odd int)
                s = -1.0;
            }
        }
        return powFinite(ax, y, ix, hy, iy, s);
    }

    /** pow for finite non-special |x| = ax, with sign s of the result already determined. */
    private static double powFinite(double ax, double y, int ix, int hy, int iy, double s) {
        double t1;
        double t2;
        if (iy > 0x41e00000) { // |y| > 2**31
            if (iy > 0x43f00000) { // |y| > 2**64, must o/uflow
                if (ix <= 0x3fefffff) {
                    return hy < 0 ? HUGE * HUGE : TINY * TINY;
                }
                if (ix >= 0x3ff00000) {
                    return hy > 0 ? HUGE * HUGE : TINY * TINY;
                }
            }
            // over/underflow if x is not close to one
            if (ix < 0x3fefffff) {
                return hy < 0 ? s * HUGE * HUGE : s * TINY * TINY;
            }
            if (ix > 0x3ff00000) {
                return hy > 0 ? s * HUGE * HUGE : s * TINY * TINY;
            }
            // |1-x| is tiny <= 2**-20: log(x) by x-x^2/2+x^3/3-x^4/4
            double t = ax - 1.0; // t has 20 trailing zeros
            double w = (t * t) * (0.5 - t * (0.3333333333333333333333 - t * 0.25));
            double u = IVLN2_H * t; // IVLN2_H has 21 sig. bits
            double v = t * IVLN2_L - w * IVLN2;
            t1 = zeroLow(u + v);
            t2 = v - (t1 - u);
        } else {
            double[] tt = new double[2];
            powLog2(ax, ix, tt);
            t1 = tt[0];
            t2 = tt[1];
        }
        return powExp2(y, t1, t2, s);
    }

    /** log2(ax) as t[0] + t[1], where t[0] has its low word zeroed. */
    private static void powLog2(double ax, int ix, double[] t) {
        int n = 0;
        if (ix < 0x00100000) { // take care subnormal number
            ax *= TWO53;
            n -= 53;
            ix = hi(ax);
        }
        n += (ix >> 20) - 0x3ff;
        int j = ix & 0x000fffff;
        // determine interval
        int k;
        ix = j | 0x3ff00000; // normalize ix
        if (j <= 0x3988E) { // |x|<sqrt(3/2)
            k = 0;
        } else if (j < 0xBB67A) { // |x|<sqrt(3)
            k = 1;
        } else {
            k = 0;
            n += 1;
            ix -= 0x00100000;
        }
        ax = withHi(ax, ix);

        // compute ss = s_h+s_l = (x-1)/(x+1) or (x-1.5)/(x+1.5)
        double u = ax - BP[k];
        double v = 1.0 / (ax + BP[k]);
        double ss = u * v;
        double sH = zeroLow(ss);
        // t_h = ax+bp[k] High
        double tH = withHi(0.0, ((ix >> 1) | 0x20000000) + 0x00080000 + (k << 18));
        double tL = ax - (tH - BP[k]);
        double sL = v * ((u - sH * tH) - sH * tL);
        // compute log(ax)
        double s2 = ss * ss;
        double r = s2 * s2 * (L1 + s2 * (L2 + s2 * (L3 + s2 * (L4 + s2 * (L5 + s2 * L6)))));
        r += sL * (sH + ss);
        s2 = sH * sH;
        tH = zeroLow(3.0 + s2 + r);
        tL = r - ((tH - 3.0) - s2);
        // u+v = ss*(1+...)
        u = sH * tH;
        v = sL * tH + tL * ss;
        // 2/(3log2)*(ss+...)
        double pH = zeroLow(u + v);
        double pL = v - (pH - u);
        double zH = CP_H * pH; // cp_h+cp_l = 2/(3*log2)
        double zL = CP_L * pH + pL * CP + DP_L[k];
        // log2(ax) = (ss+..)*2/(3*log2) = n + dp_h + z_h + z_l
        double tn = n;
        double t1 = zeroLow(((zH + zL) + DP_H[k]) + tn);
        t[0] = t1;
        t[1] = zL - (((t1 - tn) - DP_H[k]) - zH);
    }

    /** s * 2^((y1+y2)*(t1+t2)) with overflow/underflow handling. */
    private static double powExp2(double y, double t1, double t2, double s) {
        // split up y into y1+y2 and compute (y1+y2)*(t1+t2)
        double y1 = zeroLow(y);
        double pL = (y - y1) * t1 + y * t2;
        double pH = y1 * t1;
        double z = pL + pH;
        int j = hi(z);
        int i = lo(z);
        if (j >= 0x40900000) { // z >= 1024
            if (((j - 0x40900000) | i) != 0) { // z > 1024
                return s * HUGE * HUGE; // overflow
            }
            if (pL + OVT > z - pH) {
                return s * HUGE * HUGE; // overflow
            }
        } else if ((j & 0x7fffffff) >= 0x4090cc00) { // z <= -1075
            if (((j - 0xc090cc00) | i) != 0) { // z < -1075
                return s * TINY * TINY; // underflow
            }
            if (pL <= z - pH) {
                return s * TINY * TINY; // underflow
            }
        }
        // compute 2**(p_h+p_l)
        i = j & 0x7fffffff;
        int k = (i >> 20) - 0x3ff;
        int n = 0;
        if (i > 0x3fe00000) { // if |z| > 0.5, set n = [z+0.5]
            n = j + (0x00100000 >> (k + 1));
            k = ((n & 0x7fffffff) >> 20) - 0x3ff; // new k for n
            double t = withHi(0.0, n & ~(0x000fffff >> k));
            n = ((n & 0x000fffff) | 0x00100000) >> (20 - k);
            if (j < 0) {
                n = -n;
            }
            pH -= t;
        }
        double t = zeroLow(pL + pH);
        double u = t * LG2_H;
        double v = (pL - (t - pH)) * LG2_ + t * LG2_L;
        z = u + v;
        double w = v - (z - u);
        t = z * z;
        t1 = z - t * (P1 + t * (P2 + t * (P3 + t * (P4 + t * P5))));
        double r = (z * t1) / (t1 - 2.0) - (w + z * w);
        z = 1.0 - (r - z);
        j = hi(z);
        j += n << 20;
        if ((j >> 20) <= 0) { // subnormal output
            z = scalbn(z, n);
        } else {
            z = withHi(z, j);
        }
        return s * z;
    }
}
