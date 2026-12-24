/*
 * Functions plugins offer each other, for plugins in C and C++, native ones and WebAssembly ones.
 * The guide for authors, with what is open and what is restricted:
 * https://github.com/hthoene/soulshale/blob/dev/docs/plugins-calls.md
 *
 * Offer functions in `load`. Each one is open or restricted; the compiler refuses one that is not:
 *
 *   static SoulStatus price(void *user, SoulContext *ctx, const SoulFunctionCall *call, SoulCallData *answer) {
 *       SoulStr item;
 *       if (!soul_read_text(soul_field(call->data, "item"), &item)) {
 *           return soul_fail(answer, "there is no item");
 *       }
 *       soul_fields(answer, 1);
 *       soul_name(answer, "price");
 *       soul_float(answer, 12.5);
 *       return SOUL_STATUS_OK;
 *   }
 *
 *   static const SoulOffered functions[] = {
 *       SOUL_OPEN("price", price),
 *       SOUL_RESTRICTED("give_money", give_money),
 *   };
 *   status = soul_offer(interop, self, "shop", 1, 0, functions, 2, NULL, NULL);
 *
 * Call them from `enable` on:
 *
 *   static SoulFunction shop_price = { "shop", 1, 0, "price", 0 };
 *   SoulCallData request = { 0 }, answer = { 0 };
 *   soul_fields(&request, 1);
 *   soul_name(&request, "item");
 *   soul_text(&request, "diamond");
 *   double price;
 *   if (soul_call(interop, self, ctx, &shop_price, &request, &answer) == SOUL_STATUS_OK &&
 *       soul_read_float(soul_field(soul_bytes_of(&answer), "price"), &price)) { ... }
 *   soul_free(&request);
 *   soul_free(&answer);
 *
 * The status says whether the function ran. It did not with SOUL_INTEROP_STATUS_BUSY (try again
 * later), SOUL_STATUS_DENIED (the console names the command that allows it), NOT_FOUND, DISABLED,
 * LIMIT, INVALID_ARGUMENT and WRONG_PHASE. After SOUL_INTEROP_STATUS_UNCLEAR it MAY have run: never
 * call again.
 */
#ifndef SOULSHALE_CALLS_H
#define SOULSHALE_CALLS_H

#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#include "soulshale.h"

/* ---- Writing a request or an answer ---- */

/** The bytes of a request or an answer (CBOR). Starts as `{ 0 }`; `soul_free` frees it. */
typedef struct SoulCallData {
    uint8_t *ptr;
    size_t len;
    size_t cap;
    /** There was no memory left: it cannot be sent. */
    int broken;
    /** It holds the text of `soul_fail`. */
    int failure;
} SoulCallData;

static inline void soul_free(SoulCallData *data) {
    SoulCallData none = { NULL, 0, 0, 0, 0 };
    free(data->ptr);
    *data = none;
}

static inline SoulBytes soul_bytes_of(const SoulCallData *data) {
    SoulBytes out = { data->ptr, data->len };
    return out;
}

static inline void soul_put(SoulCallData *data, const void *bytes, size_t len) {
    if (data->broken || len == 0) {
        return;
    }
    if (len > data->cap - data->len) {
        size_t cap = data->cap < 64 ? 64 : data->cap;
        while (cap - data->len < len && cap <= SIZE_MAX / 2) {
            cap *= 2;
        }
        uint8_t *ptr = cap - data->len < len ? NULL : (uint8_t *)realloc(data->ptr, cap);
        if (ptr == NULL) {
            data->broken = 1;
            return;
        }
        data->ptr = ptr;
        data->cap = cap;
    }
    memcpy(data->ptr + data->len, bytes, len);
    data->len += len;
}

/* The start of a value: its kind, and its number in the shortest form. */
static inline void soul_put_head(SoulCallData *data, unsigned kind, uint64_t n) {
    uint8_t out[9];
    int length = n < 24 ? 0 : n <= UINT8_MAX ? 1 : n <= UINT16_MAX ? 2 : n <= UINT32_MAX ? 4 : 8;
    unsigned low = length == 0 ? (unsigned)n : length == 1 ? 24 : length == 2 ? 25 : length == 4 ? 26 : 27;
    out[0] = (uint8_t)(kind << 5 | low);
    for (int i = 0; i < length; i++) {
        out[length - i] = (uint8_t)(n >> (8 * i));
    }
    soul_put(data, out, (size_t)length + 1);
}

/** Starts `count` named fields; for each follow `soul_name` and a value. Write them in the order of
 * their names (`amount` before `to`). The outermost value of a request and an answer is this one. */
static inline void soul_fields(SoulCallData *data, uint32_t count) {
    soul_put_head(data, 5, count);
}

/** Starts a list; `count` values follow. */
static inline void soul_list(SoulCallData *data, uint32_t count) {
    soul_put_head(data, 4, count);
}

/** A text (UTF-8) of this length. */
static inline void soul_str(SoulCallData *data, SoulStr text) {
    soul_put_head(data, 3, text.len);
    soul_put(data, text.ptr, text.len);
}

/** A text (UTF-8) that ends with a zero. */
static inline void soul_text(SoulCallData *data, const char *text) {
    soul_put_head(data, 3, strlen(text));
    soul_put(data, text, strlen(text));
}

/** The name of the next field. */
static inline void soul_name(SoulCallData *data, const char *name) {
    soul_text(data, name);
}

static inline void soul_bytes(SoulCallData *data, SoulBytes bytes) {
    soul_put_head(data, 2, bytes.len);
    soul_put(data, bytes.ptr, bytes.len);
}

static inline void soul_int(SoulCallData *data, int64_t value) {
    if (value < 0) {
        soul_put_head(data, 1, (uint64_t)(-1 - value));
    } else {
        soul_put_head(data, 0, (uint64_t)value);
    }
}

static inline void soul_float(SoulCallData *data, double value) {
    uint8_t out[9] = { 0xfb };
    uint64_t bits;
    memcpy(&bits, &value, sizeof(bits));
    for (int i = 0; i < 8; i++) {
        out[8 - i] = (uint8_t)(bits >> (8 * i));
    }
    soul_put(data, out, sizeof(out));
}

static inline void soul_bool(SoulCallData *data, int value) {
    uint8_t out = value ? 0xf5 : 0xf4;
    soul_put(data, &out, 1);
}

static inline void soul_null(SoulCallData *data) {
    uint8_t out = 0xf6;
    soul_put(data, &out, 1);
}

/* ---- Reading a request or an answer ----
 *
 * `soul_field` and `soul_item` answer the bytes of a value, empty ones when it is not there or the
 * data is broken; the soul_read_ functions then answer 0, as for another type. */

/* Reads the start of a value: its kind (-1: broken), the low bits and the number. */
static inline int soul_take_head(SoulBytes *in, unsigned *low, uint64_t *n) {
    if (in->len == 0) {
        return -1;
    }
    int kind = in->ptr[0] >> 5;
    size_t length = 0;
    *low = in->ptr[0] & 0x1f;
    *n = *low;
    if (*low > 27) {
        return -1;
    }
    if (*low >= 24) {
        length = (size_t)1 << (*low - 24);
        if (in->len - 1 < length) {
            return -1;
        }
        *n = 0;
        for (size_t i = 1; i <= length; i++) {
            *n = *n << 8 | in->ptr[i];
        }
    }
    in->ptr += length + 1;
    in->len -= length + 1;
    return kind;
}

/* Goes over a value; 0 when it is broken. */
static inline int soul_skip(SoulBytes *in, int depth) {
    unsigned low;
    uint64_t n;
    int kind = soul_take_head(in, &low, &n);
    switch (kind) {
    case 0:
    case 1:
        return n <= INT64_MAX;
    case 2:
    case 3:
        if (n > in->len) {
            return 0;
        }
        in->ptr += n;
        in->len -= (size_t)n;
        return 1;
    case 4:
    case 5:
        if (depth == 32) {
            return 0;
        }
        for (; n > 0; n--) {
            if (kind == 5 && (in->len == 0 || in->ptr[0] >> 5 != 3 || !soul_skip(in, depth + 1))) {
                return 0;
            }
            if (!soul_skip(in, depth + 1)) {
                return 0;
            }
        }
        return 1;
    case 7:
        return (low >= 20 && low <= 22) || low >= 25;
    default:
        return 0;
    }
}

/** Reads a text; it lies in the data. */
static inline int soul_read_text(SoulBytes value, SoulStr *out) {
    unsigned low;
    uint64_t n;
    if (soul_take_head(&value, &low, &n) != 3 || n > value.len) {
        return 0;
    }
    out->ptr = value.ptr;
    out->len = (size_t)n;
    return 1;
}

/** Reads bytes; they lie in the data. */
static inline int soul_read_bytes(SoulBytes value, SoulBytes *out) {
    unsigned low;
    uint64_t n;
    if (soul_take_head(&value, &low, &n) != 2 || n > value.len) {
        return 0;
    }
    out->ptr = value.ptr;
    out->len = (size_t)n;
    return 1;
}

/** Reads a whole number. */
static inline int soul_read_int(SoulBytes value, int64_t *out) {
    unsigned low;
    uint64_t n;
    int kind = soul_take_head(&value, &low, &n);
    if (kind < 0 || kind > 1 || n > INT64_MAX) {
        return 0;
    }
    *out = kind == 0 ? (int64_t)n : -1 - (int64_t)n;
    return 1;
}

/** Reads a number, also a whole one. */
static inline int soul_read_float(SoulBytes value, double *out) {
    unsigned low;
    uint64_t n;
    int64_t whole;
    if (soul_read_int(value, &whole)) {
        *out = (double)whole;
        return 1;
    }
    if (soul_take_head(&value, &low, &n) != 7) {
        return 0;
    }
    if (low == 26) {
        uint32_t bits = (uint32_t)n;
        float single;
        memcpy(&single, &bits, sizeof(single));
        *out = single;
        return 1;
    }
    if (low == 25) {
        /* 16 bits: the exponent and the fraction move to their places in 64 bits. */
        uint64_t exponent = n >> 10 & 0x1f, fraction = n & 0x3ff;
        if (exponent == 0) {
            *out = (double)fraction / 16777216.0;
            if (n >> 15) {
                *out = -*out;
            }
            return 1;
        }
        exponent = exponent == 31 ? 0x7ff : exponent + 1008;
        n = n >> 15 << 63 | exponent << 52 | fraction << 42;
    } else if (low != 27) {
        return 0;
    }
    memcpy(out, &n, sizeof(*out));
    return 1;
}

/** Reads true (1) or false (0). */
static inline int soul_read_bool(SoulBytes value, int *out) {
    if (value.len == 0 || (value.ptr[0] != 0xf4 && value.ptr[0] != 0xf5)) {
        return 0;
    }
    *out = value.ptr[0] == 0xf5;
    return 1;
}

/** Whether the value is null. */
static inline int soul_is_null(SoulBytes value) {
    return value.len > 0 && value.ptr[0] == 0xf6;
}

/* The value behind `value`'s start. */
static inline SoulBytes soul_one(SoulBytes in) {
    SoulBytes one = in, none = { NULL, 0 };
    if (!soul_skip(&in, 0)) {
        return none;
    }
    one.len -= in.len;
    return one;
}

/** The value of the field `name`. */
static inline SoulBytes soul_field(SoulBytes fields, const char *name) {
    SoulBytes none = { NULL, 0 };
    unsigned low;
    uint64_t n;
    if (soul_take_head(&fields, &low, &n) != 5) {
        return none;
    }
    for (; n > 0; n--) {
        SoulStr found;
        if (!soul_read_text(fields, &found) || !soul_skip(&fields, 0)) {
            return none;
        }
        if (found.len == strlen(name) && memcmp(found.ptr, name, found.len) == 0) {
            return soul_one(fields);
        }
        if (!soul_skip(&fields, 0)) {
            return none;
        }
    }
    return none;
}

/** How many values a list has; -1 for no list. */
static inline int64_t soul_count(SoulBytes list) {
    unsigned low;
    uint64_t n;
    return soul_take_head(&list, &low, &n) == 4 && n <= INT64_MAX ? (int64_t)n : -1;
}

/** The value at `index` in a list. */
static inline SoulBytes soul_item(SoulBytes list, uint64_t index) {
    SoulBytes none = { NULL, 0 };
    unsigned low;
    uint64_t n;
    if (soul_take_head(&list, &low, &n) != 4 || index >= n) {
        return none;
    }
    for (; index > 0; index--) {
        if (!soul_skip(&list, 0)) {
            return none;
        }
    }
    return soul_one(list);
}

/* ---- Offering functions ---- */

/** A function: writes its answer and answers SOUL_STATUS_OK, or `return soul_fail(answer, "why")`.
 * The caller gets every status but OK and UNCLEAR as SOUL_STATUS_ERROR: the function ran. */
typedef SoulStatus (*SoulOfferedFn)(void *user, SoulContext *ctx, const SoulFunctionCall *call, SoulCallData *answer);

/** A function a plugin offers: SOUL_OPEN, SOUL_RESTRICTED or one of their _LATER variants. */
typedef struct SoulOffered {
    uint32_t access;
    int later;
    const char *name;
    SoulOfferedFn run;
} SoulOffered;

/** A function every plugin may call. Only for what gives the caller no power: asking for a price. */
#define SOUL_OPEN(name, run) { SOUL_FUNCTION_ACCESS_OPEN, 0, name, run }
/** A function a WebAssembly plugin may call only after the server's owner allowed it: for everything
 * else, such as giving money. */
#define SOUL_RESTRICTED(name, run) { SOUL_FUNCTION_ACCESS_RESTRICTED, 0, name, run }
/** Like SOUL_OPEN for a function that may answer later: it keeps `call->call`, answers
 * SOUL_INTEROP_STATUS_PENDING and calls `soul_answer` within 30 seconds. */
#define SOUL_OPEN_LATER(name, run) { SOUL_FUNCTION_ACCESS_OPEN, 1, name, run }
/** Like SOUL_RESTRICTED for a function that may answer later. */
#define SOUL_RESTRICTED_LATER(name, run) { SOUL_FUNCTION_ACCESS_RESTRICTED, 1, name, run }

/** Makes `text` the failure the caller reads. */
static inline SoulStatus soul_fail(SoulCallData *answer, const char *text) {
    soul_free(answer);
    soul_put(answer, text, strlen(text));
    answer->failure = 1;
    return SOUL_STATUS_ERROR;
}

/* What the caller learns: never that nothing happened, since a status that says so may come from
 * anything the function did after something else. */
static inline SoulStatus soul_ended(SoulStatus status, SoulCallData *answer) {
    if (status == SOUL_STATUS_OK && (answer->broken || answer->failure || answer->len == 0)) {
        status = SOUL_STATUS_ERROR;
    }
    if (status != SOUL_STATUS_OK && !answer->failure) {
        soul_free(answer);
    }
    return status == SOUL_STATUS_OK || status == SOUL_INTEROP_STATUS_UNCLEAR ? status : SOUL_STATUS_ERROR;
}

typedef struct SoulOffer {
    const SoulOffered *functions;
    size_t count;
    void *user;
} SoulOffer;

static inline SoulStatus soul_run_offered(void *user, SoulContext *ctx, const SoulFunctionCall *call,
                                          const SoulByteSink *sink) {
    const SoulOffer *offer = (const SoulOffer *)user;
    SoulCallData answer = { NULL, 0, 0, 0, 0 };
    SoulBytes rest = call->data;
    SoulStatus status;
    if (call->function >= offer->count) {
        return SOUL_STATUS_NOT_FOUND;
    }
    if (rest.len == 0 || rest.ptr[0] >> 5 != 5 || !soul_skip(&rest, 0) || rest.len != 0) {
        return SOUL_STATUS_INVALID_ARGUMENT;
    }
    const SoulOffered *function = &offer->functions[call->function];
    if (function->later && !(call->flags & SOUL_CALL_FLAG_LATER)) {
        return SOUL_INTEROP_STATUS_BUSY;
    }
    status = function->run(offer->user, ctx, call, &answer);
    if (status != SOUL_INTEROP_STATUS_PENDING || !function->later) {
        status = soul_ended(status, &answer);
        if (answer.len > 0) {
            sink->write(sink->state, soul_bytes_of(&answer));
        }
    }
    soul_free(&answer);
    return status;
}

/** Offers functions to other plugins, in `load`. `api` is the plugin's id, or its id, `:` and a name
 * of its own. Raise `minor` when you add something, `major` when old callers would break.
 * `functions` must stay (a `static const` list); `handle` (or NULL) gets the number for
 * `interop->withdraw`. */
static inline SoulStatus soul_offer(const SoulInterop *interop, SoulPluginId self, const char *api, uint32_t major,
                                    uint32_t minor, const SoulOffered *functions, size_t count, void *user,
                                    uint64_t *handle) {
    uint64_t number = 0;
    SoulStatus status = SOUL_STATUS_LIMIT;
    SoulOffer *offer = (SoulOffer *)malloc(sizeof(SoulOffer));
    SoulFunctionSpec *specs = (SoulFunctionSpec *)calloc(count + 1, sizeof(SoulFunctionSpec));
    if (offer != NULL && specs != NULL) {
        SoulApiSpec spec;
        offer->functions = functions;
        offer->count = count;
        offer->user = user;
        for (size_t i = 0; i < count; i++) {
            specs[i].size = sizeof(SoulFunctionSpec);
            specs[i].access = functions[i].access;
            specs[i].name.ptr = (const uint8_t *)functions[i].name;
            specs[i].name.len = strlen(functions[i].name);
        }
        memset(&spec, 0, sizeof(spec));
        spec.size = sizeof(spec);
        spec.name.ptr = (const uint8_t *)api;
        spec.name.len = strlen(api);
        spec.major = major;
        spec.minor = minor;
        spec.later = SOUL_OWNER_GLOBAL;
        spec.functions.ptr = specs;
        spec.functions.len = count;
        spec.run = soul_run_offered;
        spec.drop = free;
        spec.user = offer;
        status = interop->offer(self, &spec, &number);
        if (status == SOUL_STATUS_OK) {
            /* The server frees it when the API is gone. */
            offer = NULL;
        }
    }
    free(specs);
    free(offer);
    if (handle != NULL) {
        *handle = number;
    }
    return status;
}

/** Answers a call a _LATER function left open, once: with `status` SOUL_STATUS_OK what `answer`
 * holds, else the failure of `soul_fail`. Frees `answer`. */
static inline SoulStatus soul_answer(const SoulInterop *interop, SoulPluginId self, uint64_t call, SoulStatus status,
                                     SoulCallData *answer) {
    status = soul_ended(status, answer);
    SoulStatus sent = interop->answer(self, call, status, soul_bytes_of(answer));
    soul_free(answer);
    return sent;
}

/* ---- Calling functions ---- */

/** A function of another plugin: `{ "shop", 1, 0, "price", 0 }`, found at its first call and again
 * when the other plugin was reloaded. */
typedef struct SoulFunction {
    const char *api;
    uint32_t major;
    uint32_t minor;
    const char *name;
    /** Its number while the server runs; starts as 0. */
    uint64_t number;
} SoulFunction;

/** Finds a function; SOUL_STATUS_NOT_FOUND when the other plugin or the function is not there. */
static inline SoulStatus soul_find(const SoulInterop *interop, SoulPluginId self, SoulFunction *function) {
    SoulStr api = { (const uint8_t *)function->api, strlen(function->api) };
    SoulStr name = { (const uint8_t *)function->name, strlen(function->name) };
    return interop->find(self, api, function->major, function->minor, name, &function->number);
}

static inline void soul_take_bytes(void *state, SoulBytes bytes) {
    soul_put((SoulCallData *)state, bytes.ptr, bytes.len);
}

/* One attempt of a call: at once with `answer`, else later with `reply`. */
static inline SoulStatus soul_try(const SoulInterop *interop, SoulPluginId self, SoulContext *ctx, uint64_t function,
                                  SoulBytes request, SoulCallData *answer, const SoulReplySpec *reply, uint64_t *call) {
    SoulCallRequest spec = { sizeof(SoulCallRequest), 0, function, request, 0 };
    SoulByteSink sink = { sizeof(SoulByteSink), answer, soul_take_bytes };
    if (reply != NULL) {
        return interop->call_later(self, &spec, reply, call);
    }
    return interop->call(self, ctx, &spec, &sink);
}

static inline SoulStatus soul_begin(const SoulInterop *interop, SoulPluginId self, SoulContext *ctx,
                                    SoulFunction *function, const SoulCallData *request, SoulCallData *answer,
                                    const SoulReplySpec *reply, uint64_t *call) {
    uint64_t known = function->number;
    SoulStatus status;
    if (request->broken) {
        return SOUL_STATUS_LIMIT;
    }
    if (known == 0) {
        status = soul_find(interop, self, function);
        if (status != SOUL_STATUS_OK) {
            return status;
        }
        return soul_try(interop, self, ctx, function->number, soul_bytes_of(request), answer, reply, call);
    }
    status = soul_try(interop, self, ctx, known, soul_bytes_of(request), answer, reply, call);
    if (status != SOUL_STATUS_NOT_FOUND) {
        return status;
    }
    /* The API went away: the function may have another number now. With the same one the answer came
     * from the function itself, which must not run twice. */
    if (soul_find(interop, self, function) != SOUL_STATUS_OK || function->number == known) {
        return SOUL_STATUS_NOT_FOUND;
    }
    return soul_try(interop, self, ctx, function->number, soul_bytes_of(request), answer, reply, call);
}

/** Calls a function now and writes its answer; free both with `soul_free`. */
static inline SoulStatus soul_call(const SoulInterop *interop, SoulPluginId self, SoulContext *ctx,
                                   SoulFunction *function, const SoulCallData *request, SoulCallData *answer) {
    soul_free(answer);
    SoulStatus status = soul_begin(interop, self, ctx, function, request, answer, NULL, NULL);
    /* It ran, but there was no memory for its answer. */
    return status == SOUL_STATUS_OK && answer->broken ? SOUL_INTEROP_STATUS_UNCLEAR : status;
}

/** Calls a function as a task of its plugin; `reply` gets the answer exactly once, after 30 seconds at
 * the latest. After any status but SOUL_STATUS_OK it does not run, and `reply->user` stays yours. `call`
 * gets the call's number. */
static inline SoulStatus soul_call_later(const SoulInterop *interop, SoulPluginId self, SoulFunction *function,
                                         const SoulCallData *request, const SoulReplySpec *reply, uint64_t *call) {
    return soul_begin(interop, self, NULL, function, request, NULL, reply, call);
}

#endif
