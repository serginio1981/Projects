#include <stdio.h>
#include <string.h>

#include "pn_cobs.h"
#include "pn_crc16.h"
#include "pn_hal_sim.h"
#include "pn_node.h"
#include "pn_protocol.h"
#include "pn_test.h"
#include "test_support.h"

/* Generated at build time from contracts/vectors/ (see CMakeLists.txt). */
#include "pn_shared_vectors.h"

/*
 * Checks the firmware against the shared vectors of the contracts: the same
 * files are used by the host side, so both ends are tested against one
 * source. The tests of the firmware itself (test_crc16, test_cobs,
 * test_protocol, ...) do not depend on these files.
 */

#define SV_BUFFER_SIZE 4096u

static uint8_t g_buf_a[SV_BUFFER_SIZE];
static uint8_t g_buf_b[SV_BUFFER_SIZE];

static void say_vector(const char *group, const char *name)
{
    printf("  %s: %s\n", group, name);
}

static pn_reject_t to_reject(sv_reject_t r)
{
    switch (r) {
    case SV_REJECT_OVERFLOW:
        return PN_REJECT_OVERFLOW;
    case SV_REJECT_COBS_ERROR:
        return PN_REJECT_COBS;
    case SV_REJECT_TOO_SHORT:
        return PN_REJECT_TOO_SHORT;
    case SV_REJECT_CRC_MISMATCH:
        return PN_REJECT_CRC;
    case SV_REJECT_UNKNOWN_VERSION:
        return PN_REJECT_VERSION;
    case SV_REJECT_UNKNOWN_TYPE:
        return PN_REJECT_TYPE;
    case SV_REJECT_BAD_LENGTH:
        return PN_REJECT_LENGTH;
    case SV_REJECT_INVALID_FIELD:
        return PN_REJECT_FIELD;
    default:
        return PN_REJECT_NONE;
    }
}

static uint32_t counter_value(const pn_reject_counters_t *c, sv_counter_t which)
{
    switch (which) {
    case SV_COUNTER_COBS_ERRORS:
        return c->cobs_errors;
    case SV_COUNTER_LENGTH_ERRORS:
        return c->length_errors;
    case SV_COUNTER_CRC_ERRORS:
        return c->crc_errors;
    case SV_COUNTER_VERSION_ERRORS:
        return c->version_errors;
    case SV_COUNTER_TYPE_ERRORS:
        return c->type_errors;
    case SV_COUNTER_FIELD_ERRORS:
        return c->field_errors;
    default:
        return 0xFFFFFFFFu;
    }
}

static uint32_t counter_total(const pn_reject_counters_t *c)
{
    return c->cobs_errors + c->length_errors + c->crc_errors + c->version_errors +
           c->type_errors + c->field_errors;
}

static pn_receiver_t to_receiver(sv_receiver_t r)
{
    return (r == SV_RECEIVER_NODE) ? PN_RECEIVER_NODE : PN_RECEIVER_HOST;
}

/* ------------------------------------------------------------------------ */
/* CRC-16/CCITT-FALSE                                                        */
/* ------------------------------------------------------------------------ */

static void test_crc_vectors(void)
{
    size_t i;

    PN_CHECK(SV_CRC_COUNT > 0u);
    PN_CHECK_EQ(SV_CRC_POLY, PN_CRC16_POLY);
    PN_CHECK_EQ(SV_CRC_INIT, PN_CRC16_INIT);
    PN_CHECK_EQ(SV_CRC_XOROUT, 0u);
    PN_CHECK_EQ(pn_crc16((const uint8_t *)sv_crc_check_input, strlen(sv_crc_check_input)),
                SV_CRC_CHECK);

    for (i = 0u; i < SV_CRC_COUNT; i++) {
        const sv_crc_t *v = &sv_crc[i];
        const uint16_t crc = pn_crc16(v->input, v->input_len);
        const size_t half = v->input_len / 2u;

        say_vector("crc", v->name);
        PN_CHECK_EQ(crc, v->crc);
        /* On the wire the CRC is stored low byte first. */
        PN_CHECK_EQ(v->crc_le[0], crc & 0xFFu);
        PN_CHECK_EQ(v->crc_le[1], crc >> 8);
        /* Same result when the data arrives in two pieces. */
        PN_CHECK_EQ(pn_crc16_update(pn_crc16_update((uint16_t)PN_CRC16_INIT, v->input, half),
                                    v->input + half, v->input_len - half),
                    v->crc);
    }
}

/* ------------------------------------------------------------------------ */
/* COBS                                                                      */
/* ------------------------------------------------------------------------ */

static void test_cobs_vectors(void)
{
    size_t i;

    PN_CHECK(SV_COBS_COUNT > 0u);
    for (i = 0u; i < SV_COBS_COUNT; i++) {
        const sv_cobs_t *v = &sv_cobs[i];
        size_t n = 0u;

        say_vector("cobs", v->name);
        PN_CHECK(v->encoded_len <= SV_BUFFER_SIZE);
        PN_CHECK(v->decoded_len <= SV_BUFFER_SIZE);
        if ((v->encoded_len > SV_BUFFER_SIZE) || (v->decoded_len > SV_BUFFER_SIZE)) {
            continue;
        }
        /* The encoder produces exactly the canonical encoding... */
        PN_CHECK_EQ(pn_cobs_encode(v->decoded, v->decoded_len, g_buf_a, SV_BUFFER_SIZE, &n),
                    PN_COBS_OK);
        PN_CHECK_EQ(n, v->encoded_len);
        if (n == v->encoded_len) {
            PN_CHECK_MEM_EQ(g_buf_a, v->encoded, n);
        }
        PN_CHECK(v->encoded_len <= PN_COBS_ENCODED_MAX(v->decoded_len));
        /* ...in a buffer of exactly that size, and never in a smaller one. */
        n = 0u;
        PN_CHECK_EQ(pn_cobs_encode(v->decoded, v->decoded_len, g_buf_a, v->encoded_len, &n),
                    PN_COBS_OK);
        PN_CHECK_EQ(pn_cobs_encode(v->decoded, v->decoded_len, g_buf_a, v->encoded_len - 1u, &n),
                    PN_COBS_ERR_OVERFLOW);
        /* The decoder gives the original bytes back. */
        n = 0u;
        PN_CHECK_EQ(pn_cobs_decode(v->encoded, v->encoded_len, g_buf_b, SV_BUFFER_SIZE, &n),
                    PN_COBS_OK);
        PN_CHECK_EQ(n, v->decoded_len);
        if ((n == v->decoded_len) && (n > 0u)) {
            PN_CHECK_MEM_EQ(g_buf_b, v->decoded, n);
        }
        /* The framed form is the encoding plus the 0x00 delimiter, and the
         * encoding itself holds no 0x00. */
        PN_CHECK_EQ(v->framed_len, v->encoded_len + 1u);
        if (v->framed_len == v->encoded_len + 1u) {
            PN_CHECK_MEM_EQ(v->framed, v->encoded, v->encoded_len);
            PN_CHECK_EQ(v->framed[v->encoded_len], PN_FRAME_DELIMITER);
        }
        PN_CHECK(memchr(v->encoded, 0, v->encoded_len) == NULL);
    }

    PN_CHECK(SV_COBS_ALSO_ACCEPTS_COUNT > 0u);
    for (i = 0u; i < SV_COBS_ALSO_ACCEPTS_COUNT; i++) {
        const sv_cobs_t *v = &sv_cobs_also_accepts[i];
        size_t n = 0u;

        say_vector("cobs decode_also_accepts", v->name);
        PN_CHECK(v->encoded_len <= SV_BUFFER_SIZE);
        if (v->encoded_len > SV_BUFFER_SIZE) {
            continue;
        }
        /* Accepted by the decoder... */
        PN_CHECK_EQ(pn_cobs_decode(v->encoded, v->encoded_len, g_buf_b, SV_BUFFER_SIZE, &n),
                    PN_COBS_OK);
        PN_CHECK_EQ(n, v->decoded_len);
        if ((n == v->decoded_len) && (n > 0u)) {
            PN_CHECK_MEM_EQ(g_buf_b, v->decoded, n);
        }
        /* ...but never produced by the encoder. */
        n = 0u;
        PN_CHECK_EQ(pn_cobs_encode(v->decoded, v->decoded_len, g_buf_a, SV_BUFFER_SIZE, &n),
                    PN_COBS_OK);
        PN_CHECK((n != v->encoded_len) || (memcmp(g_buf_a, v->encoded, n) != 0));
    }

    PN_CHECK(SV_COBS_ERRORS_COUNT > 0u);
    for (i = 0u; i < SV_COBS_ERRORS_COUNT; i++) {
        const sv_cobs_error_t *v = &sv_cobs_errors[i];
        size_t n = 12345u;

        say_vector("cobs decode_errors", v->name);
        /* The firmware reports one "malformed" status for the three kinds
         * of error that the vectors name. */
        PN_CHECK((v->error == SV_COBS_ERROR_EMPTY) || (v->error == SV_COBS_ERROR_ZERO_IN_DATA) ||
                 (v->error == SV_COBS_ERROR_TRUNCATED_BLOCK));
        PN_CHECK_EQ(pn_cobs_decode(v->encoded, v->encoded_len, g_buf_b, SV_BUFFER_SIZE, &n),
                    PN_COBS_ERR_MALFORMED);
        PN_CHECK_EQ(n, 12345u);
    }
}

/* ------------------------------------------------------------------------ */
/* Protocol constants                                                        */
/* ------------------------------------------------------------------------ */

static void test_protocol_constants(void)
{
    size_t i;

    PN_CHECK_EQ(SV_PEDAL_PROTO_VERSION, PN_PROTO_VERSION);
    PN_CHECK_EQ(SV_PEDAL_MAX_ENCODED_FRAME, PN_RX_MAX_ENCODED_SIZE);

    PN_CHECK_EQ(SV_FRAME_TYPE_COUNT, 5u);
    for (i = 0u; i < SV_FRAME_TYPE_COUNT; i++) {
        const sv_frame_type_t *t = &sv_frame_types[i];
        size_t payload = 999u;
        unsigned expected_code = 0xFFFFu;

        say_vector("frame type", t->name);
        if (strcmp(t->name, "STATUS") == 0) {
            expected_code = PN_FRAME_STATUS;
        } else if (strcmp(t->name, "EVENT") == 0) {
            expected_code = PN_FRAME_EVENT;
        } else if (strcmp(t->name, "HELLO") == 0) {
            expected_code = PN_FRAME_HELLO;
        } else if (strcmp(t->name, "HOST_HEARTBEAT") == 0) {
            expected_code = PN_FRAME_HOST_HEARTBEAT;
        } else if (strcmp(t->name, "HELLO_REQ") == 0) {
            expected_code = PN_FRAME_HELLO_REQ;
        }
        PN_CHECK_EQ(t->code, expected_code);
        PN_CHECK(pn_frame_payload_size((uint8_t)t->code, &payload));
        PN_CHECK_EQ(payload, t->payload_length);
        PN_CHECK_EQ(t->raw_length, PN_HEADER_SIZE + t->payload_length + PN_CRC_SIZE);
    }

    /* The checks run in the order of the contract: pn_reject_t numbers its
     * values in the order in which the firmware applies them. */
    PN_CHECK_EQ(SV_CHECK_ORDER_COUNT, 8u);
    for (i = 0u; i < SV_CHECK_ORDER_COUNT; i++) {
        PN_CHECK_EQ(to_reject(sv_check_order[i]), i + 1u);
    }

    PN_CHECK_EQ(SV_REJECT_COUNTER_COUNT, 8u);
    for (i = 0u; i < SV_REJECT_COUNTER_COUNT; i++) {
        pn_reject_counters_t c;

        memset(&c, 0, sizeof c);
        pn_reject_count(&c, to_reject(sv_reject_counters[i].reject));
        PN_CHECK_EQ(counter_value(&c, sv_reject_counters[i].counter), 1u);
        PN_CHECK_EQ(counter_total(&c), 1u);
    }
}

/* ------------------------------------------------------------------------ */
/* Valid frames                                                              */
/* ------------------------------------------------------------------------ */

static void frame_from_vector(const sv_valid_t *v, pn_frame_t *f)
{
    memset(f, 0, sizeof *f);
    f->type = (uint8_t)v->frame_type;
    f->seq = (uint16_t)v->seq;
    switch (v->frame_type) {
    case PN_FRAME_STATUS:
        f->payload.status.uptime_ms = v->uptime_ms;
        f->payload.status.inputs = v->inputs;
        f->payload.status.flags = v->flags;
        f->payload.status.led_state = v->led_state;
        break;
    case PN_FRAME_EVENT:
        f->payload.event.uptime_ms = v->uptime_ms;
        f->payload.event.event_code = v->event_code;
        f->payload.event.inputs = v->inputs;
        f->payload.event.flags = v->flags;
        break;
    case PN_FRAME_HELLO:
        f->payload.hello.fw_major = v->fw_major;
        f->payload.hello.fw_minor = v->fw_minor;
        f->payload.hello.fw_patch = v->fw_patch;
        f->payload.hello.hw_rev = v->hw_rev;
        f->payload.hello.device_serial = v->device_serial;
        break;
    case PN_FRAME_HOST_HEARTBEAT:
        f->payload.host_heartbeat.host_state = v->host_state;
        break;
    default: /* HELLO_REQ: no payload */
        break;
    }
}

static void check_bit(int expected, unsigned value, unsigned mask)
{
    if (expected >= 0) {
        PN_CHECK_EQ((value & mask) != 0u, (unsigned)expected);
    }
}

static void test_valid_frames(void)
{
    size_t i;

    PN_CHECK(SV_VALID_COUNT > 0u);
    for (i = 0u; i < SV_VALID_COUNT; i++) {
        const sv_valid_t *v = &sv_valid[i];
        const pn_receiver_t receiver =
            (v->direction == SV_HOST_TO_NODE) ? PN_RECEIVER_NODE : PN_RECEIVER_HOST;
        const pn_receiver_t other =
            (v->direction == SV_HOST_TO_NODE) ? PN_RECEIVER_HOST : PN_RECEIVER_NODE;
        uint8_t raw[PN_MAX_RAW_FRAME_SIZE];
        uint8_t wire[PN_MAX_WIRE_FRAME_SIZE];
        pn_frame_t built;
        pn_frame_t parsed;
        pn_frame_t from_rx;
        pn_rx_t rx;
        size_t n;
        size_t k;
        unsigned frames = 0u;
        unsigned rejects = 0u;

        say_vector("valid", v->name);
        frame_from_vector(v, &built);
        PN_CHECK_EQ(v->reserved, 0u);

        /* The firmware serializes the fields to exactly these bytes. */
        n = pn_frame_build(&built, raw, sizeof raw);
        PN_CHECK_EQ(n, v->raw_len);
        if (n == v->raw_len) {
            PN_CHECK_MEM_EQ(raw, v->raw, n);
        }
        n = pn_frame_encode_wire(&built, wire, sizeof wire);
        PN_CHECK_EQ(n, v->wire_len);
        if (n == v->wire_len) {
            PN_CHECK_MEM_EQ(wire, v->wire, n);
        }

        /* Layout of the raw frame as the vector describes it. */
        PN_CHECK(v->raw_len >= PN_MIN_RAW_FRAME_SIZE);
        if (v->raw_len >= PN_MIN_RAW_FRAME_SIZE) {
            PN_CHECK_EQ(v->payload_len, v->raw_len - PN_MIN_RAW_FRAME_SIZE);
            if ((v->payload_len == v->raw_len - PN_MIN_RAW_FRAME_SIZE) && (v->payload_len > 0u)) {
                PN_CHECK_MEM_EQ(v->raw + PN_HEADER_SIZE, v->payload, v->payload_len);
            }
            PN_CHECK_EQ(pn_crc16(v->raw, v->raw_len - PN_CRC_SIZE), v->crc);
            PN_CHECK_EQ(v->raw[v->raw_len - 2u], v->crc & 0xFFu);
            PN_CHECK_EQ(v->raw[v->raw_len - 1u], v->crc >> 8);
        }

        /* The parser of the addressed end accepts the frame and reads the
         * same fields back; the other end does not accept it. */
        memset(&parsed, 0xA5, sizeof parsed);
        PN_CHECK_EQ(pn_frame_parse(v->raw, v->raw_len, receiver, &parsed), PN_REJECT_NONE);
        n = pn_frame_build(&parsed, raw, sizeof raw);
        PN_CHECK_EQ(n, v->raw_len);
        if (n == v->raw_len) {
            PN_CHECK_MEM_EQ(raw, v->raw, n);
        }
        PN_CHECK_EQ(parsed.type, v->frame_type);
        PN_CHECK_EQ(parsed.seq, v->seq);
        switch (v->frame_type) {
        case PN_FRAME_STATUS:
            PN_CHECK_EQ(parsed.payload.status.uptime_ms, v->uptime_ms);
            PN_CHECK_EQ(parsed.payload.status.inputs, v->inputs);
            PN_CHECK_EQ(parsed.payload.status.flags, v->flags);
            PN_CHECK_EQ(parsed.payload.status.led_state, v->led_state);
            break;
        case PN_FRAME_EVENT:
            PN_CHECK_EQ(parsed.payload.event.uptime_ms, v->uptime_ms);
            PN_CHECK_EQ(parsed.payload.event.event_code, v->event_code);
            PN_CHECK_EQ(parsed.payload.event.inputs, v->inputs);
            PN_CHECK_EQ(parsed.payload.event.flags, v->flags);
            break;
        case PN_FRAME_HELLO:
            PN_CHECK_EQ(parsed.payload.hello.fw_major, v->fw_major);
            PN_CHECK_EQ(parsed.payload.hello.fw_minor, v->fw_minor);
            PN_CHECK_EQ(parsed.payload.hello.fw_patch, v->fw_patch);
            PN_CHECK_EQ(parsed.payload.hello.hw_rev, v->hw_rev);
            PN_CHECK_EQ(parsed.payload.hello.device_serial, v->device_serial);
            break;
        case PN_FRAME_HOST_HEARTBEAT:
            PN_CHECK_EQ(parsed.payload.host_heartbeat.host_state, v->host_state);
            break;
        default:
            PN_CHECK_EQ(v->frame_type, PN_FRAME_HELLO_REQ);
            break;
        }
        PN_CHECK_EQ(pn_frame_parse(v->raw, v->raw_len, other, &parsed), PN_REJECT_TYPE);

        /* Meaning of the bits of `inputs` and `flags`. */
        check_bit(v->clutch_pressed, v->inputs, PN_INPUT_CLUTCH_PRESSED);
        check_bit(v->stop_asserted, v->inputs, PN_INPUT_STOP_ASSERTED);
        check_bit(v->aux_pressed, v->inputs, PN_INPUT_AUX_PRESSED);
        check_bit(v->watchdog_reset, v->flags, PN_FLAG_WATCHDOG_RESET);
        check_bit(v->host_timeout, v->flags, PN_FLAG_HOST_TIMEOUT);

        /* The stream receiver delivers it at the delimiter. */
        pn_rx_init(&rx, receiver);
        for (k = 0u; k < v->wire_len; k++) {
            pn_reject_t reason = PN_REJECT_NONE;
            const pn_rx_result_t r = pn_rx_push(&rx, v->wire[k], &from_rx, &reason);

            if (r == PN_RX_FRAME) {
                frames++;
                PN_CHECK_EQ(k, v->wire_len - 1u);
            } else if (r == PN_RX_REJECT) {
                rejects++;
            }
        }
        PN_CHECK_EQ(frames, 1u);
        PN_CHECK_EQ(rejects, 0u);
        if (frames == 1u) {
            n = pn_frame_build(&from_rx, raw, sizeof raw);
            PN_CHECK_EQ(n, v->raw_len);
            if (n == v->raw_len) {
                PN_CHECK_MEM_EQ(raw, v->raw, n);
            }
        }
    }
}

/* ------------------------------------------------------------------------ */
/* Invalid frames                                                            */
/* ------------------------------------------------------------------------ */

static void test_invalid_frames(void)
{
    size_t i;

    PN_CHECK(SV_INVALID_COUNT > 0u);
    for (i = 0u; i < SV_INVALID_COUNT; i++) {
        const sv_invalid_t *v = &sv_invalid[i];
        const pn_receiver_t receiver = to_receiver(v->receiver);
        const pn_reject_t expected = to_reject(v->expected_reject);
        pn_reject_counters_t counters;
        pn_frame_t frame;
        pn_rx_t rx;
        size_t k;
        unsigned frames = 0u;
        unsigned rejects = 0u;

        say_vector("invalid", v->name);
        memset(&counters, 0, sizeof counters);
        pn_rx_init(&rx, receiver);
        for (k = 0u; k < v->wire_len; k++) {
            pn_reject_t reason = PN_REJECT_NONE;
            const pn_rx_result_t r = pn_rx_push(&rx, v->wire[k], &frame, &reason);

            if (r == PN_RX_FRAME) {
                frames++;
            } else if (r == PN_RX_REJECT) {
                rejects++;
                PN_CHECK_EQ(reason, expected);
                PN_CHECK_EQ(k, v->wire_len - 1u);
                pn_reject_count(&counters, reason);
            }
        }
        /* Exactly one reject, with the expected reason, counted where the
         * contract says. */
        PN_CHECK_EQ(frames, 0u);
        PN_CHECK_EQ(rejects, 1u);
        PN_CHECK_EQ(counter_value(&counters, v->counter), 1u);
        PN_CHECK_EQ(counter_total(&counters), 1u);

        /* The raw-frame parser agrees when the vector gives decoded bytes. */
        if ((v->has_decoded != 0) && (expected != PN_REJECT_OVERFLOW) &&
            (expected != PN_REJECT_COBS)) {
            PN_CHECK(v->decoded_len <= PN_RX_MAX_DECODED_SIZE);
            PN_CHECK_EQ(pn_frame_parse(v->decoded, v->decoded_len, receiver, &frame), expected);
        }

        /* Frames addressed to the node: the node itself discards them,
         * counts them, and does not take them as a heartbeat or a request. */
        if (receiver == PN_RECEIVER_NODE) {
            static pn_node_t node;
            ts_link_t link;
            const pn_node_stats_t *st;

            pn_hal_sim_reset();
            ts_link_init(&link, NULL, NULL);
            ts_boot(&node, &link);
            ts_run(&node, &link, 100u);
            ts_link_clear(&link);
            ts_host_send_bytes(v->wire, v->wire_len);
            ts_run(&node, &link, 5u);
            st = pn_node_stats(&node);
            PN_CHECK_EQ(st->rx_frames, 0u);
            PN_CHECK_EQ(counter_value(&st->rx_rejects, v->counter), 1u);
            PN_CHECK_EQ(counter_total(&st->rx_rejects), 1u);
            PN_CHECK_EQ(ts_count(&link, (uint8_t)PN_FRAME_HELLO), 0u);
            PN_CHECK_EQ(pn_node_flags(&node), PN_FLAG_HOST_TIMEOUT);
            PN_CHECK_EQ(link.errors, 0u);
        }
    }
}

/* ------------------------------------------------------------------------ */
/* Byte streams                                                              */
/* ------------------------------------------------------------------------ */

#define SV_MAX_STREAM_RESULTS 64u

static void test_streams(void)
{
    size_t i;

    PN_CHECK(SV_STREAM_COUNT > 0u);
    for (i = 0u; i < SV_STREAM_COUNT; i++) {
        const sv_stream_t *s = &sv_streams[i];
        const pn_receiver_t receiver = to_receiver(s->receiver);
        pn_rx_t rx;
        size_t k;
        size_t results = 0u;
        unsigned expected_frames = 0u;
        unsigned expected_rejects = 0u;

        say_vector("stream", s->name);
        PN_CHECK(s->expected_count <= SV_MAX_STREAM_RESULTS);
        pn_rx_init(&rx, receiver);
        for (k = 0u; k < s->bytes_len; k++) {
            pn_frame_t frame;
            pn_reject_t reason = PN_REJECT_NONE;
            const pn_rx_result_t r = pn_rx_push(&rx, s->bytes[k], &frame, &reason);

            if (r == PN_RX_NONE) {
                continue;
            }
            if (results < s->expected_count) {
                const sv_stream_result_t *e = &s->expected[results];

                if (e->is_frame != 0) {
                    PN_CHECK_EQ(r, PN_RX_FRAME);
                    PN_CHECK(e->valid_index < SV_VALID_COUNT);
                    if ((r == PN_RX_FRAME) && (e->valid_index < SV_VALID_COUNT)) {
                        const sv_valid_t *v = &sv_valid[e->valid_index];
                        uint8_t raw[PN_MAX_RAW_FRAME_SIZE];
                        const size_t n = pn_frame_build(&frame, raw, sizeof raw);

                        PN_CHECK_EQ(n, v->raw_len);
                        if (n == v->raw_len) {
                            PN_CHECK_MEM_EQ(raw, v->raw, n);
                        }
                    }
                } else {
                    PN_CHECK_EQ(r, PN_RX_REJECT);
                    if (r == PN_RX_REJECT) {
                        PN_CHECK_EQ(reason, to_reject(e->reject));
                    }
                }
            }
            results++;
        }
        PN_CHECK_EQ(results, s->expected_count);

        for (k = 0u; k < s->expected_count; k++) {
            if (s->expected[k].is_frame != 0) {
                expected_frames++;
            } else {
                expected_rejects++;
            }
        }

        /* Streams addressed to the node: the node accepts and discards the
         * same number of frames. */
        if (receiver == PN_RECEIVER_NODE) {
            static pn_node_t node;
            ts_link_t link;

            pn_hal_sim_reset();
            ts_link_init(&link, NULL, NULL);
            ts_boot(&node, &link);
            ts_host_send_bytes(s->bytes, s->bytes_len);
            ts_run(&node, &link, 10u);
            PN_CHECK_EQ(pn_hal_sim_rx_pending(), 0u);
            PN_CHECK_EQ(pn_node_stats(&node)->rx_frames, expected_frames);
            PN_CHECK_EQ(counter_total(&pn_node_stats(&node)->rx_rejects), expected_rejects);
            PN_CHECK_EQ(link.errors, 0u);
        }
    }
}

/* ------------------------------------------------------------------------ */
/* Start-up of the node against the vectors                                  */
/* ------------------------------------------------------------------------ */

static const sv_valid_t *find_valid(const char *name)
{
    size_t i;

    for (i = 0u; i < SV_VALID_COUNT; i++) {
        if (strcmp(sv_valid[i].name, name) == 0) {
            return &sv_valid[i];
        }
    }
    return NULL;
}

/*
 * If the vectors hold the start-up frames of a node with this firmware
 * version, the bytes the node sends at start-up are compared with them one
 * by one. The vectors are looked up by name; when they are not there (or
 * describe another firmware version) the comparison is not possible and the
 * test says so instead of passing silently.
 */
static void test_node_startup_bytes(void)
{
    const sv_valid_t *hello = find_valid("hello_fw_0_1_0");
    const sv_valid_t *boot = find_valid("event_boot");
    static pn_node_t node;
    uint8_t tx[64];
    size_t n;

    if ((hello == NULL) || (boot == NULL) || (hello->fw_major != PN_FW_VERSION_MAJOR) ||
        (hello->fw_minor != PN_FW_VERSION_MINOR) || (hello->fw_patch != PN_FW_VERSION_PATCH) ||
        (hello->seq != 0u) || (boot->seq != 1u)) {
        printf("  NOTE: start-up vectors 'hello_fw_0_1_0' / 'event_boot' not found or not "
               "comparable with firmware %u.%u.%u: byte comparison of the start-up frames "
               "NOT performed\n",
               (unsigned)PN_FW_VERSION_MAJOR, (unsigned)PN_FW_VERSION_MINOR,
               (unsigned)PN_FW_VERSION_PATCH);
        PN_CHECK(SV_VALID_COUNT > 0u); /* the test did run; see the note */
        return;
    }

    pn_hal_sim_reset();
    pn_hal_sim_set_identity(hello->hw_rev, hello->device_serial);
    pn_hal_sim_set_time(boot->uptime_ms);
    pn_node_init(&node);
    n = pn_hal_sim_tx_take(tx, sizeof tx);
    /* One delimiter first (it closes whatever a reset may have left on the
     * wire; a receiver ignores it as an empty frame, section 3.3 of the
     * contract), then exactly the bytes of the two vectors. */
    PN_CHECK_EQ(n, 1u + hello->wire_len + boot->wire_len);
    if (n == 1u + hello->wire_len + boot->wire_len) {
        PN_CHECK_EQ(tx[0], PN_FRAME_DELIMITER);
        PN_CHECK_MEM_EQ(tx + 1u, hello->wire, hello->wire_len);
        PN_CHECK_MEM_EQ(tx + 1u + hello->wire_len, boot->wire, boot->wire_len);
    }
}

int main(void)
{
    PN_RUN(test_crc_vectors);
    PN_RUN(test_cobs_vectors);
    PN_RUN(test_protocol_constants);
    PN_RUN(test_valid_frames);
    PN_RUN(test_invalid_frames);
    PN_RUN(test_streams);
    PN_RUN(test_node_startup_bytes);
    printf("shared vectors checked: %u crc, %u cobs (+%u also-accepted, %u errors), "
           "%u valid frames, %u invalid frames, %u streams\n",
           (unsigned)SV_CRC_COUNT, (unsigned)SV_COBS_COUNT, (unsigned)SV_COBS_ALSO_ACCEPTS_COUNT,
           (unsigned)SV_COBS_ERRORS_COUNT, (unsigned)SV_VALID_COUNT, (unsigned)SV_INVALID_COUNT,
           (unsigned)SV_STREAM_COUNT);
    printf("not applicable to the node firmware (host-side behaviour), not checked here: "
           "%u seq_tracking cases, %u uptime_elapsed cases\n",
           (unsigned)SV_HOST_ONLY_SEQ_TRACKING_COUNT, (unsigned)SV_HOST_ONLY_UPTIME_ELAPSED_COUNT);
    return pn_test_finish();
}
