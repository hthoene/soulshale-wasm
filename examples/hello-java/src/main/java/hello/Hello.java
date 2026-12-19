// A plugin in Java as a WebAssembly component: greets players when they join and answers
// /hello. META-INF/services/soulshale.Plugin names this class.
package hello;

import soulshale.Abi;
import soulshale.Events;
import soulshale.Plugin;
import soulshale.wit.CoreTypes;

public final class Hello extends Plugin {
    @Override
    public void load(CoreTypes.Owner owner) {
        log(Abi.LogLevel.INFO, "hello from Java");
        Events.onPlayerJoin(e -> sendMessage(e.player, plain("Hello from Java in WebAssembly, " + e.name + "!")));
        command("hello", run -> {
            run.reply(plain("Hello from Java!"));
            return 1;
        });
    }
}
