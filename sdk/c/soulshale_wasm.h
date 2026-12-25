/*
 * What only a WebAssembly plugin needs, for plugins in C and C++. The same source builds as a native
 * plugin, which needs nobody's approval.
 */
#ifndef SOULSHALE_WASM_H
#define SOULSHALE_WASM_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <string.h>

#ifdef __cplusplus
extern "C" {
#endif

#ifdef __wasm__
bool soulshale_wasm_granted(const uint8_t *capability, size_t length);
#endif

/*
 * Whether the owner of the server granted the plugin a capability, such as "commands.watch": one of
 * `optional-permissions` in its manifest may be missing. Always true in a native plugin. A layer up
 * to 0.1.4 does not load a plugin that calls this.
 */
static inline bool soul_granted(const char *capability) {
#ifdef __wasm__
    return soulshale_wasm_granted((const uint8_t *)capability, strlen(capability));
#else
    (void)capability;
    return true;
#endif
}

#ifdef __cplusplus
}
#endif

#endif
