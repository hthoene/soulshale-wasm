/*
 * A plugin in C as a WebAssembly component: greets players when they join and logs its
 * start. The code is the same as for a native plugin; only the build differs (see
 * sdk/c/README.md):
 *
 *   sdk/c/build.sh examples/hello-c/hello.c hello-c.wasm
 *   soulshale-wasm pack hello-c.wasm --manifest examples/hello-c/wasm-plugin.toml
 */

#include <string.h>

#include "soulshale.h"

static const SoulHostRoot *root;
static SoulPluginId self;
static const SoulPlayers *players;
static const SoulEvents *events;

static SoulStr str(const char *s) {
    SoulStr out = { (const uint8_t *)s, strlen(s) };
    return out;
}

static SoulStatus on_join(void *user, SoulContext *ctx, SoulEventHeader *header) {
    (void)user;
    (void)ctx;
    const SoulPlayerJoinEvent *join = (const SoulPlayerJoinEvent *)header;
    SoulText text = { str("Hello from C in WebAssembly!"), SOUL_TEXT_FORMAT_PLAIN };
    return players->send_message(self, join->player, text);
}

static SoulStatus load(const SoulHostRoot *host, SoulPluginId plugin) {
    root = host;
    self = plugin;
    uint16_t minor = 0;
    players = root->interface(plugin, str(SOUL_PLAYERS_NAME), SOUL_PLAYERS_MAJOR, 0, &minor);
    events = root->interface(plugin, str(SOUL_EVENTS_NAME), SOUL_EVENTS_MAJOR, 0, &minor);
    if (players == NULL || events == NULL) {
        return SOUL_STATUS_UNSUPPORTED;
    }
    root->log(plugin, SOUL_LOG_LEVEL_INFO, str("hello from C"));
    SoulSubscribeSpec spec = {
        sizeof(SoulSubscribeSpec), SOUL_EVENT_PLAYER_JOIN, 0, 0, on_join, NULL, NULL,
    };
    uint64_t handler = 0;
    return events->subscribe(plugin, &spec, &handler);
}

static SoulStatus lifecycle(SoulContext *ctx) {
    (void)ctx;
    return SOUL_STATUS_OK;
}

const SoulPluginInfo *soulshale_plugin_abi(void) {
    static SoulPluginInfo info;
    info.size = sizeof(SoulPluginInfo);
    info.abi_major = 1;
    info.abi_minor = 0;
    info.panic_strategy = SOUL_PANIC_STRATEGY_UNWIND;
    info.data_version = 0;
    info.sdk_version = str("c");
    info.target = str("wasm32-wasip2");
    info.flags = 0;
    info.load = load;
    info.enable = lifecycle;
    info.disable = lifecycle;
    info.save_state = NULL;
    info.restore_state = NULL;
    return &info;
}
