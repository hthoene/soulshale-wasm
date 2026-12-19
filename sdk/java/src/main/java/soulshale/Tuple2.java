package soulshale;

/** Two values (a WIT {@code tuple}). */
public final class Tuple2<A, B> {
    /** The first value. */
    public final A first;
    /** The second value. */
    public final B second;

    /** The values. */
    public Tuple2(A first, B second) {
        this.first = first;
        this.second = second;
    }
}
