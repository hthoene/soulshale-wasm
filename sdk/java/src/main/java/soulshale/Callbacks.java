package soulshale;

import java.util.ArrayList;
import soulshale.wit.CoreTypes;

/** The functions the layer calls back, by the index it passes back. */
public final class Callbacks {
    private Callbacks() {
    }

    private static final ArrayList<Object> TABLE = new ArrayList<>();

    static {
        TABLE.add(null);
    }

    /** The reason of the last failure, for {@code last-error}. */
    static String failed = "";

    /**
     * Adds a callback to the table and answers its index for a spec of the plugin API (never 0,
     * which means none). Its type is the one of {@link Fns} the spec's field takes.
     */
    public static int register(Object callback) {
        TABLE.add(callback);
        return TABLE.size() - 1;
    }

    static Object get(int callback) {
        Object f = callback > 0 && callback < TABLE.size() ? TABLE.get(callback) : null;
        if (f == null) {
            throw new IllegalStateException("the layer called a callback the plugin did not register");
        }
        return f;
    }

    /** The status of a failure; its reason goes to {@code last-error}. */
    static int fail(Throwable e) {
        String message = e.getMessage();
        failed = message != null ? message : e.getClass().getName();
        return e instanceof SoulshaleException s ? s.code() : Abi.Status.ERROR;
    }

    /** The error record of a failure. */
    static CoreTypes.Error error(Throwable e) {
        int code = fail(e);
        return new CoreTypes.Error(code, failed);
    }

    static String lastError() {
        String s = failed;
        failed = "";
        return s;
    }
}
