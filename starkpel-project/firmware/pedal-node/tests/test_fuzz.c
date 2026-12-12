/*
 * Robustness tests with pseudo-random input. The seeds are fixed, so every
 * run executes exactly the same cases and a failure can be reproduced.
 *
 * They are meant to be run with and without ASan/UBSan
 * (cmake -DPN_SANITIZE=ON). Input buffers handed to the code under test are
 * heap blocks of the exact size, so a read past the end is reported by the
 * sanitizer; output buffers are followed by guard bytes that are checked
 * after every call, so a write past the end is caught in any build.
 *
 * Each test compares the code under test with a small reference model
 * written here from contracts/specs/pedal-protocol.md, in a different style
 * (no shared code with src/).
 */

#include <stdlib.h>
#include <string.h>

#include "pn_cobs.h"
#include "pn_crc16.h"
#include "pn_hal_sim.h"
#include "pn_node.h"
#include "pn_protocol.h"
#include "pn_test.h"
#include "test_support.h"

#define GUARD_SIZE 16u
#define GUARD_BYTE 0xA5u

/* ------------------------------------------------------------------------ */
/* Helpers                                                                   */
/* ------------------------------------------------------------------------ */

/* Heap block of exactly `len` bytes (at least one is requested, so that the
 * pointer is never NULL). The test aborts if the host has no memory. */
static uint8_t *exact_alloc(size_t len)
{
    uint8_t *p = (uint8_t *)malloc((len == 0u) ? 1u : len);

    if (p == NULL) {
        abort();
    }
    return p;
}

/* Output buffer of `cap` usable bytes followed by guard bytes. */
static uint8_t *guarded_alloc(size_t cap)
{
    uint8_t *p = exact_alloc(cap + GUARD_SIZE);

    memset(p, 0xEE, cap);
    memset(p + cap, (int)GUARD_BYTE, GUARD_SIZE);
    return p;
}

static bool guard_intact(const uint8_t *p, size_t cap)
{
    size_t i;

    for (i = 0u; i < GUARD_SIZE; i++) {
        if (p[cap + i] != GUARD_BYTE) {
            return false;
        }
    }
    return true;
}

static uint8_t rnd_byte(ts_rng_t *rng)
{
    return (uint8_t)(ts_rng_next(rng) >> 11);
}

static uint8_t rnd_nonzero(ts_rng_t *rng)
{
    return (uint8_t)(1u + ts_rng_below(rng, 255u));
}

/* Reference CRC-16/CCITT-FALSE, byte-wise formulation (the code under test
 * is bit-serial). */
static uint16_t ref_crc(const uint8_t *data, size_t len)
{
    uint16_t crc = 0xFFFFu;
    size_t i;

    for (i = 0u; i < len; i++) {
        uint16_t x = (uint16_t)((uint16_t)(crc >> 8) ^ (uint16_t)data[i]);

        x = (uint16_t)(x ^ (uint16_t)(x >> 4));
        crc = (uint16_t)((uint16_t)(crc << 8) ^ (uint16_t)(x << 12) ^ (uint16_t)(x << 5) ^ x);
    }
    return crc;
}

/* Reference COBS decoder. `out` must hold at least `len` bytes. Returns
 * false if the input is malformed. */
static bool ref_cobs_decode(const uint8_t *in, size_t len, uint8_t *out, size_t *out_len)
{
    size_t i;
    size_t w = 0u;

    if (len == 0u) {
        return false;
    }
    for (i = 0u; i < len; i++) {
        if (in[i] == 0u) {
            return false;
        }
    }
    i = 0u;
    while (i < len) {
        const size_t code = in[i];
        size_t k;

        if ((i + code) > len) {
            return false; /* the block announces more bytes than there are */
        }
        for (k = 1u; k < code; k++) {
            out[w] = in[i + k];
            w++;
        }
        i += code;
        if ((code != 0xFFu) && (i < len)) {
            out[w] = 0u;
            w++;
        }
    }
    *out_len = w;
    return true;
}

/* Reference COBS encoder (canonical form), written group by group: the input
 * is split at its zeros and each group of non-zero bytes is emitted as full
 * blocks of 254 bytes plus one last block. `out` must hold
 * PN_COBS_ENCODED_MAX(len) bytes. Returns the encoded size. */
static size_t ref_cobs_encode(const uint8_t *in, size_t len, uint8_t *out)
{
    size_t i = 0u;
    size_t w = 0u;

    for (;;) {
        size_t group = 0u;
        bool ended_by_zero;

        while (((i + group) < len) && (in[i + group] != 0u)) {
            group++;
        }
        ended_by_zero = (i + group) < len;
        while (group >= 254u) {
            out[w] = 0xFFu;
            memcpy(&out[w + 1u], &in[i], 254u);
            w += 255u;
            i += 254u;
            group -= 254u;
            if ((group == 0u) && !ended_by_zero) {
                return w; /* canonical: nothing after a full block that ends the input */
            }
        }
        out[w] = (uint8_t)(group + 1u);
        if (group > 0u) {
            memcpy(&out[w + 1u], &in[i], group);
        }
        w += group + 1u;
        i += group;
        if (!ended_by_zero) {
            return w;
        }
        i++; /* the zero itself is not transmitted */
    }
}

/* Reference classification of a raw frame: the table of section 5 of the
 * protocol specification, checks 3 to 8, in order. */
static pn_reject_t ref_classify(const uint8_t *raw, size_t len, pn_receiver_t receiver)
{
    size_t payload;
    uint16_t stored;

    if (len < 6u) {
        return PN_REJECT_TOO_SHORT;
    }
    stored = (uint16_t)((uint16_t)raw[len - 2u] | (uint16_t)((uint16_t)raw[len - 1u] << 8));
    if (ref_crc(raw, len - 2u) != stored) {
        return PN_REJECT_CRC;
    }
    if (raw[0] != 0x01u) {
        return PN_REJECT_VERSION;
    }
    switch (raw[1]) {
    case 0x01u:
    case 0x02u:
    case 0x03u:
        if (receiver != PN_RECEIVER_HOST) {
            return PN_REJECT_TYPE;
        }
        payload = 8u;
        break;
    case 0x10u:
        if (receiver != PN_RECEIVER_NODE) {
            return PN_REJECT_TYPE;
        }
        payload = 2u;
        break;
    case 0x11u:
        if (receiver != PN_RECEIVER_NODE) {
            return PN_REJECT_TYPE;
        }
        payload = 0u;
        break;
    default:
        return PN_REJECT_TYPE;
    }
    if (len != (6u + payload)) {
        return PN_REJECT_LENGTH;
    }
    switch (raw[1]) {
    case 0x01u: /* STATUS: inputs, flags, led_state, reserved */
        if ((raw[8] > 0x07u) || (raw[9] > 0x03u) || (raw[10] > 3u) || (raw[11] != 0u)) {
            return PN_REJECT_FIELD;
        }
        break;
    case 0x02u: /* EVENT: event_code, inputs, flags, reserved */
        if ((raw[8] < 1u) || (raw[8] > 7u) || (raw[9] > 0x07u) || (raw[10] > 0x03u) ||
            (raw[11] != 0u)) {
            return PN_REJECT_FIELD;
        }
        break;
    case 0x10u: /* HOST_HEARTBEAT: host_state, reserved */
        if ((raw[4] > 3u) || (raw[5] != 0u)) {
            return PN_REJECT_FIELD;
        }
        break;
    default:
        break;
    }
    return PN_REJECT_NONE;
}

/* A frame with random but legal field values, of a type that `receiver`
 * accepts. */
static pn_frame_t random_valid_frame(ts_rng_t *rng, pn_receiver_t receiver)
{
    pn_frame_t f;

    memset(&f, 0, sizeof f);
    f.seq = (uint16_t)ts_rng_next(rng);
    if (receiver == PN_RECEIVER_HOST) {
        switch (ts_rng_below(rng, 3u)) {
        case 0u:
            f.type = (uint8_t)PN_FRAME_STATUS;
            f.payload.status.uptime_ms = ts_rng_next(rng);
            f.payload.status.inputs = (uint8_t)ts_rng_below(rng, 8u);
            f.payload.status.flags = (uint8_t)ts_rng_below(rng, 4u);
            f.payload.status.led_state = (uint8_t)ts_rng_below(rng, 4u);
            break;
        case 1u:
            f.type = (uint8_t)PN_FRAME_EVENT;
            f.payload.event.uptime_ms = ts_rng_next(rng);
            f.payload.event.event_code = (uint8_t)(1u + ts_rng_below(rng, 7u));
            f.payload.event.inputs = (uint8_t)ts_rng_below(rng, 8u);
            f.payload.event.flags = (uint8_t)ts_rng_below(rng, 4u);
            break;
        default:
            f.type = (uint8_t)PN_FRAME_HELLO;
            f.payload.hello.fw_major = rnd_byte(rng);
            f.payload.hello.fw_minor = rnd_byte(rng);
            f.payload.hello.fw_patch = rnd_byte(rng);
            f.payload.hello.hw_rev = rnd_byte(rng);
            f.payload.hello.device_serial = ts_rng_next(rng);
            break;
        }
    } else if (ts_rng_below(rng, 4u) == 0u) {
        f.type = (uint8_t)PN_FRAME_HELLO_REQ;
    } else {
        f.type = (uint8_t)PN_FRAME_HOST_HEARTBEAT;
        f.payload.host_heartbeat.host_state = (uint8_t)ts_rng_below(rng, 4u);
    }
    return f;
}

/* ------------------------------------------------------------------------ */
/* COBS                                                                      */
/* ------------------------------------------------------------------------ */

static void fill_random(ts_rng_t *rng, uint8_t *buf, size_t len, unsigned style)
{
    size_t i;

    for (i = 0u; i < len; i++) {
        switch (style) {
        case 0u: /* uniform */
            buf[i] = rnd_byte(rng);
            break;
        case 1u: /* no zeros */
            buf[i] = rnd_nonzero(rng);
            break;
        case 2u: /* small values: short blocks, plausible code bytes */
            buf[i] = (uint8_t)ts_rng_below(rng, 6u);
            break;
        default: /* mostly non-zero small values, a zero now and then */
            buf[i] = (ts_rng_below(rng, 9u) == 0u) ? (uint8_t)0u
                                                   : (uint8_t)(1u + ts_rng_below(rng, 12u));
            break;
        }
    }
}

static void test_cobs_decode_random_input(void)
{
    uint8_t plain[600];
    uint8_t staged[PN_COBS_ENCODED_MAX(600u)];
    uint8_t ref_out[PN_COBS_ENCODED_MAX(600u)];
    unsigned long ok = 0ul;
    unsigned long malformed = 0ul;
    unsigned long overflow = 0ul;
    unsigned long iter;
    ts_rng_t rng;

    ts_rng_seed(&rng, 0xC0B5DEC0u);
    for (iter = 0ul; iter < 150000ul; iter++) {
        /* Mostly short inputs; sometimes long enough to cross a full block. */
        size_t in_len = (ts_rng_below(&rng, 8u) == 0u) ? ts_rng_below(&rng, 600u)
                                                       : ts_rng_below(&rng, 40u);
        size_t out_cap;
        uint8_t *in;
        uint8_t *out;
        size_t ref_len = 0u;
        size_t out_len = 0xFFFFu;
        bool ref_ok;
        pn_cobs_status_t st;

        if (ts_rng_below(&rng, 3u) == 0u) {
            /* A well-formed encoding of random data, sometimes with one
             * byte damaged afterwards. */
            fill_random(&rng, plain, in_len, ts_rng_below(&rng, 4u));
            in_len = ref_cobs_encode(plain, in_len, staged);
            if (ts_rng_below(&rng, 4u) == 0u) {
                const size_t at = ts_rng_below(&rng, (uint32_t)in_len);

                staged[at] = rnd_byte(&rng);
            }
        } else {
            fill_random(&rng, staged, in_len, ts_rng_below(&rng, 4u));
        }
        in = exact_alloc(in_len);
        memcpy(in, staged, in_len);
        out_cap = (ts_rng_below(&rng, 3u) == 0u) ? ts_rng_below(&rng, (uint32_t)(in_len + 2u))
                                                 : (in_len + 1u);
        out = guarded_alloc(out_cap);
        ref_ok = ref_cobs_decode(in, in_len, ref_out, &ref_len);

        st = pn_cobs_decode(in, in_len, out, out_cap, &out_len);
        PN_CHECK(guard_intact(out, out_cap));
        if (st == PN_COBS_OK) {
            ok++;
            PN_CHECK(ref_ok);
            PN_CHECK_EQ(out_len, ref_len);
            PN_CHECK(out_len <= out_cap);
            if (ref_ok && (out_len == ref_len) && (out_len <= out_cap)) {
                PN_CHECK_MEM_EQ(out, ref_out, out_len);
            }
        } else if (st == PN_COBS_ERR_MALFORMED) {
            malformed++;
            PN_CHECK(!ref_ok);
        } else {
            overflow++;
            PN_CHECK_EQ(st, PN_COBS_ERR_OVERFLOW);
            /* Only possible if the result (or what precedes the defect)
             * really does not fit. */
            PN_CHECK(out_cap < in_len);
            if (ref_ok) {
                PN_CHECK(ref_len > out_cap);
            }
        }
        free(out);
        free(in);
    }
    /* Every outcome was exercised many times. */
    PN_CHECK(ok > 5000ul);
    PN_CHECK(malformed > 5000ul);
    PN_CHECK(overflow > 500ul);
}

static void test_cobs_encode_random_input(void)
{
    uint8_t ref_enc[PN_COBS_ENCODED_MAX(600u)];
    uint8_t back[PN_COBS_ENCODED_MAX(600u)];
    unsigned long ok = 0ul;
    unsigned long overflow = 0ul;
    unsigned long iter;
    ts_rng_t rng;

    ts_rng_seed(&rng, 0xC0B5E2C0u);
    for (iter = 0ul; iter < 60000ul; iter++) {
        const size_t in_len = (ts_rng_below(&rng, 6u) == 0u) ? ts_rng_below(&rng, 600u)
                                                             : ts_rng_below(&rng, 40u);
        const size_t max_len = PN_COBS_ENCODED_MAX(in_len);
        const size_t out_cap =
            (ts_rng_below(&rng, 3u) == 0u) ? ts_rng_below(&rng, (uint32_t)(max_len + 1u)) : max_len;
        uint8_t *in = exact_alloc(in_len);
        uint8_t *out = guarded_alloc(out_cap);
        size_t out_len = 0xFFFFu;
        size_t back_len = 0u;
        size_t ref_len;
        size_t i;
        pn_cobs_status_t st;

        fill_random(&rng, in, in_len, ts_rng_below(&rng, 4u));
        ref_len = ref_cobs_encode(in, in_len, ref_enc);
        PN_CHECK(ref_len <= max_len); /* the documented bound holds */

        st = pn_cobs_encode(in, in_len, out, out_cap, &out_len);
        PN_CHECK(guard_intact(out, out_cap));
        /* It fails exactly when the canonical encoding does not fit. */
        PN_CHECK((st == PN_COBS_OK) == (ref_len <= out_cap));
        if (st == PN_COBS_OK) {
            bool has_zero = false;

            ok++;
            PN_CHECK_EQ(out_len, ref_len);
            if ((out_len == ref_len) && (out_len <= out_cap)) {
                PN_CHECK_MEM_EQ(out, ref_enc, out_len);
                for (i = 0u; i < out_len; i++) {
                    if (out[i] == 0u) {
                        has_zero = true;
                    }
                }
                PN_CHECK(!has_zero);
                /* The reference decoder gets the original back. */
                PN_CHECK(ref_cobs_decode(out, out_len, back, &back_len));
                PN_CHECK_EQ(back_len, in_len);
                if (back_len == in_len) {
                    PN_CHECK_MEM_EQ(back, in, in_len);
                }
            }
        } else {
            overflow++;
            PN_CHECK_EQ(st, PN_COBS_ERR_OVERFLOW);
        }
        free(out);
        free(in);
    }
    PN_CHECK(ok > 30000ul);
    PN_CHECK(overflow > 1000ul);
}

/* ------------------------------------------------------------------------ */
/* Frame parser                                                              */
/* ------------------------------------------------------------------------ */

/* Fills raw[0..len) with a random candidate frame. Many candidates carry a
 * valid CRC, version and type, so that every check is reached. */
static void random_raw_candidate(ts_rng_t *rng, uint8_t *raw, size_t len)
{
    static const uint8_t types[] = {0x01u, 0x02u, 0x03u, 0x10u, 0x11u, 0x00u, 0x04u, 0x12u, 0x7Fu};
    size_t i;

    for (i = 0u; i < len; i++) {
        /* Small values make the enumerated fields legal fairly often. */
        raw[i] = (ts_rng_below(rng, 3u) == 0u) ? rnd_byte(rng) : (uint8_t)ts_rng_below(rng, 5u);
    }
    if ((len >= 1u) && (ts_rng_below(rng, 5u) != 0u)) {
        raw[0] = 0x01u;
    }
    if ((len >= 2u) && (ts_rng_below(rng, 8u) != 0u)) {
        raw[1] = types[ts_rng_below(rng, (uint32_t)sizeof types)];
    }
    if ((len >= 12u) && (ts_rng_below(rng, 3u) != 0u)) {
        raw[11] = 0u; /* reserved byte of STATUS and EVENT */
    }
    if ((len >= 6u) && (ts_rng_below(rng, 3u) != 0u)) {
        raw[5] = 0u; /* reserved byte of HOST_HEARTBEAT */
    }
    if ((len >= 2u) && (ts_rng_below(rng, 6u) != 0u)) {
        const uint16_t crc = ref_crc(raw, len - 2u);

        raw[len - 2u] = (uint8_t)(crc & 0xFFu);
        raw[len - 1u] = (uint8_t)(crc >> 8);
    }
}

static size_t random_raw_length(ts_rng_t *rng)
{
    static const size_t likely[] = {6u, 8u, 14u, 14u, 14u};

    if (ts_rng_below(rng, 3u) == 0u) {
        return ts_rng_below(rng, 40u);
    }
    return likely[ts_rng_below(rng, (uint32_t)(sizeof likely / sizeof likely[0]))];
}

static void test_frame_parse_random_input(void)
{
    unsigned long seen[PN_REJECT_FIELD + 1];
    unsigned long iter;
    ts_rng_t rng;
    unsigned r;

    memset(seen, 0, sizeof seen);
    ts_rng_seed(&rng, 0xF2A3E001u);
    for (iter = 0ul; iter < 400000ul; iter++) {
        const pn_receiver_t receiver = (ts_rng_below(&rng, 2u) == 0u) ? PN_RECEIVER_HOST
                                                                      : PN_RECEIVER_NODE;
        const size_t len = random_raw_length(&rng);
        uint8_t *raw = exact_alloc(len);
        pn_frame_t sentinel;
        pn_frame_t out;
        pn_reject_t expected;
        pn_reject_t got;

        random_raw_candidate(&rng, raw, len);
        memset(&sentinel, 0x5A, sizeof sentinel);
        out = sentinel;

        expected = ref_classify(raw, len, receiver);
        got = pn_frame_parse(raw, len, receiver, &out);
        PN_CHECK_EQ(got, expected);
        if ((unsigned)got <= (unsigned)PN_REJECT_FIELD) {
            seen[(unsigned)got]++;
        }
        if (got == PN_REJECT_NONE) {
            /* Accepted: building the parsed frame gives the same bytes. */
            uint8_t rebuilt[PN_MAX_RAW_FRAME_SIZE];
            const size_t n = pn_frame_build(&out, rebuilt, sizeof rebuilt);

            PN_CHECK_EQ(n, len);
            if (n == len) {
                PN_CHECK_MEM_EQ(rebuilt, raw, len);
            }
        } else {
            /* Rejected: the output is not touched. */
            PN_CHECK(memcmp(&out, &sentinel, sizeof out) == 0);
        }
        free(raw);
    }
    /* Every result of the parser was reached (overflow and COBS errors
     * belong to the stream receiver, not to the parser). */
    PN_CHECK(seen[PN_REJECT_NONE] > 1000ul);
    for (r = (unsigned)PN_REJECT_TOO_SHORT; r <= (unsigned)PN_REJECT_FIELD; r++) {
        PN_CHECK(seen[r] > 1000ul);
    }
    PN_CHECK_EQ(seen[PN_REJECT_OVERFLOW], 0u);
    PN_CHECK_EQ(seen[PN_REJECT_COBS], 0u);
}

/* ------------------------------------------------------------------------ */
/* Stream receiver                                                           */
/* ------------------------------------------------------------------------ */

/* Reference model of section 3.3 and 5: remembers the bytes since the last
 * delimiter and classifies them when the delimiter arrives. */
typedef struct {
    uint8_t seg[PN_RX_MAX_ENCODED_SIZE];
    size_t seg_len; /* bytes since the last delimiter, however many */
    pn_receiver_t receiver;
} ref_rx_t;

typedef struct {
    pn_rx_result_t result;
    pn_reject_t reason;
    uint8_t raw[PN_RX_MAX_ENCODED_SIZE];
    size_t raw_len;
} ref_out_t;

static void ref_rx_push(ref_rx_t *m, uint8_t byte, ref_out_t *o)
{
    o->result = PN_RX_NONE;
    o->reason = PN_REJECT_NONE;
    o->raw_len = 0u;

    if (byte != 0u) {
        if (m->seg_len < sizeof m->seg) {
            m->seg[m->seg_len] = byte;
        }
        m->seg_len++;
        return;
    }
    if (m->seg_len == 0u) {
        return; /* empty frame: ignored */
    }
    if (m->seg_len > sizeof m->seg) {
        o->result = PN_RX_REJECT;
        o->reason = PN_REJECT_OVERFLOW;
    } else if (!ref_cobs_decode(m->seg, m->seg_len, o->raw, &o->raw_len)) {
        o->result = PN_RX_REJECT;
        o->reason = PN_REJECT_COBS;
    } else {
        o->reason = ref_classify(o->raw, o->raw_len, m->receiver);
        o->result = (o->reason == PN_REJECT_NONE) ? PN_RX_FRAME : PN_RX_REJECT;
    }
    m->seg_len = 0u;
}

typedef struct {
    pn_rx_t rx;
    ref_rx_t model;
    unsigned long frames;
    unsigned long rejects[PN_REJECT_FIELD + 1];
    unsigned long bytes;
} stream_ctx_t;

static void stream_feed(stream_ctx_t *c, const uint8_t *data, size_t len)
{
    size_t i;

    for (i = 0u; i < len; i++) {
        pn_frame_t sentinel;
        pn_frame_t frame;
        pn_reject_t reason = (pn_reject_t)0x55;
        ref_out_t expected;
        pn_rx_result_t got;

        memset(&sentinel, 0x3C, sizeof sentinel);
        frame = sentinel;
        ref_rx_push(&c->model, data[i], &expected);
        got = pn_rx_push(&c->rx, data[i], &frame, &reason);
        c->bytes++;

        PN_CHECK_EQ(got, expected.result);
        PN_CHECK((size_t)c->rx.len <= sizeof c->rx.buf);
        if (got == PN_RX_FRAME) {
            uint8_t rebuilt[PN_MAX_RAW_FRAME_SIZE];
            const size_t n = pn_frame_build(&frame, rebuilt, sizeof rebuilt);

            c->frames++;
            PN_CHECK_EQ(n, expected.raw_len);
            if (n == expected.raw_len) {
                PN_CHECK_MEM_EQ(rebuilt, expected.raw, n);
            }
        } else {
            PN_CHECK(memcmp(&frame, &sentinel, sizeof frame) == 0);
            if (got == PN_RX_REJECT) {
                PN_CHECK_EQ(reason, expected.reason);
                if ((unsigned)reason <= (unsigned)PN_REJECT_FIELD) {
                    c->rejects[(unsigned)reason]++;
                }
            } else {
                PN_CHECK_EQ(reason, 0x55u); /* untouched */
            }
        }
    }
}

/* Appends to buf one random chunk of line traffic; returns its length. */
static size_t random_chunk(ts_rng_t *rng, pn_receiver_t receiver, uint8_t *buf, size_t cap)
{
    uint8_t raw[PN_RX_MAX_DECODED_SIZE];
    pn_frame_t f;
    size_t n = 0u;
    size_t raw_len;
    size_t i;

    switch (ts_rng_below(rng, 20u)) {
    case 0u:
    case 1u:
    case 2u:
    case 3u: /* noise, zeros included */
        n = 1u + ts_rng_below(rng, 20u);
        for (i = 0u; i < n; i++) {
            buf[i] = rnd_byte(rng);
        }
        break;
    case 4u:
    case 5u: /* a lone delimiter */
        buf[0] = 0u;
        n = 1u;
        break;
    case 6u: /* a long run without delimiter */
        n = 20u + ts_rng_below(rng, 280u);
        for (i = 0u; i < n; i++) {
            buf[i] = rnd_nonzero(rng);
        }
        break;
    case 7u:
    case 8u: /* a valid frame with one byte damaged */
        f = random_valid_frame(rng, receiver);
        n = pn_frame_encode_wire(&f, buf, cap);
        if (n > 1u) {
            const size_t at = ts_rng_below(rng, (uint32_t)(n - 1u));

            buf[at] = (uint8_t)(buf[at] ^ rnd_nonzero(rng));
        }
        break;
    case 9u: /* a valid frame cut short (its delimiter is lost too) */
        f = random_valid_frame(rng, receiver);
        n = pn_frame_encode_wire(&f, buf, cap);
        if (n > 1u) {
            n = ts_rng_below(rng, (uint32_t)(n - 1u)) + 1u;
        }
        break;
    case 10u:
    case 11u:
    case 12u:
    case 13u: /* a well-framed candidate with a valid CRC: reaches the
               * version, type, length and field checks */
        raw_len = random_raw_length(rng);
        if (raw_len > sizeof raw) {
            raw_len = sizeof raw;
        }
        random_raw_candidate(rng, raw, raw_len);
        if (pn_cobs_encode(raw, raw_len, buf, cap - 1u, &n) != PN_COBS_OK) {
            n = 0u;
        }
        buf[n] = 0u;
        n++;
        break;
    default: /* a valid frame */
        f = random_valid_frame(rng, receiver);
        n = pn_frame_encode_wire(&f, buf, cap);
        break;
    }
    return n;
}

static void run_stream(pn_receiver_t receiver, uint32_t seed)
{
    static stream_ctx_t ctx;
    uint8_t chunk[512];
    ts_rng_t rng;
    unsigned r;

    memset(&ctx, 0, sizeof ctx);
    pn_rx_init(&ctx.rx, receiver);
    ctx.model.receiver = receiver;
    ts_rng_seed(&rng, seed);

    while (ctx.bytes < 2000000ul) {
        const size_t n = random_chunk(&rng, receiver, chunk, sizeof chunk);

        stream_feed(&ctx, chunk, n);
    }
    /* Every outcome was exercised. */
    PN_CHECK(ctx.frames > 10000ul);
    for (r = (unsigned)PN_REJECT_OVERFLOW; r <= (unsigned)PN_REJECT_FIELD; r++) {
        PN_CHECK(ctx.rejects[r] > 100ul);
    }
}

static void test_rx_random_stream_as_node(void)
{
    run_stream(PN_RECEIVER_NODE, 0x5EED0001u);
}

static void test_rx_random_stream_as_host(void)
{
    run_stream(PN_RECEIVER_HOST, 0x5EED0002u);
}

/* The receiver keeps no state outside its pn_rx_t object: a second receiver
 * that is overwritten with a plain copy of the first at random points of the
 * stream gives the same results from there on. */
static void test_rx_state_is_only_in_the_object(void)
{
    uint8_t chunk[512];
    pn_rx_t a;
    pn_rx_t b;
    ts_rng_t rng;
    unsigned long bytes = 0ul;
    unsigned long frames = 0ul;

    pn_rx_init(&a, PN_RECEIVER_NODE);
    pn_rx_init(&b, PN_RECEIVER_NODE);
    ts_rng_seed(&rng, 0x5EED0003u);
    while (bytes < 200000ul) {
        const size_t n = random_chunk(&rng, PN_RECEIVER_NODE, chunk, sizeof chunk);
        size_t i;

        for (i = 0u; i < n; i++) {
            pn_frame_t fa;
            pn_frame_t fb;
            pn_reject_t ra = PN_REJECT_NONE;
            pn_reject_t rb = PN_REJECT_NONE;
            pn_rx_result_t ga;
            pn_rx_result_t gb;

            memset(&fa, 0, sizeof fa);
            memset(&fb, 0, sizeof fb);
            if (ts_rng_below(&rng, 50u) == 0u) {
                b = a; /* a plain copy carries the whole state */
            }
            ga = pn_rx_push(&a, chunk[i], &fa, &ra);
            gb = pn_rx_push(&b, chunk[i], &fb, &rb);
            PN_CHECK_EQ(ga, gb);
            PN_CHECK_EQ(ra, rb);
            if ((ga == PN_RX_FRAME) && (gb == PN_RX_FRAME)) {
                frames++;
                PN_CHECK_EQ(fa.type, fb.type);
                PN_CHECK_EQ(fa.seq, fb.seq);
            }
            bytes++;
        }
    }
    PN_CHECK(frames > 1000ul);
}

/* ------------------------------------------------------------------------ */
/* Whole node under line noise, bouncing inputs and irregular ticks          */
/* ------------------------------------------------------------------------ */

typedef struct {
    bool have_seq;
    uint16_t last_seq;
    unsigned long seq_breaks;
    unsigned long status_frames;
    unsigned long hello_frames;
    unsigned long stop_asserted_events;
    unsigned long bad_fields;
} node_watch_t;

static void node_watch_frame(const pn_frame_t *frame, void *ctx)
{
    node_watch_t *w = (node_watch_t *)ctx;
    uint8_t inputs = 0u;
    uint8_t flags = 0u;

    if (w->have_seq && ((uint16_t)(frame->seq - w->last_seq) != 1u)) {
        w->seq_breaks++;
    }
    w->have_seq = true;
    w->last_seq = frame->seq;

    if (frame->type == PN_FRAME_STATUS) {
        w->status_frames++;
        inputs = frame->payload.status.inputs;
        flags = frame->payload.status.flags;
        if (frame->payload.status.led_state > PN_LED_STOPPED_OR_FAULT) {
            w->bad_fields++;
        }
    } else if (frame->type == PN_FRAME_EVENT) {
        inputs = frame->payload.event.inputs;
        flags = frame->payload.event.flags;
        if (frame->payload.event.event_code == PN_EVENT_STOP_ASSERTED) {
            w->stop_asserted_events++;
        }
    } else {
        w->hello_frames++;
    }
    if (((inputs & (uint8_t)~PN_INPUT_MASK) != 0u) || ((flags & (uint8_t)~PN_FLAG_MASK) != 0u)) {
        w->bad_fields++;
    }
}

static void test_node_survives_noise_and_bouncing_inputs(void)
{
    static pn_node_t node;
    static ts_link_t link;
    node_watch_t watch;
    uint8_t chunk[64];
    ts_rng_t rng;
    const pn_node_stats_t *st;
    bool clutch = false;
    bool aux = false;
    bool loop_closed = true;
    bool heard_host = false;
    uint32_t last_heartbeat_ms = 0u;
    uint32_t valid_sent = 0u;
    unsigned long host_timeout_ticks = 0ul;
    unsigned long stop_open_ticks = 0ul;
    unsigned long hellos_requested = 0ul;
    unsigned long same_ms_ticks = 0ul;
    unsigned long stop_releases = 0ul;
    uint32_t last_open_ms;
    unsigned long tick;

    memset(&watch, 0, sizeof watch);
    ts_rng_seed(&rng, 0x0D15EA5Eu);
    pn_hal_sim_reset();
    /* Start close to the wrap of the millisecond counter, to cross it. */
    pn_hal_sim_set_time(0xFFFFFFFFu - 60000u);
    ts_link_init(&link, node_watch_frame, &watch);
    ts_boot(&node, &link);
    st = pn_node_stats(&node);
    /* The stop starts asserted: as if the loop had been open until now. */
    last_open_ms = pn_hal_sim_time();

    for (tick = 0ul; tick < 400000ul; tick++) {
        uint8_t inputs_before;
        unsigned long stop_events_before;
        bool heartbeat_now = false;
        bool expect_timeout;
        uint32_t now;
        size_t n;
        size_t i;

        /* The host disappears for a while now and then (nothing on the line
         * for 700 ms), so that host_timeout comes and goes. */
        if ((tick % 5000ul) == 0ul) {
            unsigned long quiet;

            for (quiet = 0ul; quiet < 700ul; quiet++) {
                if (ts_rng_below(&rng, 60u) == 0u) {
                    clutch = !clutch;
                    pn_hal_sim_set_clutch(clutch);
                }
                pn_hal_sim_advance(1u);
                pn_node_tick(&node);
                ts_link_drain(&link);
            }
            PN_CHECK_EQ(pn_node_flags(&node) & PN_FLAG_HOST_TIMEOUT, PN_FLAG_HOST_TIMEOUT);
        }
        inputs_before = pn_node_inputs(&node);
        stop_events_before = watch.stop_asserted_events;

        /* Line traffic: at most 40 bytes per tick, below what one tick
         * processes, so that nothing stays pending. */
        switch (ts_rng_below(&rng, 12u)) {
        case 0u:
        case 1u: /* noise */
            n = 1u + ts_rng_below(&rng, 38u);
            for (i = 0u; i < n; i++) {
                chunk[i] = rnd_byte(&rng);
            }
            ts_host_send_bytes(chunk, n);
            break;
        case 2u: /* a damaged frame between delimiters */
        {
            pn_frame_t f = random_valid_frame(&rng, PN_RECEIVER_NODE);
            uint8_t original;
            size_t at;

            chunk[0] = 0u;
            n = pn_frame_encode_wire(&f, &chunk[1], sizeof chunk - 1u);
            at = 1u + ts_rng_below(&rng, (uint32_t)(n - 1u));
            original = chunk[at];
            chunk[at] = (uint8_t)(original ^ rnd_nonzero(&rng));
            if (chunk[at] == 0u) {
                /* Keep it one frame, and still different from the original
                 * (which is not 0: it is a COBS-encoded byte). */
                chunk[at] = (original == 0xFFu) ? (uint8_t)0xFEu : (uint8_t)(original + 1u);
            }
            ts_host_send_bytes(chunk, n + 1u);
            break;
        }
        case 3u: /* a valid frame, after a delimiter that ends any noise */
        {
            pn_frame_t f = random_valid_frame(&rng, PN_RECEIVER_NODE);

            chunk[0] = 0u;
            n = pn_frame_encode_wire(&f, &chunk[1], sizeof chunk - 1u);
            ts_host_send_bytes(chunk, n + 1u);
            valid_sent++;
            if (f.type == PN_FRAME_HOST_HEARTBEAT) {
                heartbeat_now = true;
            } else {
                hellos_requested++;
            }
            break;
        }
        default: /* silence */
            break;
        }

        /* Inputs: bouncing pedals, an occasional stop. */
        if (ts_rng_below(&rng, 7u) == 0u) {
            clutch = !clutch;
            pn_hal_sim_set_clutch(clutch);
        }
        if (ts_rng_below(&rng, 11u) == 0u) {
            aux = !aux;
            pn_hal_sim_set_aux(aux);
        }
        if (ts_rng_below(&rng, loop_closed ? 400u : 40u) == 0u) {
            loop_closed = !loop_closed;
            pn_hal_sim_set_stop_loop_closed(loop_closed);
        }

        /* Irregular loop: 1 ms most of the time, sometimes 2 or 3, and now
         * and then a second tick within the same millisecond. */
        if (ts_rng_below(&rng, 16u) == 0u) {
            same_ms_ticks++;
        } else {
            pn_hal_sim_advance((ts_rng_below(&rng, 10u) == 0u) ? (2u + ts_rng_below(&rng, 2u))
                                                               : 1u);
        }
        now = pn_hal_sim_time();
        pn_node_tick(&node);
        ts_link_drain(&link);

        /* Nothing left unread, nothing out of range. */
        PN_CHECK_EQ(pn_hal_sim_rx_pending(), 0u);
        PN_CHECK((pn_node_inputs(&node) & (uint8_t)~PN_INPUT_MASK) == 0u);
        PN_CHECK((pn_node_flags(&node) & (uint8_t)~PN_FLAG_MASK) == 0u);
        PN_CHECK(pn_node_led_state(&node) <= PN_LED_STOPPED_OR_FAULT);
        PN_CHECK((size_t)node.rx.len <= sizeof node.rx.buf);
        PN_CHECK(node.tx_count <= PN_TX_QUEUE_SIZE);

        /* Fail-safe: an open stop loop is reported in the same tick, with
         * its EVENT, whatever else is going on. */
        if (!loop_closed) {
            stop_open_ticks++;
            PN_CHECK((pn_node_inputs(&node) & PN_INPUT_STOP_ASSERTED) != 0u);
            PN_CHECK_EQ(pn_node_led_state(&node), PN_LED_STOPPED_OR_FAULT);
            if ((inputs_before & PN_INPUT_STOP_ASSERTED) == 0u) {
                PN_CHECK_EQ(watch.stop_asserted_events, stop_events_before + 1ul);
            }
            last_open_ms = now;
        }
        /* Fail-safe in time: the stop is never released with less than 50 ms
         * of closed loop behind it, however the ticks are spaced. */
        if (((inputs_before & PN_INPUT_STOP_ASSERTED) != 0u) &&
            ((pn_node_inputs(&node) & PN_INPUT_STOP_ASSERTED) == 0u)) {
            stop_releases++;
            PN_CHECK((uint32_t)(now - last_open_ms) >= PN_STOP_RELEASE_SAMPLES);
        }

        /* host_timeout follows the model exactly. */
        if (heartbeat_now) {
            heard_host = true;
            last_heartbeat_ms = now;
        }
        expect_timeout = !heard_host || ((uint32_t)(now - last_heartbeat_ms) >= 500u);
        PN_CHECK(((pn_node_flags(&node) & PN_FLAG_HOST_TIMEOUT) != 0u) == expect_timeout);
        if (expect_timeout) {
            host_timeout_ticks++;
            heard_host = false; /* latched until the next valid heartbeat */
        }
    }

    /* The node kept working: every byte it sent was a valid frame, in
     * sequence, and STATUS never missed a slot (no tick was 20 ms late). */
    PN_CHECK_EQ(link.errors, 0u);
    PN_CHECK_EQ(watch.seq_breaks, 0u);
    PN_CHECK_EQ(watch.bad_fields, 0u);
    PN_CHECK_EQ(st->tx_frames_dropped, 0u);
    PN_CHECK_EQ(st->tx_frames_stale, 0u);
    PN_CHECK_EQ(watch.status_frames,
                (unsigned long)((uint32_t)(pn_hal_sim_time() - (0xFFFFFFFFu - 60000u)) /
                                PN_STATUS_PERIOD_MS));
    /* It accepted exactly the valid frames and counted the rest. */
    PN_CHECK_EQ(st->rx_frames, valid_sent);
    /* One HELLO at start-up and one for every valid HELLO_REQ. */
    PN_CHECK_EQ(watch.hello_frames, 1ul + hellos_requested);
    PN_CHECK(st->rx_rejects.cobs_errors > 100u);
    PN_CHECK(st->rx_rejects.crc_errors > 100u);
    PN_CHECK(st->rx_rejects.length_errors > 100u);
    /* And the scenario did cover what it claims. */
    PN_CHECK(pn_hal_sim_time() < 0x80000000u); /* the counter wrapped */
    PN_CHECK(valid_sent > 10000u);
    PN_CHECK(hellos_requested > 1000ul);
    PN_CHECK(stop_open_ticks > 10000ul);
    PN_CHECK(watch.stop_asserted_events > 100ul);
    PN_CHECK(stop_releases > 100ul);
    PN_CHECK(same_ms_ticks > 10000ul);
    PN_CHECK(host_timeout_ticks > 1000ul);
}

int main(void)
{
    PN_RUN(test_cobs_decode_random_input);
    PN_RUN(test_cobs_encode_random_input);
    PN_RUN(test_frame_parse_random_input);
    PN_RUN(test_rx_random_stream_as_node);
    PN_RUN(test_rx_random_stream_as_host);
    PN_RUN(test_rx_state_is_only_in_the_object);
    PN_RUN(test_node_survives_noise_and_bouncing_inputs);
    return pn_test_finish();
}
