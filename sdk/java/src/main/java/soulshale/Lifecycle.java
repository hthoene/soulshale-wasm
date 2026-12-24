package soulshale;

import java.util.ServiceLoader;
import soulshale.wit.CoreTypes;
import soulshale.wit.GuestLifecycle;

/** The steps of the lifecycle the exports run, on the plugin {@link ServiceLoader} finds. */
final class Lifecycle {
    private Lifecycle() {
    }

    private static Plugin plugin;

    private static Plugin plugin() {
        if (plugin == null) {
            for (Plugin p : ServiceLoader.load(Plugin.class)) {
                plugin = p;
                break;
            }
        }
        return plugin;
    }

    static GuestLifecycle.PluginInfo info() {
        Plugin p = plugin();
        if (p == null) {
            return null;
        }
        // The all-zero player UUID in a callback means "no player" (see wit/guest.wit).
        return new GuestLifecycle.PluginInfo(Abi.MINOR, 1 << 31, "java", 0, p.keepsState(), p.keepsState());
    }

    static void load(CoreTypes.Owner owner) throws Exception {
        if (plugin() != null) {
            plugin.load(owner);
        }
    }

    static void enable() throws Exception {
        if (plugin() != null) {
            plugin.enable();
        }
    }

    static void disable() throws Exception {
        if (plugin() != null) {
            plugin.disable();
        }
    }

    static byte[] saveState() throws Exception {
        return plugin() != null ? plugin.saveState() : new byte[0];
    }

    static void restoreState(byte[] state) throws Exception {
        if (plugin() != null) {
            plugin.restoreState(state);
        }
    }
}
