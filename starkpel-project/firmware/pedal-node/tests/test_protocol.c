#include <string.h>

#include "pn_cobs.h"
#include "pn_crc16.h"
#include "pn_protocol.h"
#include "pn_test.h"
#include "test_support.h"

/*
 * Reference bytes. They were NOT produced by the code under test: they come
 * from tools/ref_frames.py (`python3 tools/ref_frames.py --c`), which uses
 * the CRC of the Python standard library and its own COBS encoder.
 */

/* STATUS seq=0x1234 uptime_ms=0x01020304 inputs=0x05 flags=0x02 led_state=2 */
static const uint8_t ref_status_raw[14] = {0x01, 0x01, 0x34, 0x12, 0x04, 0x03, 0x02,
                                           0x01, 0x05, 0x02, 0x02, 0x00, 0x4B, 0x88};
static const uint8_t ref_status_wire[16] = {0x0C, 0x01, 0x01, 0x34, 0x12, 0x04, 0x03, 0x02,
                                            0x01, 0x05, 0x02, 0x02, 0x03, 0x4B, 0x88, 0x00};
/* STATUS seq=0 uptime_ms=0 inputs=0 flags=0 led_state=0 */
static const uint8_t ref_status_zeros_raw[14] = {0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00,
                                                 0x00, 0x00, 0x00, 0x00, 0x00, 0xC5, 0x5F};
static const uint8_t ref_status_zeros_wire[16] = {0x03, 0x01, 0x01, 0x01, 0x01, 0x01,
                                                  0x01, 0x01, 0x01, 0x01, 0x01, 0x01,
                                                  0x03, 0xC5, 0x5F, 0x00};
/* EVENT seq=0xFFFF uptime_ms=0xFFFFFFFE event_code=0x03 inputs=0x02 flags=0x01 */
static const uint8_t ref_event_raw[14] = {0x01, 0x02, 0xFF, 0xFF, 0xFE, 0xFF, 0xFF,
                                          0xFF, 0x03, 0x02, 0x01, 0x00, 0x76, 0x78};
static const uint8_t ref_event_wire[16] = {0x0C, 0x01, 0x02, 0xFF, 0xFF, 0xFE, 0xFF, 0xFF,
                                           0xFF, 0x03, 0x02, 0x01, 0x03, 0x76, 0x78, 0x00};
/* HELLO seq=0 fw=0.1.0 hw_rev=2 device_serial=0x89ABCDEF */
static const uint8_t ref_hello_raw[14] = {0x01, 0x03, 0x00, 0x00, 0x00, 0x01, 0x00,
                                          0x02, 0xEF, 0xCD, 0xAB, 0x89, 0x13, 0xF6};
static const uint8_t ref_hello_wire[16] = {0x03, 0x01, 0x03, 0x01, 0x01, 0x02, 0x01, 0x08,
                                           0x02, 0xEF, 0xCD, 0xAB, 0x89, 0x13, 0xF6, 0x00};
/* HOST_HEARTBEAT seq=0x00FF host_state=1 */
static const uint8_t ref_host_heartbeat_raw[8] = {0x01, 0x10, 0xFF, 0x00,
                                                  0x01, 0x00, 0x78, 0x37};
static const uint8_t ref_host_heartbeat_wire[10] = {0x04, 0x01, 0x10, 0xFF, 0x02,
                                                    0x01, 0x03, 0x78, 0x37, 0x00};
/* HELLO_REQ seq=0x0100 */
static const uint8_t ref_hello_req_raw[6] = {0x01, 0x11, 0x00, 0x01, 0x06, 0x96};
static const uint8_t ref_hello_req_wire[8] = {0x03, 0x01, 0x11, 0x04, 0x01, 0x06, 0x96, 0x00};

static pn_frame_t make_status(uint16_t seq, uint32_t uptime_ms, uint8_t inputs, uint8_t flags,
                              uint8_t led_state)
{
    pn_frame_t f;

    memset(&f, 0, sizeof f);
    f.type = (uint8_t)PN_FRAME_STATUS;
    f.seq = seq;
    f.payload.status.uptime_ms = uptime_ms;
    f.payload.status.inputs = inputs;
    f.payload.status.flags = flags;
    f.payload.status.led_state = led_state;
    return f;
}

static pn_frame_t make_event(uint16_t seq, uint32_t uptime_ms, uint8_t event_code,
                             uint8_t inputs, uint8_t flags)
{
    pn_frame_t f;

    memset(&f, 0, sizeof f);
    f.type = (uint8_t)PN_FRAME_EVENT;
    f.seq = seq;
    f.payload.event.uptime_ms = uptime_ms;
    f.payload.event.event_code = event_code;
    f.payload.event.inputs = inputs;
    f.payload.event.flags = flags;
    return f;
}

static pn_frame_t make_hello(uint16_t seq, uint8_t major, uint8_t minor, uint8_t patch,
                             uint8_t hw_rev, uint32_t serial)
{
    pn_frame_t f;

    memset(&f, 0, sizeof f);
    f.type = (uint8_t)PN_FRAME_HELLO;
    f.seq = seq;
    f.payload.hello.fw_major = major;
    f.payload.hello.fw_minor = minor;
    f.payload.hello.fw_patch = patch;
    f.payload.hello.hw_rev = hw_rev;
    f.payload.hello.device_serial = serial;
    return f;
}

static pn_frame_t make_host_heartbeat(uint16_t seq, uint8_t host_state)
{
    pn_frame_t f;

    memset(&f, 0, sizeof f);
    f.type = (uint8_t)PN_FRAME_HOST_HEARTBEAT;
    f.seq = seq;
    f.payload.host_heartbeat.host_state = host_state;
    return f;
}

static pn_frame_t make_hello_req(uint16_t seq)
{
    pn_frame_t f;

    memset(&f, 0, sizeof f);
    f.type = (uint8_t)PN_FRAME_HELLO_REQ;
    f.seq = seq;
    return f;
}

/* Builds, encodes and compares against the reference bytes. */
static void check_bytes(const pn_frame_t *frame, const uint8_t *ref_raw, size_t ref_raw_len,
                        const uint8_t *ref_wire, size_t ref_wire_len)
{
    uint8_t raw[PN_MAX_RAW_FRAME_SIZE + 2u];
    uint8_t wire[PN_MAX_WIRE_FRAME_SIZE + 2u];
    size_t n;

    memset(raw, 0xEE, sizeof raw);
    n = pn_frame_build(frame, raw, PN_MAX_RAW_FRAME_SIZE);
    PN_CHECK_EQ(n, ref_raw_len);
    PN_CHECK_MEM_EQ(raw, ref_raw, ref_raw_len);
    PN_CHECK_EQ(raw[PN_MAX_RAW_FRAME_SIZE], 0xEEu);

    memset(wire, 0xEE, sizeof wire);
    n = pn_frame_encode_wire(frame, wire, PN_MAX_WIRE_FRAME_SIZE);
    PN_CHECK_EQ(n, ref_wire_len);
    PN_CHECK_MEM_EQ(wire, ref_wire, ref_wire_len);
    PN_CHECK_EQ(wire[PN_MAX_WIRE_FRAME_SIZE], 0xEEu);

    /* Exact capacities are enough; one byte less is not. */
    PN_CHECK_EQ(pn_frame_build(frame, raw, ref_raw_len), ref_raw_len);
    memset(raw, 0xEE, sizeof raw);
    PN_CHECK_EQ(pn_frame_build(frame, raw, ref_raw_len - 1u), 0u);
    PN_CHECK_EQ(raw[0], 0xEEu);
    PN_CHECK_EQ(pn_frame_encode_wire(frame, wire, ref_wire_len), ref_wire_len);
    PN_CHECK_EQ(pn_frame_encode_wire(frame, wire, ref_wire_len - 1u), 0u);
}

static void test_status_bytes(void)
{
    const pn_frame_t f = make_status(0x1234u, 0x01020304u, 0x05u, 0x02u, 2u);
    const pn_frame_t z = make_status(0u, 0u, 0u, 0u, 0u);
    pn_frame_t parsed;

    check_bytes(&f, ref_status_raw, sizeof ref_status_raw, ref_status_wire,
                sizeof ref_status_wire);
    check_bytes(&z, ref_status_zeros_raw, sizeof ref_status_zeros_raw, ref_status_zeros_wire,
                sizeof ref_status_zeros_wire);

    memset(&parsed, 0xEE, sizeof parsed);
    PN_CHECK_EQ(pn_frame_parse(ref_status_raw, sizeof ref_status_raw, PN_RECEIVER_HOST, &parsed),
                PN_REJECT_NONE);
    PN_CHECK_EQ(parsed.type, PN_FRAME_STATUS);
    PN_CHECK_EQ(parsed.seq, 0x1234u);
    PN_CHECK_EQ(parsed.payload.status.uptime_ms, 0x01020304u);
    PN_CHECK_EQ(parsed.payload.status.inputs, 0x05u);
    PN_CHECK_EQ(parsed.payload.status.flags, 0x02u);
    PN_CHECK_EQ(parsed.payload.status.led_state, 2u);
}

static void test_event_bytes(void)
{
    const pn_frame_t f = make_event(0xFFFFu, 0xFFFFFFFEu, (uint8_t)PN_EVENT_STOP_ASSERTED,
                                    (uint8_t)PN_INPUT_STOP_ASSERTED,
                                    (uint8_t)PN_FLAG_WATCHDOG_RESET);
    pn_frame_t parsed;

    check_bytes(&f, ref_event_raw, sizeof ref_event_raw, ref_event_wire, sizeof ref_event_wire);

    memset(&parsed, 0xEE, sizeof parsed);
    PN_CHECK_EQ(pn_frame_parse(ref_event_raw, sizeof ref_event_raw, PN_RECEIVER_HOST, &parsed),
                PN_REJECT_NONE);
    PN_CHECK_EQ(parsed.type, PN_FRAME_EVENT);
    PN_CHECK_EQ(parsed.seq, 0xFFFFu);
    PN_CHECK_EQ(parsed.payload.event.uptime_ms, 0xFFFFFFFEu);
    PN_CHECK_EQ(parsed.payload.event.event_code, 0x03u);
    PN_CHECK_EQ(parsed.payload.event.inputs, 0x02u);
    PN_CHECK_EQ(parsed.payload.event.flags, 0x01u);
}

static void test_hello_bytes(void)
{
    const pn_frame_t f = make_hello(0u, 0u, 1u, 0u, 2u, 0x89ABCDEFu);
    pn_frame_t parsed;

    check_bytes(&f, ref_hello_raw, sizeof ref_hello_raw, ref_hello_wire, sizeof ref_hello_wire);

    memset(&parsed, 0xEE, sizeof parsed);
    PN_CHECK_EQ(pn_frame_parse(ref_hello_raw, sizeof ref_hello_raw, PN_RECEIVER_HOST, &parsed),
                PN_REJECT_NONE);
    PN_CHECK_EQ(parsed.type, PN_FRAME_HELLO);
    PN_CHECK_EQ(parsed.seq, 0u);
    PN_CHECK_EQ(parsed.payload.hello.fw_major, 0u);
    PN_CHECK_EQ(parsed.payload.hello.fw_minor, 1u);
    PN_CHECK_EQ(parsed.payload.hello.fw_patch, 0u);
    PN_CHECK_EQ(parsed.payload.hello.hw_rev, 2u);
    PN_CHECK_EQ(parsed.payload.hello.device_serial, 0x89ABCDEFu);
}

static void test_host_heartbeat_bytes(void)
{
    const pn_frame_t f = make_host_heartbeat(0x00FFu, (uint8_t)PN_HOST_SESSION_ACTIVE);
    pn_frame_t parsed;

    check_bytes(&f, ref_host_heartbeat_raw, sizeof ref_host_heartbeat_raw,
                ref_host_heartbeat_wire, sizeof ref_host_heartbeat_wire);

    memset(&parsed, 0xEE, sizeof parsed);
    PN_CHECK_EQ(pn_frame_parse(ref_host_heartbeat_raw, sizeof ref_host_heartbeat_raw,
                               PN_RECEIVER_NODE, &parsed),
                PN_REJECT_NONE);
    PN_CHECK_EQ(parsed.type, PN_FRAME_HOST_HEARTBEAT);
    PN_CHECK_EQ(parsed.seq, 0x00FFu);
    PN_CHECK_EQ(parsed.payload.host_heartbeat.host_state, 1u);
}

static void test_hello_req_bytes(void)
{
    const pn_frame_t f = make_hello_req(0x0100u);
    pn_frame_t parsed;

    check_bytes(&f, ref_hello_req_raw, sizeof ref_hello_req_raw, ref_hello_req_wire,
                sizeof ref_hello_req_wire);

    memset(&parsed, 0xEE, sizeof parsed);
    PN_CHECK_EQ(pn_frame_parse(ref_hello_req_raw, sizeof ref_hello_req_raw, PN_RECEIVER_NODE,
                               &parsed),
                PN_REJECT_NONE);
    PN_CHECK_EQ(parsed.type, PN_FRAME_HELLO_REQ);
    PN_CHECK_EQ(parsed.seq, 0x0100u);
}

static void test_constants_match_specification(void)
{
    size_t size = 99u;

    PN_CHECK_EQ(PN_PROTO_VERSION, 0x01u);
    PN_CHECK_EQ(PN_FRAME_STATUS, 0x01u);
    PN_CHECK_EQ(PN_FRAME_EVENT, 0x02u);
    PN_CHECK_EQ(PN_FRAME_HELLO, 0x03u);
    PN_CHECK_EQ(PN_FRAME_HOST_HEARTBEAT, 0x10u);
    PN_CHECK_EQ(PN_FRAME_HELLO_REQ, 0x11u);
    PN_CHECK_EQ(PN_MIN_RAW_FRAME_SIZE, 6u);
    PN_CHECK_EQ(PN_MAX_RAW_FRAME_SIZE, 14u);
    PN_CHECK_EQ(PN_MAX_WIRE_FRAME_SIZE, 16u);
    PN_CHECK_EQ(PN_RX_MAX_ENCODED_SIZE, 32u);

    PN_CHECK(pn_frame_payload_size((uint8_t)PN_FRAME_STATUS, &size));
    PN_CHECK_EQ(size, 8u);
    PN_CHECK(pn_frame_payload_size((uint8_t)PN_FRAME_EVENT, &size));
    PN_CHECK_EQ(size, 8u);
    PN_CHECK(pn_frame_payload_size((uint8_t)PN_FRAME_HELLO, &size));
    PN_CHECK_EQ(size, 8u);
    PN_CHECK(pn_frame_payload_size((uint8_t)PN_FRAME_HOST_HEARTBEAT, &size));
    PN_CHECK_EQ(size, 2u);
    PN_CHECK(pn_frame_payload_size((uint8_t)PN_FRAME_HELLO_REQ, &size));
    PN_CHECK_EQ(size, 0u);
    size = 99u;
    PN_CHECK(!pn_frame_payload_size(0x00u, &size));
    PN_CHECK(!pn_frame_payload_size(0x04u, &size));
    PN_CHECK(!pn_frame_payload_size(0x12u, &size));
    PN_CHECK(!pn_frame_payload_size(0xFFu, &size));
    PN_CHECK_EQ(size, 99u);

    PN_CHECK_EQ(PN_INPUT_CLUTCH_PRESSED, 0x01u);
    PN_CHECK_EQ(PN_INPUT_STOP_ASSERTED, 0x02u);
    PN_CHECK_EQ(PN_INPUT_AUX_PRESSED, 0x04u);
    PN_CHECK_EQ(PN_FLAG_WATCHDOG_RESET, 0x01u);
    PN_CHECK_EQ(PN_FLAG_HOST_TIMEOUT, 0x02u);
    PN_CHECK_EQ(PN_EVENT_CLUTCH_DOWN, 0x01u);
    PN_CHECK_EQ(PN_EVENT_CLUTCH_UP, 0x02u);
    PN_CHECK_EQ(PN_EVENT_STOP_ASSERTED, 0x03u);
    PN_CHECK_EQ(PN_EVENT_STOP_RELEASED, 0x04u);
    PN_CHECK_EQ(PN_EVENT_AUX_DOWN, 0x05u);
    PN_CHECK_EQ(PN_EVENT_AUX_UP, 0x06u);
    PN_CHECK_EQ(PN_EVENT_BOOT, 0x07u);
    PN_CHECK_EQ(PN_LED_OFF, 0u);
    PN_CHECK_EQ(PN_LED_IDLE, 1u);
    PN_CHECK_EQ(PN_LED_ENGAGED, 2u);
    PN_CHECK_EQ(PN_LED_STOPPED_OR_FAULT, 3u);
    PN_CHECK_EQ(PN_HOST_IDLE, 0u);
    PN_CHECK_EQ(PN_HOST_SESSION_ACTIVE, 1u);
    PN_CHECK_EQ(PN_HOST_PAUSED, 2u);
    PN_CHECK_EQ(PN_HOST_FAULT, 3u);
    PN_CHECK_EQ(PN_STATUS_PERIOD_MS, 20u);
    PN_CHECK_EQ(PN_HOST_TIMEOUT_MS, 500u);
}

static void test_build_rejects_unknown_type(void)
{
    pn_frame_t f = make_hello_req(1u);
    uint8_t raw[PN_MAX_RAW_FRAME_SIZE];
    uint8_t wire[PN_MAX_WIRE_FRAME_SIZE];

    f.type = 0x7Fu;
    memset(raw, 0xEE, sizeof raw);
    PN_CHECK_EQ(pn_frame_build(&f, raw, sizeof raw), 0u);
    PN_CHECK_EQ(raw[0], 0xEEu);
    PN_CHECK_EQ(pn_frame_encode_wire(&f, wire, sizeof wire), 0u);
}

/* Recomputes the CRC of a hand-made raw frame (little-endian at the end). */
static void seal(uint8_t *raw, size_t len_with_crc)
{
    const uint16_t crc = pn_crc16(raw, len_with_crc - 2u);

    raw[len_with_crc - 2u] = (uint8_t)(crc & 0xFFu);
    raw[len_with_crc - 1u] = (uint8_t)(crc >> 8);
}

static void expect_parse(const uint8_t *raw, size_t len, pn_receiver_t receiver,
                         pn_reject_t expected)
{
    pn_frame_t out;
    pn_frame_t untouched;

    memset(&out, 0xEE, sizeof out);
    memset(&untouched, 0xEE, sizeof untouched);
    PN_CHECK_EQ(pn_frame_parse(raw, len, receiver, &out), expected);
    if (expected != PN_REJECT_NONE) {
        /* On a reject the output must be left untouched. */
        PN_CHECK(memcmp(&out, &untouched, sizeof out) == 0);
    }
}

static void test_parse_rejects_bad_sizes(void)
{
    uint8_t raw[PN_RX_MAX_DECODED_SIZE];
    size_t len;

    /* Shorter than header + CRC. */
    memset(raw, 0x01, sizeof raw);
    for (len = 0u; len < PN_MIN_RAW_FRAME_SIZE; len++) {
        expect_parse(raw, len, PN_RECEIVER_HOST, PN_REJECT_TOO_SHORT);
        expect_parse(raw, len, PN_RECEIVER_NODE, PN_REJECT_TOO_SHORT);
    }

    /* Valid CRC, version and type, but the payload size does not match the
     * type; every total size a receiver can hold is tried. */
    for (len = PN_MIN_RAW_FRAME_SIZE; len <= sizeof raw; len++) {
        memset(raw, 0, sizeof raw);
        raw[0] = 0x01u;
        raw[1] = (uint8_t)PN_FRAME_STATUS;
        seal(raw, len);
        expect_parse(raw, len, PN_RECEIVER_HOST,
                     (len == 14u) ? PN_REJECT_NONE : PN_REJECT_LENGTH);

        memset(raw, 0, sizeof raw);
        raw[0] = 0x01u;
        raw[1] = (uint8_t)PN_FRAME_HOST_HEARTBEAT;
        seal(raw, len);
        expect_parse(raw, len, PN_RECEIVER_NODE, (len == 8u) ? PN_REJECT_NONE : PN_REJECT_LENGTH);

        memset(raw, 0, sizeof raw);
        raw[0] = 0x01u;
        raw[1] = (uint8_t)PN_FRAME_HELLO_REQ;
        seal(raw, len);
        expect_parse(raw, len, PN_RECEIVER_NODE, (len == 6u) ? PN_REJECT_NONE : PN_REJECT_LENGTH);
    }
}

static void test_parse_rejects_bad_crc(void)
{
    uint8_t raw[PN_MAX_RAW_FRAME_SIZE];
    size_t bit;

    /* Every single-bit error anywhere in a frame is rejected as a CRC error
     * (a CRC-16 detects all single-bit errors). */
    for (bit = 0u; bit < (sizeof ref_status_raw * 8u); bit++) {
        memcpy(raw, ref_status_raw, sizeof ref_status_raw);
        raw[bit / 8u] = (uint8_t)(raw[bit / 8u] ^ (uint8_t)(1u << (bit % 8u)));
        expect_parse(raw, sizeof ref_status_raw, PN_RECEIVER_HOST, PN_REJECT_CRC);
    }
    for (bit = 0u; bit < (sizeof ref_host_heartbeat_raw * 8u); bit++) {
        memcpy(raw, ref_host_heartbeat_raw, sizeof ref_host_heartbeat_raw);
        raw[bit / 8u] = (uint8_t)(raw[bit / 8u] ^ (uint8_t)(1u << (bit % 8u)));
        expect_parse(raw, sizeof ref_host_heartbeat_raw, PN_RECEIVER_NODE, PN_REJECT_CRC);
    }

    /* CRC bytes swapped (big-endian instead of little-endian). */
    memcpy(raw, ref_status_raw, sizeof ref_status_raw);
    raw[12] = ref_status_raw[13];
    raw[13] = ref_status_raw[12];
    expect_parse(raw, sizeof ref_status_raw, PN_RECEIVER_HOST, PN_REJECT_CRC);
}

static void test_parse_rejects_unknown_version(void)
{
    uint8_t raw[PN_MAX_RAW_FRAME_SIZE];
    unsigned version;

    for (version = 0u; version < 256u; version++) {
        memcpy(raw, ref_host_heartbeat_raw, sizeof ref_host_heartbeat_raw);
        raw[0] = (uint8_t)version;
        seal(raw, sizeof ref_host_heartbeat_raw);
        expect_parse(raw, sizeof ref_host_heartbeat_raw, PN_RECEIVER_NODE,
                     (version == 1u) ? PN_REJECT_NONE : PN_REJECT_VERSION);
    }
}

static void test_parse_rejects_unknown_or_misdirected_type(void)
{
    uint8_t raw[PN_MAX_RAW_FRAME_SIZE];
    unsigned type;

    /* Frame types that v1 does not define. */
    for (type = 0u; type < 256u; type++) {
        const bool known = (type == 0x01u) || (type == 0x02u) || (type == 0x03u) ||
                           (type == 0x10u) || (type == 0x11u);

        if (known) {
            continue;
        }
        memcpy(raw, ref_status_raw, sizeof ref_status_raw);
        raw[1] = (uint8_t)type;
        seal(raw, sizeof ref_status_raw);
        expect_parse(raw, sizeof ref_status_raw, PN_RECEIVER_HOST, PN_REJECT_TYPE);
        expect_parse(raw, sizeof ref_status_raw, PN_RECEIVER_NODE, PN_REJECT_TYPE);
    }

    /* Valid frames arriving at the wrong end of the link. */
    expect_parse(ref_status_raw, sizeof ref_status_raw, PN_RECEIVER_NODE, PN_REJECT_TYPE);
    expect_parse(ref_event_raw, sizeof ref_event_raw, PN_RECEIVER_NODE, PN_REJECT_TYPE);
    expect_parse(ref_hello_raw, sizeof ref_hello_raw, PN_RECEIVER_NODE, PN_REJECT_TYPE);
    expect_parse(ref_host_heartbeat_raw, sizeof ref_host_heartbeat_raw, PN_RECEIVER_HOST,
                 PN_REJECT_TYPE);
    expect_parse(ref_hello_req_raw, sizeof ref_hello_req_raw, PN_RECEIVER_HOST, PN_REJECT_TYPE);
}

static void test_parse_rejects_undefined_field_values(void)
{
    uint8_t raw[PN_MAX_RAW_FRAME_SIZE];
    unsigned v;

    /* STATUS: payload at raw[4..11] = uptime(4) inputs flags led reserved. */
    for (v = 0u; v < 256u; v++) {
        memcpy(raw, ref_status_raw, sizeof raw);
        raw[8] = (uint8_t)v; /* inputs: only bits 0..2 */
        seal(raw, sizeof raw);
        expect_parse(raw, sizeof raw, PN_RECEIVER_HOST,
                     (v <= 7u) ? PN_REJECT_NONE : PN_REJECT_FIELD);

        memcpy(raw, ref_status_raw, sizeof raw);
        raw[9] = (uint8_t)v; /* flags: only bits 0..1 */
        seal(raw, sizeof raw);
        expect_parse(raw, sizeof raw, PN_RECEIVER_HOST,
                     (v <= 3u) ? PN_REJECT_NONE : PN_REJECT_FIELD);

        memcpy(raw, ref_status_raw, sizeof raw);
        raw[10] = (uint8_t)v; /* led_state: 0..3 */
        seal(raw, sizeof raw);
        expect_parse(raw, sizeof raw, PN_RECEIVER_HOST,
                     (v <= 3u) ? PN_REJECT_NONE : PN_REJECT_FIELD);

        memcpy(raw, ref_status_raw, sizeof raw);
        raw[11] = (uint8_t)v; /* reserved: 0 */
        seal(raw, sizeof raw);
        expect_parse(raw, sizeof raw, PN_RECEIVER_HOST,
                     (v == 0u) ? PN_REJECT_NONE : PN_REJECT_FIELD);
    }

    /* EVENT: payload = uptime(4) event_code inputs flags reserved. */
    for (v = 0u; v < 256u; v++) {
        memcpy(raw, ref_event_raw, sizeof raw);
        raw[8] = (uint8_t)v; /* event_code: 1..7 */
        seal(raw, sizeof raw);
        expect_parse(raw, sizeof raw, PN_RECEIVER_HOST,
                     ((v >= 1u) && (v <= 7u)) ? PN_REJECT_NONE : PN_REJECT_FIELD);

        memcpy(raw, ref_event_raw, sizeof raw);
        raw[9] = (uint8_t)v;
        seal(raw, sizeof raw);
        expect_parse(raw, sizeof raw, PN_RECEIVER_HOST,
                     (v <= 7u) ? PN_REJECT_NONE : PN_REJECT_FIELD);

        memcpy(raw, ref_event_raw, sizeof raw);
        raw[10] = (uint8_t)v;
        seal(raw, sizeof raw);
        expect_parse(raw, sizeof raw, PN_RECEIVER_HOST,
                     (v <= 3u) ? PN_REJECT_NONE : PN_REJECT_FIELD);

        memcpy(raw, ref_event_raw, sizeof raw);
        raw[11] = (uint8_t)v;
        seal(raw, sizeof raw);
        expect_parse(raw, sizeof raw, PN_RECEIVER_HOST,
                     (v == 0u) ? PN_REJECT_NONE : PN_REJECT_FIELD);
    }

    /* HOST_HEARTBEAT: payload = host_state reserved. */
    for (v = 0u; v < 256u; v++) {
        memcpy(raw, ref_host_heartbeat_raw, sizeof ref_host_heartbeat_raw);
        raw[4] = (uint8_t)v; /* host_state: 0..3 */
        seal(raw, sizeof ref_host_heartbeat_raw);
        expect_parse(raw, sizeof ref_host_heartbeat_raw, PN_RECEIVER_NODE,
                     (v <= 3u) ? PN_REJECT_NONE : PN_REJECT_FIELD);

        memcpy(raw, ref_host_heartbeat_raw, sizeof ref_host_heartbeat_raw);
        raw[5] = (uint8_t)v;
        seal(raw, sizeof ref_host_heartbeat_raw);
        expect_parse(raw, sizeof ref_host_heartbeat_raw, PN_RECEIVER_NODE,
                     (v == 0u) ? PN_REJECT_NONE : PN_REJECT_FIELD);
    }

    /* HELLO: every value of every field is acceptable. */
    memset(raw, 0xFF, sizeof raw);
    raw[0] = 0x01u;
    raw[1] = (uint8_t)PN_FRAME_HELLO;
    seal(raw, sizeof raw);
    expect_parse(raw, sizeof raw, PN_RECEIVER_HOST, PN_REJECT_NONE);
}

static void test_parse_check_order(void)
{
    uint8_t raw[PN_MAX_RAW_FRAME_SIZE + 1u];

    /* Bad CRC wins over a bad version, type, payload size and field. */
    memset(raw, 0x55, sizeof raw);
    expect_parse(raw, 9u, PN_RECEIVER_HOST, PN_REJECT_CRC);

    /* With a valid CRC, a bad version wins over a bad type and size. */
    memset(raw, 0x55, sizeof raw);
    raw[0] = 0x02u;
    raw[1] = 0x77u;
    seal(raw, 9u);
    expect_parse(raw, 9u, PN_RECEIVER_HOST, PN_REJECT_VERSION);

    /* With a valid CRC and version, the type is checked before the size:
     * an unknown type, and a known type sent to the wrong end. */
    raw[0] = 0x01u;
    seal(raw, 9u);
    expect_parse(raw, 9u, PN_RECEIVER_HOST, PN_REJECT_TYPE);
    raw[1] = (uint8_t)PN_FRAME_STATUS;
    seal(raw, 9u);
    expect_parse(raw, 9u, PN_RECEIVER_NODE, PN_REJECT_TYPE);

    /* The size is checked before the fields: a STATUS one byte too long and
     * full of undefined values is a length error. */
    memset(raw, 0xFF, sizeof raw);
    raw[0] = 0x01u;
    raw[1] = (uint8_t)PN_FRAME_STATUS;
    seal(raw, 15u);
    expect_parse(raw, 15u, PN_RECEIVER_HOST, PN_REJECT_LENGTH);
    /* With the right size, the same contents are a field error. */
    seal(raw, 14u);
    expect_parse(raw, 14u, PN_RECEIVER_HOST, PN_REJECT_FIELD);

    /* Too short wins over everything. */
    expect_parse(raw, 5u, PN_RECEIVER_HOST, PN_REJECT_TOO_SHORT);
}

static void test_reject_counters(void)
{
    pn_reject_counters_t c;

    memset(&c, 0, sizeof c);
    pn_reject_count(&c, PN_REJECT_NONE);
    PN_CHECK_EQ(c.cobs_errors + c.length_errors + c.crc_errors + c.version_errors +
                    c.type_errors + c.field_errors,
                0u);
    pn_reject_count(&c, PN_REJECT_OVERFLOW);
    pn_reject_count(&c, PN_REJECT_TOO_SHORT);
    pn_reject_count(&c, PN_REJECT_LENGTH);
    PN_CHECK_EQ(c.length_errors, 3u);
    pn_reject_count(&c, PN_REJECT_COBS);
    PN_CHECK_EQ(c.cobs_errors, 1u);
    pn_reject_count(&c, PN_REJECT_CRC);
    pn_reject_count(&c, PN_REJECT_CRC);
    PN_CHECK_EQ(c.crc_errors, 2u);
    pn_reject_count(&c, PN_REJECT_VERSION);
    PN_CHECK_EQ(c.version_errors, 1u);
    pn_reject_count(&c, PN_REJECT_TYPE);
    PN_CHECK_EQ(c.type_errors, 1u);
    pn_reject_count(&c, PN_REJECT_FIELD);
    PN_CHECK_EQ(c.field_errors, 1u);
    PN_CHECK_EQ(c.length_errors, 3u);

    /* Counters saturate instead of wrapping. */
    c.crc_errors = UINT32_MAX - 1u;
    pn_reject_count(&c, PN_REJECT_CRC);
    PN_CHECK_EQ(c.crc_errors, UINT32_MAX);
    pn_reject_count(&c, PN_REJECT_CRC);
    PN_CHECK_EQ(c.crc_errors, UINT32_MAX);
}

/* ------------------------------------------------------------------------ */
/* Stream receiver                                                           */
/* ------------------------------------------------------------------------ */

typedef struct {
    unsigned frames;
    unsigned rejects;
    pn_reject_t last_reason;
    pn_reject_counters_t counters;
    pn_frame_t last;
} rx_tally_t;

static void feed(pn_rx_t *rx, rx_tally_t *tally, const uint8_t *data, size_t len)
{
    size_t i;

    for (i = 0u; i < len; i++) {
        pn_frame_t frame;
        pn_reject_t reason = PN_REJECT_NONE;

        switch (pn_rx_push(rx, data[i], &frame, &reason)) {
        case PN_RX_NONE:
            break;
        case PN_RX_FRAME:
            tally->frames++;
            tally->last = frame;
            break;
        case PN_RX_REJECT:
            tally->rejects++;
            tally->last_reason = reason;
            pn_reject_count(&tally->counters, reason);
            break;
        default:
            PN_CHECK(0);
            break;
        }
    }
}

static void test_rx_decodes_every_reference_frame(void)
{
    pn_rx_t host;
    pn_rx_t node;
    rx_tally_t t;

    pn_rx_init(&host, PN_RECEIVER_HOST);
    pn_rx_init(&node, PN_RECEIVER_NODE);
    memset(&t, 0, sizeof t);

    feed(&host, &t, ref_status_wire, sizeof ref_status_wire);
    PN_CHECK_EQ(t.frames, 1u);
    PN_CHECK_EQ(t.last.type, PN_FRAME_STATUS);
    PN_CHECK_EQ(t.last.seq, 0x1234u);
    PN_CHECK_EQ(t.last.payload.status.uptime_ms, 0x01020304u);

    feed(&host, &t, ref_status_zeros_wire, sizeof ref_status_zeros_wire);
    PN_CHECK_EQ(t.frames, 2u);
    PN_CHECK_EQ(t.last.payload.status.uptime_ms, 0u);

    feed(&host, &t, ref_event_wire, sizeof ref_event_wire);
    PN_CHECK_EQ(t.frames, 3u);
    PN_CHECK_EQ(t.last.type, PN_FRAME_EVENT);
    PN_CHECK_EQ(t.last.payload.event.event_code, PN_EVENT_STOP_ASSERTED);

    feed(&host, &t, ref_hello_wire, sizeof ref_hello_wire);
    PN_CHECK_EQ(t.frames, 4u);
    PN_CHECK_EQ(t.last.type, PN_FRAME_HELLO);
    PN_CHECK_EQ(t.last.payload.hello.device_serial, 0x89ABCDEFu);

    feed(&node, &t, ref_host_heartbeat_wire, sizeof ref_host_heartbeat_wire);
    PN_CHECK_EQ(t.frames, 5u);
    PN_CHECK_EQ(t.last.type, PN_FRAME_HOST_HEARTBEAT);
    PN_CHECK_EQ(t.last.payload.host_heartbeat.host_state, PN_HOST_SESSION_ACTIVE);

    feed(&node, &t, ref_hello_req_wire, sizeof ref_hello_req_wire);
    PN_CHECK_EQ(t.frames, 6u);
    PN_CHECK_EQ(t.last.type, PN_FRAME_HELLO_REQ);
    PN_CHECK_EQ(t.last.seq, 0x0100u);

    PN_CHECK_EQ(t.rejects, 0u);

    /* The same frames at the wrong end are type errors. */
    feed(&node, &t, ref_status_wire, sizeof ref_status_wire);
    PN_CHECK_EQ(t.last_reason, PN_REJECT_TYPE);
    feed(&host, &t, ref_hello_req_wire, sizeof ref_hello_req_wire);
    PN_CHECK_EQ(t.rejects, 2u);
    PN_CHECK_EQ(t.counters.type_errors, 2u);
    PN_CHECK_EQ(t.frames, 6u);
}

static void test_rx_ignores_empty_frames(void)
{
    static const uint8_t zeros[5] = {0, 0, 0, 0, 0};
    pn_rx_t rx;
    rx_tally_t t;

    pn_rx_init(&rx, PN_RECEIVER_NODE);
    memset(&t, 0, sizeof t);
    feed(&rx, &t, zeros, sizeof zeros);
    feed(&rx, &t, ref_hello_req_wire, sizeof ref_hello_req_wire);
    feed(&rx, &t, zeros, sizeof zeros);
    feed(&rx, &t, ref_host_heartbeat_wire, sizeof ref_host_heartbeat_wire);
    PN_CHECK_EQ(t.frames, 2u);
    PN_CHECK_EQ(t.rejects, 0u);
}

static void test_rx_resynchronizes_after_garbage(void)
{
    static const uint8_t short_garbage[] = {0x55, 0xAA, 0x12, 0x00};
    static const uint8_t bad_cobs[] = {0x09, 0x11, 0x22, 0x00};
    uint8_t long_garbage[100];
    pn_rx_t rx;
    rx_tally_t t;

    pn_rx_init(&rx, PN_RECEIVER_HOST);
    memset(&t, 0, sizeof t);

    /* The receiver starts in the middle of a frame: the tail of a valid
     * frame is not a valid frame, the next whole one is. */
    feed(&rx, &t, &ref_status_wire[5], sizeof ref_status_wire - 5u);
    PN_CHECK_EQ(t.frames, 0u);
    PN_CHECK_EQ(t.rejects, 1u);
    feed(&rx, &t, ref_event_wire, sizeof ref_event_wire);
    PN_CHECK_EQ(t.frames, 1u);

    /* Short garbage ended by a delimiter: one reject, then in sync. */
    feed(&rx, &t, short_garbage, sizeof short_garbage);
    PN_CHECK_EQ(t.rejects, 2u);
    feed(&rx, &t, ref_hello_wire, sizeof ref_hello_wire);
    PN_CHECK_EQ(t.frames, 2u);

    /* A code byte that points past the end of the chunk. */
    feed(&rx, &t, bad_cobs, sizeof bad_cobs);
    PN_CHECK_EQ(t.rejects, 3u);
    PN_CHECK_EQ(t.last_reason, PN_REJECT_COBS);

    /* 100 non-zero bytes without a delimiter: exactly one overflow, and
     * only when the delimiter finally arrives. */
    memset(long_garbage, 0x7F, sizeof long_garbage);
    feed(&rx, &t, long_garbage, sizeof long_garbage);
    PN_CHECK_EQ(t.rejects, 3u);
    PN_CHECK_EQ(t.frames, 2u);
    /* A valid frame glued to the garbage is lost with it... */
    feed(&rx, &t, ref_status_wire, sizeof ref_status_wire);
    PN_CHECK_EQ(t.rejects, 4u);
    PN_CHECK_EQ(t.last_reason, PN_REJECT_OVERFLOW);
    PN_CHECK_EQ(t.counters.length_errors, 1u);
    PN_CHECK_EQ(t.frames, 2u);
    /* ...and the next one is received. */
    feed(&rx, &t, ref_status_wire, sizeof ref_status_wire);
    PN_CHECK_EQ(t.frames, 3u);
    PN_CHECK_EQ(t.rejects, 4u);
}

static void test_rx_receive_limit(void)
{
    uint8_t chunk[PN_RX_MAX_ENCODED_SIZE + 2u];
    pn_rx_t rx;
    rx_tally_t t;

    /* Exactly 32 bytes between delimiters are stored and decoded; here they
     * decode to 31 bytes that fail the CRC. */
    pn_rx_init(&rx, PN_RECEIVER_HOST);
    memset(&t, 0, sizeof t);
    memset(chunk, 0x01, sizeof chunk);
    chunk[0] = 0x20u; /* one block: 31 data bytes */
    chunk[PN_RX_MAX_ENCODED_SIZE] = 0x00u;
    feed(&rx, &t, chunk, PN_RX_MAX_ENCODED_SIZE + 1u);
    PN_CHECK_EQ(t.rejects, 1u);
    PN_CHECK_EQ(t.last_reason, PN_REJECT_CRC);

    /* 33 bytes are one too many, whatever they contain. */
    memset(&t, 0, sizeof t);
    memset(chunk, 0x01, sizeof chunk);
    chunk[0] = 0x21u;
    chunk[PN_RX_MAX_ENCODED_SIZE + 1u] = 0x00u;
    feed(&rx, &t, chunk, PN_RX_MAX_ENCODED_SIZE + 2u);
    PN_CHECK_EQ(t.rejects, 1u);
    PN_CHECK_EQ(t.last_reason, PN_REJECT_OVERFLOW);
    PN_CHECK_EQ(t.frames, 0u);
}

/* COBS-encodes a hand-made raw frame and appends the delimiter. The COBS
 * encoder has its own tests (test_cobs.c). Returns the wire length. */
static size_t wire_from_raw(const uint8_t *raw, size_t raw_len, uint8_t *wire, size_t wire_cap)
{
    size_t enc_len = 0u;

    PN_CHECK_EQ(pn_cobs_encode(raw, raw_len, wire, wire_cap - 1u, &enc_len), PN_COBS_OK);
    wire[enc_len] = 0x00u;
    return enc_len + 1u;
}

static void test_rx_classifies_rejects(void)
{
    uint8_t raw[PN_RX_MAX_DECODED_SIZE];
    uint8_t wire[PN_RX_MAX_ENCODED_SIZE + 1u];
    pn_rx_t rx;
    rx_tally_t t;

    pn_rx_init(&rx, PN_RECEIVER_NODE);
    memset(&t, 0, sizeof t);

    /* CRC error: flip one payload bit of a reference frame on the wire. */
    memcpy(wire, ref_host_heartbeat_wire, sizeof ref_host_heartbeat_wire);
    wire[5] = (uint8_t)(wire[5] ^ 0x02u);
    feed(&rx, &t, wire, sizeof ref_host_heartbeat_wire);
    PN_CHECK_EQ(t.last_reason, PN_REJECT_CRC);

    /* Unknown version with a valid CRC. */
    memcpy(raw, ref_host_heartbeat_raw, sizeof ref_host_heartbeat_raw);
    raw[0] = 0x02u;
    seal(raw, sizeof ref_host_heartbeat_raw);
    feed(&rx, &t, wire, wire_from_raw(raw, sizeof ref_host_heartbeat_raw, wire, sizeof wire));
    PN_CHECK_EQ(t.last_reason, PN_REJECT_VERSION);

    /* Unknown frame type with a valid CRC and version. */
    memcpy(raw, ref_host_heartbeat_raw, sizeof ref_host_heartbeat_raw);
    raw[1] = 0x7Eu;
    seal(raw, sizeof ref_host_heartbeat_raw);
    feed(&rx, &t, wire, wire_from_raw(raw, sizeof ref_host_heartbeat_raw, wire, sizeof wire));
    PN_CHECK_EQ(t.last_reason, PN_REJECT_TYPE);

    /* Known type with the wrong payload size (HELLO_REQ carrying 2 bytes). */
    memcpy(raw, ref_host_heartbeat_raw, sizeof ref_host_heartbeat_raw);
    raw[1] = (uint8_t)PN_FRAME_HELLO_REQ;
    seal(raw, sizeof ref_host_heartbeat_raw);
    feed(&rx, &t, wire, wire_from_raw(raw, sizeof ref_host_heartbeat_raw, wire, sizeof wire));
    PN_CHECK_EQ(t.last_reason, PN_REJECT_LENGTH);

    /* A heartbeat far longer than any v1 frame (25 payload bytes, valid
     * CRC) still fits the receive limit and is a length error. */
    memset(raw, 0x11, sizeof raw);
    raw[0] = 0x01u;
    raw[1] = (uint8_t)PN_FRAME_HOST_HEARTBEAT;
    seal(raw, sizeof raw);
    feed(&rx, &t, wire, wire_from_raw(raw, sizeof raw, wire, sizeof wire));
    PN_CHECK_EQ(t.last_reason, PN_REJECT_LENGTH);

    /* Undefined host_state. */
    memcpy(raw, ref_host_heartbeat_raw, sizeof ref_host_heartbeat_raw);
    raw[4] = 0x04u;
    seal(raw, sizeof ref_host_heartbeat_raw);
    feed(&rx, &t, wire, wire_from_raw(raw, sizeof ref_host_heartbeat_raw, wire, sizeof wire));
    PN_CHECK_EQ(t.last_reason, PN_REJECT_FIELD);

    /* Too short to be a frame: three decoded bytes. */
    {
        static const uint8_t tiny[] = {0x04, 0x01, 0x10, 0x05, 0x00};

        feed(&rx, &t, tiny, sizeof tiny);
    }
    PN_CHECK_EQ(t.last_reason, PN_REJECT_TOO_SHORT);

    PN_CHECK_EQ(t.frames, 0u);
    PN_CHECK_EQ(t.rejects, 7u);
    PN_CHECK_EQ(t.counters.crc_errors, 1u);
    PN_CHECK_EQ(t.counters.version_errors, 1u);
    PN_CHECK_EQ(t.counters.type_errors, 1u);
    PN_CHECK_EQ(t.counters.length_errors, 3u);
    PN_CHECK_EQ(t.counters.field_errors, 1u);
    PN_CHECK_EQ(t.counters.cobs_errors, 0u);
}

static void test_rx_back_to_back_frames_split_arbitrarily(void)
{
    uint8_t stream[4u * PN_MAX_WIRE_FRAME_SIZE];
    size_t len = 0u;
    size_t split;

    memcpy(&stream[len], ref_hello_wire, sizeof ref_hello_wire);
    len += sizeof ref_hello_wire;
    memcpy(&stream[len], ref_event_wire, sizeof ref_event_wire);
    len += sizeof ref_event_wire;
    memcpy(&stream[len], ref_status_wire, sizeof ref_status_wire);
    len += sizeof ref_status_wire;
    memcpy(&stream[len], ref_status_zeros_wire, sizeof ref_status_zeros_wire);
    len += sizeof ref_status_zeros_wire;

    /* The result must not depend on how the bytes are grouped on arrival. */
    for (split = 0u; split <= len; split++) {
        pn_rx_t rx;
        rx_tally_t t;

        pn_rx_init(&rx, PN_RECEIVER_HOST);
        memset(&t, 0, sizeof t);
        feed(&rx, &t, stream, split);
        feed(&rx, &t, &stream[split], len - split);
        PN_CHECK_EQ(t.frames, 4u);
        PN_CHECK_EQ(t.rejects, 0u);
        PN_CHECK_EQ(t.last.type, PN_FRAME_STATUS);
        PN_CHECK_EQ(t.last.seq, 0u);
    }
}

int main(void)
{
    PN_RUN(test_status_bytes);
    PN_RUN(test_event_bytes);
    PN_RUN(test_hello_bytes);
    PN_RUN(test_host_heartbeat_bytes);
    PN_RUN(test_hello_req_bytes);
    PN_RUN(test_constants_match_specification);
    PN_RUN(test_build_rejects_unknown_type);
    PN_RUN(test_parse_rejects_bad_sizes);
    PN_RUN(test_parse_rejects_bad_crc);
    PN_RUN(test_parse_rejects_unknown_version);
    PN_RUN(test_parse_rejects_unknown_or_misdirected_type);
    PN_RUN(test_parse_rejects_undefined_field_values);
    PN_RUN(test_parse_check_order);
    PN_RUN(test_reject_counters);
    PN_RUN(test_rx_decodes_every_reference_frame);
    PN_RUN(test_rx_ignores_empty_frames);
    PN_RUN(test_rx_resynchronizes_after_garbage);
    PN_RUN(test_rx_receive_limit);
    PN_RUN(test_rx_classifies_rejects);
    PN_RUN(test_rx_back_to_back_frames_split_arbitrarily);
    return pn_test_finish();
}
