/*
 * A plugin in C as a WebAssembly component: greets players when they join, logs its start and
 * offers two functions to other plugins. The code is the same as for a native plugin; only the build differs (see
 * sdk/c/README.md):
 *
 *   sdk/c/build.sh examples/hello-c/hello.c hello-c.wasm
 *   soulshale-wasm pack hello-c.wasm --manifest examples/hello-c/wasm-plugin.toml
 */

#include <string.h>

#include "soulshale.h"
#include "soulshale_calls.h"

static const SoulHostRoot *root;
static SoulPluginId self;
static const SoulPlayers *players;
static const SoulEvents *events;
static const SoulInterop *interop;
static char greeting[128] = "Hello from C in WebAssembly!";

static SoulStr str(const char *s) {
    SoulStr out = { (const uint8_t *)s, strlen(s) };
    return out;
}

static SoulStatus on_join(void *user, SoulContext *ctx, SoulEventHeader *header) {
    (void)user;
    (void)ctx;
    const SoulPlayerJoinEvent *join = (const SoulPlayerJoinEvent *)header;
    SoulText text = { str(greeting), SOUL_TEXT_FORMAT_PLAIN };
    return players->send_message(self, join->player, text);
}

/* Open: every plugin may ask for the greeting. */
static SoulStatus get_greeting(void *user, SoulContext *ctx, const SoulFunctionCall *call, SoulCallData *answer) {
    (void)user;
    (void)ctx;
    (void)call;
    soul_fields(answer, 1);
    soul_name(answer, "text");
    soul_text(answer, greeting);
    return SOUL_STATUS_OK;
}

/* Restricted: it changes what players see, so the server's owner decides which WebAssembly plugins
 * may call it. */
static SoulStatus set_greeting(void *user, SoulContext *ctx, const SoulFunctionCall *call, SoulCallData *answer) {
    SoulStr text;
    (void)user;
    (void)ctx;
    if (!soul_read_text(soul_field(call->data, "text"), &text) || text.len >= sizeof(greeting)) {
        return soul_fail(answer, "text is missing or too long");
    }
    memcpy(greeting, text.ptr, text.len);
    greeting[text.len] = 0;
    soul_fields(answer, 0);
    return SOUL_STATUS_OK;
}

static const SoulOffered functions[] = {
    SOUL_OPEN("greeting", get_greeting),
    SOUL_RESTRICTED("set_greeting", set_greeting),
};

static SoulStatus load(const SoulHostRoot *host, SoulPluginId plugin) {
    root = host;
    self = plugin;
    uint16_t minor = 0;
    players = root->interface(plugin, str(SOUL_PLAYERS_NAME), SOUL_PLAYERS_MAJOR, 0, &minor);
    events = root->interface(plugin, str(SOUL_EVENTS_NAME), SOUL_EVENTS_MAJOR, 0, &minor);
    interop = root->interface(plugin, str(SOUL_INTEROP_NAME), SOUL_INTEROP_MAJOR, 0, &minor);
    if (players == NULL || events == NULL || interop == NULL) {
        return SOUL_STATUS_UNSUPPORTED;
    }
    SoulStatus status = soul_offer(interop, plugin, "hello-c", 1, 0, functions, 2, NULL, NULL);
    if (status != SOUL_STATUS_OK) {
        return status;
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
