package soulshale;

import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.List;
import soulshale.wit.CoreHost;
import soulshale.wit.InteropApi;

/**
 * Offers functions to other plugins, in {@code load}. Each one is open or restricted:
 *
 * <pre>{@code
 * new ApiOffer("shop", 1, 0)
 *         .open("price", this::price)
 *         .restricted("give_money", this::giveMoney)
 *         .register();
 * }</pre>
 *
 * The guide, with what is open and what is restricted:
 * <a href="https://github.com/hthoene/soulshale/blob/dev/docs/plugins-calls.md">plugins-calls.md</a>
 */
public final class ApiOffer {
    /** A function that answers at once. */
    @FunctionalInterface
    public interface Now {
        Data run(Call call) throws Exception;
    }

    /** A function that answers later. An exception it throws is its answer. */
    @FunctionalInterface
    public interface Later {
        void run(Call call, Answer answer) throws Exception;
    }

    /**
     * A call of a function this plugin offers.
     *
     * @param request what it asks
     * @param caller the id of the plugin that calls; the server says it
     * @param callerKind what kind of plugin that is ({@code Abi.PluginKind})
     */
    public record Call(Data request, String caller, int callerKind) {
    }

    /**
     * The answer a function still owes. Without one within 30 seconds the caller gets
     * {@code Abi.InteropStatus.UNCLEAR}.
     */
    public static final class Answer {
        private final long call;
        private boolean done;

        private Answer(long call) {
            this.call = call;
        }

        /** Answers the call. */
        public void send(Data data) {
            end(Result.of(() -> data));
        }

        /** Answers with an error; the caller gets its text. */
        public void fail(Exception e) {
            end(Result.failed(e));
        }

        private void end(Result result) {
            if (done) {
                throw new SoulshaleException(Abi.Status.NOT_FOUND, "the call is answered already");
            }
            done = true;
            InteropApi.answer(call, result.code, result.data);
        }
    }

    private interface Body {
        Data run() throws Exception;
    }

    private record Result(int code, byte[] data) {
        static Result error(int code, String text) {
            return new Result(code, String.valueOf(text).getBytes(StandardCharsets.UTF_8));
        }

        /** What a function answered. */
        static Result of(Body body) {
            try {
                return new Result(Abi.Status.OK, body.run().encode());
            } catch (Exception e) {
                return failed(e);
            }
        }

        /**
         * The failure of a function that ran. It never tells the caller that nothing happened: the
         * codes that say so may come from anything the function did after something else.
         */
        static Result failed(Exception e) {
            boolean unclear = e instanceof SoulshaleException s && s.code() == Abi.InteropStatus.UNCLEAR;
            String text = e.getMessage() != null ? e.getMessage() : e.getClass().getName();
            return error(unclear ? Abi.InteropStatus.UNCLEAR : Abi.Status.ERROR, text);
        }
    }

    private final String name;
    private final int major;
    private final int minor;
    private final List<InteropApi.FunctionSpec> specs = new ArrayList<>();
    /** Each one a {@link Now} or a {@link Later}. */
    private final List<Object> functions = new ArrayList<>();

    /**
     * The name is the plugin's id, or its id, {@code :} and a name of its own. Raise {@code minor}
     * when you add something, {@code major} when old callers would break.
     */
    public ApiOffer(String name, int major, int minor) {
        this.name = name;
        this.major = major;
        this.minor = minor;
    }

    /** A function every plugin may call. Only for what gives the caller no power: asking for a price. */
    public ApiOffer open(String function, Now run) {
        return add(Abi.FunctionAccess.OPEN, function, run);
    }

    /**
     * A function a WebAssembly plugin may call only after the server's owner allowed it: for
     * everything else, such as giving money.
     */
    public ApiOffer restricted(String function, Now run) {
        return add(Abi.FunctionAccess.RESTRICTED, function, run);
    }

    /** {@link #open} for a function that answers later. */
    public ApiOffer openLater(String function, Later run) {
        return add(Abi.FunctionAccess.OPEN, function, run);
    }

    /** {@link #restricted} for a function that answers later. */
    public ApiOffer restrictedLater(String function, Later run) {
        return add(Abi.FunctionAccess.RESTRICTED, function, run);
    }

    private ApiOffer add(int access, String function, Object run) {
        specs.add(new InteropApi.FunctionSpec(access, 0, function));
        functions.add(run);
        return this;
    }

    /** Offers the functions; answers the handle for {@code InteropApi.withdraw}. */
    public long register() {
        Fns.FunctionFn run = (call, sink) -> {
            Result result = run(call);
            if (result.data.length > 0) {
                CoreHost.byteSinkWrite(sink, result.data);
            }
            if (result.code != Abi.Status.OK) {
                throw new SoulshaleException(result.code, "");
            }
        };
        return InteropApi.offer(new InteropApi.ApiSpec(0, name, major, minor, Abi.Owner.GLOBAL, specs,
                Callbacks.register(run), 0, 0));
    }

    private Result run(InteropApi.FunctionCall record) {
        if (record.function < 0 || record.function >= functions.size()) {
            return Result.error(Abi.Status.NOT_FOUND, "there is no such function");
        }
        Call call;
        try {
            call = new Call(Data.decode(record.data), record.caller, record.callerKind);
        } catch (SoulshaleException e) {
            return Result.error(e.code(), e.getMessage());
        }
        Object function = functions.get(record.function);
        if (function instanceof Now now) {
            return Result.of(() -> now.run(call));
        }
        if ((record.flags & Abi.CallFlag.LATER) == 0) {
            return Result.error(Abi.InteropStatus.BUSY, "this function answers later: call it with callLater");
        }
        Answer answer = new Answer(record.call);
        try {
            ((Later) function).run(call, answer);
        } catch (Exception e) {
            if (!answer.done) {
                answer.done = true;
                return Result.failed(e);
            }
            Plugin.log(Abi.LogLevel.ERROR, "a function failed after its answer: " + e.getMessage());
        }
        return new Result(Abi.InteropStatus.PENDING, new byte[0]);
    }
}
