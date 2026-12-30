// A plugin in Java as a WebAssembly component: greets players when they join, answers
// /hello and offers two functions to other plugins. META-INF/services/soulshale.Plugin names this class.
package hello;

import soulshale.Abi;
import soulshale.ApiOffer;
import soulshale.Data;
import soulshale.Events;
import soulshale.Plugin;
import soulshale.wit.CoreTypes;

public final class Hello extends Plugin {
    /** What players read when they join; {name} is the player's name. */
    private String greeting = "Hello from Java in WebAssembly, {name}!";

    @Override
    public void load(CoreTypes.Owner owner) {
        log(Abi.LogLevel.INFO, "hello from Java");
        Events.onPlayerJoin(e -> sendMessage(e.player, plain(greeting.replace("{name}", e.name))));
        command("hello", run -> {
            run.reply(new CoreTypes.Text(
                    "{\"text\":\"Hello from Java!\",\"color\":\"gold\"}", Abi.TextFormat.JSON));
            return 1;
        });
        // Functions for other plugins. Open: every plugin may call it, so only for what gives no
        // power. Restricted: the server's owner decides which WebAssembly plugins may call it.
        new ApiOffer("hello-java", 1, 0)
                .open("greeting", call ->
                        new Data().with("text", greeting.replace("{name}", call.request().text("name"))))
                .restricted("set_greeting", call -> {
                    greeting = call.request().text("text");
                    return new Data();
                })
                .register();
    }
}
