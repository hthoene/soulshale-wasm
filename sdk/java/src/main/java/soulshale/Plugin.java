package soulshale;

import java.util.ArrayList;
import java.util.List;
import soulshale.wit.CommandsApi;
import soulshale.wit.CoreHost;
import soulshale.wit.CoreTypes;
import soulshale.wit.PlayersApi;
import soulshale.wit.SchedulerApi;

/**
 * A plugin: extend it, override what it does in the steps of its lifecycle and name the class
 * in {@code META-INF/services/soulshale.Plugin} (the SDK finds it with
 * {@link java.util.ServiceLoader}). The plugin API itself is the classes of {@code soulshale.wit}
 * ({@code PlayersApi}, {@code EventsApi}, ...), its constants are {@link Abi}; a failed call
 * throws a {@link SoulshaleException}.
 */
public abstract class Plugin {
    /**
     * Subscribes, adds commands and reads the configuration. {@code owner} is the owner this
     * instance serves.
     */
    public void load(CoreTypes.Owner owner) throws Exception {
    }

    /** Runs after the worlds exist. */
    public void enable() throws Exception {
    }

    /** Runs at shutdown or before a reload. */
    public void disable() throws Exception {
    }

    /** Whether the plugin keeps state over a reload ({@link #saveState}, {@link #restoreState}). */
    public boolean keepsState() {
        return false;
    }

    /** The state to keep over a reload. */
    public byte[] saveState() throws Exception {
        return new byte[0];
    }

    /** Takes over the state of the build before. */
    public void restoreState(byte[] state) throws Exception {
    }

    /** Writes a line to the server's log ({@code Abi.LogLevel.INFO}, ...). */
    public static void log(int level, String message) {
        CoreHost.log(level, message);
    }

    /**
     * Whether the owner of the server granted the plugin a capability, such as
     * {@code commands.watch}: one of {@code optional-permissions} in its manifest may be missing.
     * Needs no capability itself. A layer up to 0.1.5 does not load a plugin that calls this.
     */
    public static boolean granted(String capability) {
        return CoreHost.granted(capability);
    }

    /** A text without formatting. */
    public static CoreTypes.Text plain(String text) {
        return new CoreTypes.Text(text, Abi.TextFormat.PLAIN);
    }

    /** Sends a chat message to a player. */
    public static void sendMessage(CoreTypes.Uuid player, CoreTypes.Text text) {
        PlayersApi.sendMessage(player, text);
    }

    /** What a command does: answers its result value. */
    @FunctionalInterface
    public interface CommandRun {
        int run(Invocation invocation) throws Exception;
    }

    /** Adds the command {@code /name} without arguments, for everyone. */
    public static void command(String name, CommandRun run) {
        command(name, run, "", 0);
    }

    /**
     * Adds the command {@code /name} without arguments, for who has {@code permission} (empty
     * for none) or the operator {@code level}. Trees with arguments go through
     * {@code CommandsApi.add} with a {@link Fns.CommandFn} of {@link Callbacks#register}.
     */
    public static void command(String name, CommandRun run, String permission, int level) {
        Fns.CommandFn execute = (invocation, result) -> run.run(new Invocation(invocation));
        List<CommandsApi.CommandNode> nodes = new ArrayList<>();
        nodes.add(new CommandsApi.CommandNode(Abi.NodeIndex.ROOT, Abi.Node.LITERAL, name, 0, false, 0, false, 0,
                level, permission, 1, 0));
        CommandsApi.add(new CommandsApi.CommandSpec(nodes, Callbacks.register(execute), 0, 0, 0, new ArrayList<>()));
    }

    /**
     * Runs {@code task} on the server's main owner after {@code delayTicks} ticks, then every
     * {@code periodTicks} ticks (0: once); answers the task's id for
     * {@code SchedulerApi.cancel}.
     */
    public static long schedule(long delayTicks, long periodTicks, Fns.TaskFn task) {
        return SchedulerApi.schedule(new SchedulerApi.TaskSpec(new CoreTypes.Owner(), delayTicks, periodTicks,
                Callbacks.register(task), 0, 0, 0, 0));
    }
}
