package soulshale;

import soulshale.wit.CommandsApi;
import soulshale.wit.CoreTypes;
import soulshale.wit.GuestLaterFields;

/** A run of a command. */
public final class Invocation {
    /** The invocation as the layer passes it. */
    public final CommandsApi.CommandInvocation raw;

    Invocation(CommandsApi.CommandInvocation raw) {
        this.raw = raw;
    }

    /** The player who runs the command; null for another sender. */
    public CoreTypes.Uuid player() {
        return raw.sender.kind == Abi.Sender.PLAYER ? raw.sender.entity : null;
    }

    /**
     * Whether the line was typed at the server console: false for everything else that runs as the
     * console, such as RCON, scheduled tasks, functions and other plugins, and on a server that does
     * not tell. Only while the command runs.
     */
    public boolean typedAtConsole() {
        try {
            return GuestLaterFields.commandFnInvocationSenderTyped() == Abi.Typed.YES;
        } catch (SoulshaleException e) {
            return false;
        }
    }

    /** Sends a text to who runs the command: a player gets a chat message, the console a log line. */
    public void reply(CoreTypes.Text text) {
        CoreTypes.Uuid player = player();
        if (player != null) {
            Plugin.sendMessage(player, text);
        } else {
            Plugin.log(Abi.LogLevel.INFO, text.text);
        }
    }
}
