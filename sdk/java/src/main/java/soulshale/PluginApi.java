package soulshale;

import java.util.HashMap;
import java.util.Map;
import java.util.function.Function;
import soulshale.wit.CoreTypes;
import soulshale.wit.InteropApi;

/**
 * The functions another plugin offers, to call them from {@code enable} on. They are found at their
 * first call, and again when the other plugin was reloaded.
 *
 * <p>The code of a {@link SoulshaleException} says whether the function ran. It did not with
 * {@code InteropStatus.BUSY} (try again later), {@code Status.DENIED} (the console names the command
 * that allows it), {@code NOT_FOUND}, {@code DISABLED}, {@code LIMIT}, {@code INVALID_ARGUMENT} and
 * {@code WRONG_PHASE}. After {@code InteropStatus.UNCLEAR} it MAY have run: never call again.
 */
public final class PluginApi {
    /** Gets the answer, or the failure and null as the answer. */
    @FunctionalInterface
    public interface Reply {
        void run(Data answer, SoulshaleException failure) throws Exception;
    }

    /** The calls whose answers are still to come, by their numbers. */
    private static final Map<Long, Reply> REPLIES = new HashMap<>();
    /** The callback of all of them. */
    private static int replyRun;

    private final String name;
    private final int major;
    private final int minor;
    private final Map<String, Long> found = new HashMap<>();

    /** The functions offered as {@code name}, in this major version and at least this minor one. */
    public PluginApi(String name, int major, int minor) {
        this.name = name;
        this.major = major;
        this.minor = minor;
    }

    private long find(String function) {
        long number = InteropApi.find(name, major, minor, function);
        found.put(function, number);
        return number;
    }

    /** Whether the other plugin is there and has the function. */
    public boolean has(String function) {
        try {
            find(function);
            return true;
        } catch (SoulshaleException e) {
            return false;
        }
    }

    /**
     * Runs a call with the number of a function. The number of an API that went away answers
     * NOT_FOUND: then the function has another one. With the same number the answer came from the
     * function itself, which must not run twice.
     */
    private <T> T with(String function, Data request, Function<InteropApi.CallRequest, T> call) {
        byte[] bytes = request.encode();
        Long number = found.get(function);
        if (number == null) {
            return call.apply(new InteropApi.CallRequest(0, find(function), bytes));
        }
        long again;
        try {
            return call.apply(new InteropApi.CallRequest(0, number, bytes));
        } catch (SoulshaleException e) {
            if (e.code() != Abi.Status.NOT_FOUND) {
                throw e;
            }
            again = find(function);
            if (again == number) {
                throw e;
            }
        }
        return call.apply(new InteropApi.CallRequest(0, again, bytes));
    }

    private static Data readAnswer(byte[] bytes) {
        try {
            return Data.decode(bytes);
        } catch (SoulshaleException e) {
            throw new SoulshaleException(Abi.InteropStatus.UNCLEAR,
                    "the function ran, but its answer is lost: " + e.getMessage());
        }
    }

    /** Calls a function now and answers what it answers. */
    public Data call(String function, Data request) {
        return readAnswer(with(function, request, r -> InteropApi.call(true, r)));
    }

    /**
     * Calls a function as a task of its plugin; {@code reply} gets the answer on {@code owner},
     * exactly once, after 30 seconds at the latest. Nobody waits. When this throws, {@code reply}
     * does not run.
     */
    public void callLater(CoreTypes.Owner owner, String function, Data request, Reply reply) {
        if (replyRun == 0) {
            Fns.ReplyFn run = PluginApi::reply;
            replyRun = Callbacks.register(run);
        }
        long call = with(function, request,
                r -> InteropApi.callLater(r, new InteropApi.ReplySpec(owner, replyRun, 0, 0)));
        REPLIES.put(call, reply);
    }

    private static void reply(InteropApi.CallReply record) throws Exception {
        Reply reply = REPLIES.remove(record.call);
        if (reply == null) {
            return;
        }
        Data answer = null;
        SoulshaleException failure = null;
        if (record.status == Abi.Status.OK) {
            try {
                answer = readAnswer(record.data);
            } catch (SoulshaleException e) {
                failure = e;
            }
        } else {
            failure = new SoulshaleException(record.status, record.error);
        }
        reply.run(answer, failure);
    }
}
