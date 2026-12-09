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
    PN_CHECK_EQ(pn_frame_parse(ref_status_raw, sizeof ref_status_raw, &parsed), PN_PARSE_OK);
    PN_CHECK_EQ(parsed.type, PN_FRAME_STATUS);
    PN_CHECK_EQ(parsed.seq, 0x1234u);
    PN_CHECK_EQ(parsed.payload.status.uptime_ms, 0x01020304u);
    PN_CHECK_EQ(parsed.payload.status.inputs, 0x05u);
    PN_CHECK_EQ(parsed.payload.status.flags, 0x02u);
    PN_CHECK_EQ(parsed.payload.status.led_state, 2u);
    PN_CHECK_EQ(parsed.payload.status.reserved, 0u);
}

static void test_event_bytes(void)
{
    const pn_frame_t f = make_event(0xFFFFu, 0xFFFFFFFEu, (uint8_t)PN_EVENT_STOP_ASSERTED,
                                    (uint8_t)PN_INPUT_STOP_ASSERTED,
                                    (uint8_t)PN_FLAG_WATCHDOG_RESET);
    pn_frame_t parsed;

    check_bytes(&f, ref_event_raw, sizeof ref_event_raw, ref_event_wire, sizeof ref_event_wire);

    memset(&parsed, 0xEE, sizeof parsed);
    PN_CHECK_EQ(pn_frame_parse(ref_event_raw, sizeof ref_event_raw, &parsed), PN_PARSE_OK);
    PN_CHECK_EQ(parsed.type, PN_FRAME_EVENT);
    PN_CHECK_EQ(parsed.seq, 0xFFFFu);
    PN_CHECK_EQ(parsed.payload.event.uptime_ms, 0xFFFFFFFEu);
    PN_CHECK_EQ(parsed.payload.event.event_code, 0x03u);
    PN_CHECK_EQ(parsed.payload.event.inputs, 0x02u);
    PN_CHECK_EQ(parsed.payload.event.flags, 0x01u);
    PN_CHECK_EQ(parsed.payload.event.reserved, 0u);
}

static void test_hello_bytes(void)
{
    const pn_frame_t f = make_hello(0u, 0u, 1u, 0u, 2u, 0x89ABCDEFu);
    pn_frame_t parsed;

    check_bytes(&f, ref_hello_raw, sizeof ref_hello_raw, ref_hello_wire, sizeof ref_hello_wire);

    memset(&parsed, 0xEE, sizeof parsed);
    PN_CHECK_EQ(pn_frame_parse(ref_hello_raw, sizeof ref_hello_raw, &parsed), PN_PARSE_OK);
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
    PN_CHECK_EQ(pn_frame_parse(ref_host_heartbeat_raw, sizeof ref_host_heartbeat_raw, &parsed),
                PN_PARSE_OK);
    PN_CHECK_EQ(parsed.type, PN_FRAME_HOST_HEARTBEAT);
    PN_CHECK_EQ(parsed.seq, 0x00FFu);
    PN_CHECK_EQ(parsed.payload.host_heartbeat.host_state, 1u);
    PN_CHECK_EQ(parsed.payload.host_heartbeat.reserved, 0u);
}

static void test_hello_req_bytes(void)
{
    const pn_frame_t f = make_hello_req(0x0100u);
    pn_frame_t parsed;

    check_bytes(&f, ref_hello_req_raw, sizeof ref_hello_req_raw, ref_hello_req_wire,
                sizeof ref_hello_req_wire);

    memset(&parsed, 0xEE, sizeof parsed);
    PN_CHECK_EQ(pn_frame_parse(ref_hello_req_raw, sizeof ref_hello_req_raw, &parsed),
                PN_PARSE_OK);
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
    PN_CHECK_EQ(PN_MAX_ENCODED_FRAME_SIZE, 15u);
    PN_CHECK_EQ(PN_MAX_WIRE_FRAME_SIZE, 16u);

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

static void test_reserved_bytes_are_sent_as_zero(void)
{
    pn_frame_t f = make_status(0x1234u, 0x01020304u, 0x05u, 0x02u, 2u);
    uint8_t raw[PN_MAX_RAW_FRAME_SIZE];

    f.payload.status.reserved = 0xAAu;
    PN_CHECK_EQ(pn_frame_build(&f, raw, sizeof raw), sizeof ref_status_raw);
    PN_CHECK_MEM_EQ(raw, ref_status_raw, sizeof ref_status_raw);

    f = make_event(0xFFFFu, 0xFFFFFFFEu, 0x03u, 0x02u, 0x01u);
    f.payload.event.reserved = 0xAAu;
    PN_CHECK_EQ(pn_frame_build(&f, raw, sizeof raw), sizeof ref_event_raw);
    PN_CHECK_MEM_EQ(raw, ref_event_raw, sizeof ref_event_raw);

    f = make_host_heartbeat(0x00FFu, 1u);
    f.payload.host_heartbeat.reserved = 0xAAu;
    PN_CHECK_EQ(pn_frame_build(&f, raw, sizeof raw), sizeof ref_host_heartbeat_raw);
    PN_CHECK_MEM_EQ(raw, ref_host_heartbeat_raw, sizeof ref_host_heartbeat_raw);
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

static void expect_parse(const uint8_t *raw, size_t len, pn_parse_result_t expected)
{
    pn_frame_t out;
    pn_frame_t untouched;

    memset(&out, 0xEE, sizeof out);
    memset(&untouched, 0xEE, sizeof untouched);
    PN_CHECK_EQ(pn_frame_parse(raw, len, &out), expected);
    if (expected != PN_PARSE_OK) {
        /* On error the output must be left untouched. */
        PN_CHECK(memcmp(&out, &untouched, sizeof out) == 0);
    }
}

static void test_parse_rejects_bad_sizes(void)
{
    uint8_t raw[32];
    size_t len;

    /* Shorter than header + CRC. */
    memset(raw, 0x01, sizeof raw);
    for (len = 0u; len < PN_MIN_RAW_FRAME_SIZE; len++) {
        expect_parse(raw, len, PN_PARSE_ERR_SIZE);
    }

    /* Longer than any v1 frame, even with a valid CRC. */
    memset(raw, 0, sizeof raw);
    raw[0] = 0x01u;
    raw[1] = (uint8_t)PN_FRAME_STATUS;
    seal(raw, 15u);
    expect_parse(raw, 15u, PN_PARSE_ERR_SIZE);
    seal(raw, 32u);
    expect_parse(raw, 32u, PN_PARSE_ERR_SIZE);

    /* Valid CRC, version and type, but the payload size does not match. */
    for (len = PN_MIN_RAW_FRAME_SIZE; len <= PN_MAX_RAW_FRAME_SIZE; len++) {
        memset(raw, 0, sizeof raw);
        raw[0] = 0x01u;
        raw[1] = (uint8_t)PN_FRAME_STATUS;
        seal(raw, len);
        expect_parse(raw, len, (len == 14u) ? PN_PARSE_OK : PN_PARSE_ERR_SIZE);

        raw[1] = (uint8_t)PN_FRAME_HOST_HEARTBEAT;
        seal(raw, len);
        expect_parse(raw, len, (len == 8u) ? PN_PARSE_OK : PN_PARSE_ERR_SIZE);

        raw[1] = (uint8_t)PN_FRAME_HELLO_REQ;
        seal(raw, len);
        expect_parse(raw, len, (len == 6u) ? PN_PARSE_OK : PN_PARSE_ERR_SIZE);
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
        expect_parse(raw, sizeof ref_status_raw, PN_PARSE_ERR_CRC);
    }
    for (bit = 0u; bit < (sizeof ref_host_heartbeat_raw * 8u); bit++) {
        memcpy(raw, ref_host_heartbeat_raw, sizeof ref_host_heartbeat_raw);
        raw[bit / 8u] = (uint8_t)(raw[bit / 8u] ^ (uint8_t)(1u << (bit % 8u)));
        expect_parse(raw, sizeof ref_host_heartbeat_raw, PN_PARSE_ERR_CRC);
    }

    /* CRC bytes swapped (big-endian instead of little-endian). */
    memcpy(raw, ref_status_raw, sizeof ref_status_raw);
    raw[12] = ref_status_raw[13];
    raw[13] = ref_status_raw[12];
    expect_parse(raw, sizeof ref_status_raw, PN_PARSE_ERR_CRC);
}

static void test_parse_rejects_unknown_version(void)
{
    uint8_t raw[PN_MAX_RAW_FRAME_SIZE];
    unsigned version;

    for (version = 0u; version < 256u; version++) {
        memcpy(raw, ref_host_heartbeat_raw, sizeof ref_host_heartbeat_raw);
        raw[0] = (uint8_t)version;
        seal(raw, sizeof ref_host_heartbeat_raw);
        expect_parse(raw, sizeof ref_host_heartbeat_raw,
                     (version == 1u) ? PN_PARSE_OK : PN_PARSE_ERR_VERSION);
    }
}

static void test_parse_rejects_unknown_type(void)
{
    uint8_t raw[PN_MAX_RAW_FRAME_SIZE];
    unsigned type;

    for (type = 0u; type < 256u; type++) {
        const bool known = (type == 0x01u) || (type == 0x02u) || (type == 0x03u) ||
                           (type == 0x10u) || (type == 0x11u);

        if (known) {
            continue;
        }
        memcpy(raw, ref_status_raw, sizeof ref_status_raw);
        raw[1] = (uint8_t)type;
        seal(raw, sizeof ref_status_raw);
        expect_parse(raw, sizeof ref_status_raw, PN_PARSE_ERR_TYPE);
    }
}

static void test_parse_error_precedence(void)
{
    uint8_t raw[PN_MAX_RAW_FRAME_SIZE];

    /* Bad CRC wins over a bad version, a bad type and a bad payload size. */
    memset(raw, 0x55, sizeof raw);
    expect_parse(raw, 9u, PN_PARSE_ERR_CRC);

    /* With a valid CRC, a bad version wins over a bad type and size. */
    memset(raw, 0x55, sizeof raw);
    raw[0] = 0x02u;
    raw[1] = 0x77u;
    seal(raw, 9u);
    expect_parse(raw, 9u, PN_PARSE_ERR_VERSION);

    /* With a valid CRC and version, an unknown type is reported as such
     * (its expected size is unknown). */
    raw[0] = 0x01u;
    seal(raw, 9u);
    expect_parse(raw, 9u, PN_PARSE_ERR_TYPE);

    /* Total size out of range wins over everything. */
    expect_parse(raw, 5u, PN_PARSE_ERR_SIZE);
}

/* ------------------------------------------------------------------------ */
/* Stream receiver                                                           */
/* ------------------------------------------------------------------------ */

typedef struct {
    unsigned frames;
    unsigned err_cobs;
    unsigned err_size;
    unsigned err_crc;
    unsigned err_version;
    unsigned err_type;
    pn_frame_t last;
} rx_tally_t;

static void feed(pn_rx_t *rx, rx_tally_t *tally, const uint8_t *data, size_t len)
{
    size_t i;

    for (i = 0u; i < len; i++) {
        pn_frame_t frame;

        switch (pn_rx_push(rx, data[i], &frame)) {
        case PN_RX_NONE:
            break;
        case PN_RX_FRAME:
            tally->frames++;
            tally->last = frame;
            break;
        case PN_RX_ERR_COBS:
            tally->err_cobs++;
            break;
        case PN_RX_ERR_SIZE:
            tally->err_size++;
            break;
        case PN_RX_ERR_CRC:
            tally->err_crc++;
            break;
        case PN_RX_ERR_VERSION:
            tally->err_version++;
            break;
        case PN_RX_ERR_TYPE:
            tally->err_type++;
            break;
        default:
            PN_CHECK(0);
            break;
        }
    }
}

static unsigned tally_errors(const rx_tally_t *t)
{
    return t->err_cobs + t->err_size + t->err_crc + t->err_version + t->err_type;
}

static void test_rx_decodes_every_reference_frame(void)
{
    pn_rx_t rx;
    rx_tally_t t;

    pn_rx_init(&rx);
    memset(&t, 0, sizeof t);

    feed(&rx, &t, ref_status_wire, sizeof ref_status_wire);
    PN_CHECK_EQ(t.frames, 1u);
    PN_CHECK_EQ(t.last.type, PN_FRAME_STATUS);
    PN_CHECK_EQ(t.last.seq, 0x1234u);
    PN_CHECK_EQ(t.last.payload.status.uptime_ms, 0x01020304u);

    feed(&rx, &t, ref_status_zeros_wire, sizeof ref_status_zeros_wire);
    PN_CHECK_EQ(t.frames, 2u);
    PN_CHECK_EQ(t.last.payload.status.uptime_ms, 0u);

    feed(&rx, &t, ref_event_wire, sizeof ref_event_wire);
    PN_CHECK_EQ(t.frames, 3u);
    PN_CHECK_EQ(t.last.type, PN_FRAME_EVENT);
    PN_CHECK_EQ(t.last.payload.event.event_code, PN_EVENT_STOP_ASSERTED);

    feed(&rx, &t, ref_hello_wire, sizeof ref_hello_wire);
    PN_CHECK_EQ(t.frames, 4u);
    PN_CHECK_EQ(t.last.type, PN_FRAME_HELLO);
    PN_CHECK_EQ(t.last.payload.hello.device_serial, 0x89ABCDEFu);

    feed(&rx, &t, ref_host_heartbeat_wire, sizeof ref_host_heartbeat_wire);
    PN_CHECK_EQ(t.frames, 5u);
    PN_CHECK_EQ(t.last.type, PN_FRAME_HOST_HEARTBEAT);
    PN_CHECK_EQ(t.last.payload.host_heartbeat.host_state, PN_HOST_SESSION_ACTIVE);

    feed(&rx, &t, ref_hello_req_wire, sizeof ref_hello_req_wire);
    PN_CHECK_EQ(t.frames, 6u);
    PN_CHECK_EQ(t.last.type, PN_FRAME_HELLO_REQ);
    PN_CHECK_EQ(t.last.seq, 0x0100u);

    PN_CHECK_EQ(tally_errors(&t), 0u);
}

static void test_rx_ignores_empty_frames(void)
{
    static const uint8_t zeros[5] = {0, 0, 0, 0, 0};
    pn_rx_t rx;
    rx_tally_t t;

    pn_rx_init(&rx);
    memset(&t, 0, sizeof t);
    feed(&rx, &t, zeros, sizeof zeros);
    feed(&rx, &t, ref_hello_req_wire, sizeof ref_hello_req_wire);
    feed(&rx, &t, zeros, sizeof zeros);
    feed(&rx, &t, ref_host_heartbeat_wire, sizeof ref_host_heartbeat_wire);
    PN_CHECK_EQ(t.frames, 2u);
    PN_CHECK_EQ(tally_errors(&t), 0u);
}

static void test_rx_resynchronizes_after_garbage(void)
{
    static const uint8_t short_garbage[] = {0x55, 0xAA, 0x12, 0x00};
    static const uint8_t bad_cobs[] = {0x09, 0x11, 0x22, 0x00};
    uint8_t long_garbage[100];
    unsigned cobs_errors_before;
    pn_rx_t rx;
    rx_tally_t t;

    pn_rx_init(&rx);
    memset(&t, 0, sizeof t);

    /* The receiver starts in the middle of a frame: the tail of a valid
     * frame is not a valid frame, the next whole one is. */
    feed(&rx, &t, &ref_status_wire[5], sizeof ref_status_wire - 5u);
    PN_CHECK_EQ(t.frames, 0u);
    PN_CHECK_EQ(tally_errors(&t), 1u);
    feed(&rx, &t, ref_host_heartbeat_wire, sizeof ref_host_heartbeat_wire);
    PN_CHECK_EQ(t.frames, 1u);

    /* Short garbage ended by a delimiter: one error, then in sync. */
    feed(&rx, &t, short_garbage, sizeof short_garbage);
    PN_CHECK_EQ(tally_errors(&t), 2u);
    feed(&rx, &t, ref_hello_req_wire, sizeof ref_hello_req_wire);
    PN_CHECK_EQ(t.frames, 2u);

    /* A code byte that points past the end of the chunk. */
    cobs_errors_before = t.err_cobs;
    feed(&rx, &t, bad_cobs, sizeof bad_cobs);
    PN_CHECK_EQ(t.err_cobs, cobs_errors_before + 1u);
    PN_CHECK_EQ(tally_errors(&t), 3u);

    /* 100 non-zero bytes without a delimiter: exactly one size error, and
     * only when the delimiter finally arrives. */
    memset(long_garbage, 0x7F, sizeof long_garbage);
    feed(&rx, &t, long_garbage, sizeof long_garbage);
    PN_CHECK_EQ(t.err_size, 0u);
    PN_CHECK_EQ(t.frames, 2u);
    /* A valid frame glued to the garbage is lost with it... */
    feed(&rx, &t, ref_hello_req_wire, sizeof ref_hello_req_wire);
    PN_CHECK_EQ(t.err_size, 1u);
    PN_CHECK_EQ(t.frames, 2u);
    /* ...and the next one is received. */
    feed(&rx, &t, ref_hello_req_wire, sizeof ref_hello_req_wire);
    PN_CHECK_EQ(t.frames, 3u);
}

static void test_rx_longest_accepted_chunk(void)
{
    uint8_t chunk[PN_MAX_ENCODED_FRAME_SIZE + 2u];
    pn_rx_t rx;
    rx_tally_t t;

    /* 15 encoded bytes are stored and decoded (here: a CRC error)... */
    pn_rx_init(&rx);
    memset(&t, 0, sizeof t);
    memset(chunk, 0x01, sizeof chunk);
    chunk[0] = 0x0Fu;
    chunk[PN_MAX_ENCODED_FRAME_SIZE] = 0x00u;
    feed(&rx, &t, chunk, PN_MAX_ENCODED_FRAME_SIZE + 1u);
    PN_CHECK_EQ(t.err_crc, 1u);
    PN_CHECK_EQ(tally_errors(&t), 1u);

    /* ...and 16 are one byte too many for any v1 frame. */
    memset(&t, 0, sizeof t);
    memset(chunk, 0x01, sizeof chunk);
    chunk[0] = 0x10u;
    chunk[PN_MAX_ENCODED_FRAME_SIZE + 1u] = 0x00u;
    feed(&rx, &t, chunk, PN_MAX_ENCODED_FRAME_SIZE + 2u);
    PN_CHECK_EQ(t.err_size, 1u);
    PN_CHECK_EQ(tally_errors(&t), 1u);
}

/* COBS-encodes a hand-made raw frame and appends the delimiter. The COBS
 * encoder has its own tests (test_cobs.c). Returns the wire length. */
static size_t wire_from_raw(const uint8_t *raw, size_t raw_len, uint8_t *wire)
{
    size_t enc_len = 0u;

    PN_CHECK_EQ(pn_cobs_encode(raw, raw_len, wire, PN_MAX_ENCODED_FRAME_SIZE, &enc_len),
                PN_COBS_OK);
    wire[enc_len] = 0x00u;
    return enc_len + 1u;
}

static void test_rx_classifies_errors(void)
{
    uint8_t raw[PN_MAX_RAW_FRAME_SIZE];
    uint8_t wire[PN_MAX_WIRE_FRAME_SIZE];
    pn_rx_t rx;
    rx_tally_t t;

    pn_rx_init(&rx);
    memset(&t, 0, sizeof t);

    /* CRC error: flip one payload bit of a reference frame on the wire. */
    memcpy(wire, ref_host_heartbeat_wire, sizeof ref_host_heartbeat_wire);
    wire[5] = (uint8_t)(wire[5] ^ 0x02u);
    feed(&rx, &t, wire, sizeof ref_host_heartbeat_wire);
    PN_CHECK_EQ(t.err_crc, 1u);

    /* Unknown version with a valid CRC. */
    memcpy(raw, ref_host_heartbeat_raw, sizeof ref_host_heartbeat_raw);
    raw[0] = 0x02u;
    seal(raw, sizeof ref_host_heartbeat_raw);
    feed(&rx, &t, wire, wire_from_raw(raw, sizeof ref_host_heartbeat_raw, wire));
    PN_CHECK_EQ(t.err_version, 1u);

    /* Unknown frame type with a valid CRC and version. */
    memcpy(raw, ref_host_heartbeat_raw, sizeof ref_host_heartbeat_raw);
    raw[1] = 0x7Eu;
    seal(raw, sizeof ref_host_heartbeat_raw);
    feed(&rx, &t, wire, wire_from_raw(raw, sizeof ref_host_heartbeat_raw, wire));
    PN_CHECK_EQ(t.err_type, 1u);

    /* Known type with the wrong payload size (HELLO_REQ carrying 2 bytes). */
    memcpy(raw, ref_host_heartbeat_raw, sizeof ref_host_heartbeat_raw);
    raw[1] = (uint8_t)PN_FRAME_HELLO_REQ;
    seal(raw, sizeof ref_host_heartbeat_raw);
    feed(&rx, &t, wire, wire_from_raw(raw, sizeof ref_host_heartbeat_raw, wire));
    PN_CHECK_EQ(t.err_size, 1u);

    /* Too short to be a frame: three decoded bytes. */
    {
        static const uint8_t tiny[] = {0x04, 0x01, 0x10, 0x05, 0x00};

        feed(&rx, &t, tiny, sizeof tiny);
    }
    PN_CHECK_EQ(t.err_size, 2u);

    PN_CHECK_EQ(t.err_cobs, 0u);
    PN_CHECK_EQ(t.frames, 0u);
    PN_CHECK_EQ(tally_errors(&t), 5u);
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
    memcpy(&stream[len], ref_hello_req_wire, sizeof ref_hello_req_wire);
    len += sizeof ref_hello_req_wire;

    /* The result must not depend on how the bytes are grouped on arrival. */
    for (split = 0u; split <= len; split++) {
        pn_rx_t rx;
        rx_tally_t t;

        pn_rx_init(&rx);
        memset(&t, 0, sizeof t);
        feed(&rx, &t, stream, split);
        feed(&rx, &t, &stream[split], len - split);
        PN_CHECK_EQ(t.frames, 4u);
        PN_CHECK_EQ(tally_errors(&t), 0u);
        PN_CHECK_EQ(t.last.type, PN_FRAME_HELLO_REQ);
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
    PN_RUN(test_reserved_bytes_are_sent_as_zero);
    PN_RUN(test_build_rejects_unknown_type);
    PN_RUN(test_parse_rejects_bad_sizes);
    PN_RUN(test_parse_rejects_bad_crc);
    PN_RUN(test_parse_rejects_unknown_version);
    PN_RUN(test_parse_rejects_unknown_type);
    PN_RUN(test_parse_error_precedence);
    PN_RUN(test_rx_decodes_every_reference_frame);
    PN_RUN(test_rx_ignores_empty_frames);
    PN_RUN(test_rx_resynchronizes_after_garbage);
    PN_RUN(test_rx_longest_accepted_chunk);
    PN_RUN(test_rx_classifies_errors);
    PN_RUN(test_rx_back_to_back_frames_split_arbitrarily);
    return pn_test_finish();
}
