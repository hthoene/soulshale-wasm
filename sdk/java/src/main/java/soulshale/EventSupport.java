package soulshale;

import java.util.List;
import soulshale.wit.EventsApi;

/** The subscriptions behind {@link Events} and the event exports. */
final class EventSupport {
    private EventSupport() {
    }

    interface Unpack<T> {
        T unpack(Reader r);
    }

    interface Changed<T> {
        boolean changed(T a, T b);
    }

    interface Publish<T> {
        void publish(T event);
    }

    /** The callback of an event whose record arrives packed. */
    interface PackedRun {
        int run(byte[] block);
    }

    /** The callback of an event whose record is plain data: the record and its copy before. */
    interface PlainRun {
        int run(Object event, Object before);
    }

    static long subscribe(int kind, Object run, int priority, int flags) {
        return EventsApi.subscribe(new EventsApi.SubscribeSpec(kind, priority, flags, Callbacks.register(run), 0, 0));
    }

    static <T> PackedRun packed(Unpack<T> unpack, Changed<T> changed, Publish<T> publish, Handler<T> handler) {
        return block -> {
            Reader r = new Reader(block);
            T event = unpack.unpack(r);
            if (r.bad) {
                Callbacks.failed = "a packed event record shorter than its fields";
                return Abi.Status.INVALID_ARGUMENT;
            }
            int status = run(handler, event);
            // The block is unchanged: unpacking it again gives the record as it came. What the
            // handler changed counts also when it failed after that.
            if (changed.changed(unpack.unpack(new Reader(block)), event)) {
                publish.publish(event);
            }
            return status;
        };
    }

    @SuppressWarnings("unchecked")
    static <T> PlainRun plain(Changed<T> changed, Publish<T> publish, Handler<T> handler) {
        return (event, before) -> {
            int status = run(handler, (T) event);
            if (changed.changed((T) before, (T) event)) {
                publish.publish((T) event);
            }
            return status;
        };
    }

    private static <T> int run(Handler<T> handler, T event) {
        try {
            handler.handle(event);
        } catch (Throwable e) {
            return Callbacks.fail(e);
        }
        return Abi.Status.OK;
    }

    static int runPacked(int callback, byte[] block) {
        try {
            return ((PackedRun) Callbacks.get(callback)).run(block);
        } catch (Throwable e) {
            return Callbacks.fail(e);
        }
    }

    static int runPlain(int callback, Object event, Object before) {
        try {
            return ((PlainRun) Callbacks.get(callback)).run(event, before);
        } catch (Throwable e) {
            return Callbacks.fail(e);
        }
    }

    /** {@code on-packed-inline}: the block from the words, to the packed callback. */
    static int packedInline(long head, long user, int length, long[] words) {
        if (length < 0 || length > words.length * 8) {
            Callbacks.failed = "a packed event block longer than its words";
            return Abi.Status.INVALID_ARGUMENT;
        }
        byte[] block = new byte[length];
        for (int i = 0; i < length; i++) {
            block[i] = (byte) (words[i >> 3] >>> ((i & 7) * 8));
        }
        return runPacked((int) head, block);
    }

    static <T> boolean changedList(List<T> a, List<T> b, Changed<T> each) {
        int n = a == null ? 0 : a.size();
        if (n != (b == null ? 0 : b.size())) {
            return true;
        }
        for (int i = 0; i < n; i++) {
            if (each.changed(a.get(i), b.get(i))) {
                return true;
            }
        }
        return false;
    }
}
