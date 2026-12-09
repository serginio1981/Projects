#include "pn_protocol.h"

#include <string.h>

#include "pn_cobs.h"
#include "pn_crc16.h"

/* Compile-time checks (C99 has no static assertion). */
typedef char pn_assert_max_raw_is_14[(PN_MAX_RAW_FRAME_SIZE == 14u) ? 1 : -1];
typedef char pn_assert_wire_bound[((PN_COBS_ENCODED_MAX(PN_MAX_RAW_FRAME_SIZE) + 1u) ==
                                   PN_MAX_WIRE_FRAME_SIZE)
                                      ? 1
                                      : -1];
typedef char pn_assert_rx_holds_any_valid_frame[(PN_RX_MAX_ENCODED_SIZE >=
                                                 (PN_MAX_WIRE_FRAME_SIZE - 1u))
                                                    ? 1
                                                    : -1];
typedef char pn_assert_rx_len_fits_u8[(PN_RX_MAX_ENCODED_SIZE <= 255u) ? 1 : -1];

static void put_u16_le(uint8_t *p, uint16_t v)
{
    p[0] = (uint8_t)(v & 0xFFu);
    p[1] = (uint8_t)((v >> 8) & 0xFFu);
}

static void put_u32_le(uint8_t *p, uint32_t v)
{
    p[0] = (uint8_t)(v & 0xFFu);
    p[1] = (uint8_t)((v >> 8) & 0xFFu);
    p[2] = (uint8_t)((v >> 16) & 0xFFu);
    p[3] = (uint8_t)((v >> 24) & 0xFFu);
}

static uint16_t get_u16_le(const uint8_t *p)
{
    return (uint16_t)((uint16_t)p[0] | (uint16_t)((uint16_t)p[1] << 8));
}

static uint32_t get_u32_le(const uint8_t *p)
{
    return (uint32_t)p[0] | ((uint32_t)p[1] << 8) | ((uint32_t)p[2] << 16) |
           ((uint32_t)p[3] << 24);
}

static void sat_inc(uint32_t *counter)
{
    if (*counter != UINT32_MAX) {
        (*counter)++;
    }
}

void pn_reject_count(pn_reject_counters_t *counters, pn_reject_t reason)
{
    switch (reason) {
    case PN_REJECT_NONE:
        break;
    case PN_REJECT_COBS:
        sat_inc(&counters->cobs_errors);
        break;
    case PN_REJECT_OVERFLOW:
    case PN_REJECT_TOO_SHORT:
    case PN_REJECT_LENGTH:
        sat_inc(&counters->length_errors);
        break;
    case PN_REJECT_CRC:
        sat_inc(&counters->crc_errors);
        break;
    case PN_REJECT_VERSION:
        sat_inc(&counters->version_errors);
        break;
    case PN_REJECT_TYPE:
        sat_inc(&counters->type_errors);
        break;
    case PN_REJECT_FIELD:
        sat_inc(&counters->field_errors);
        break;
    default:
        break;
    }
}

bool pn_frame_payload_size(uint8_t frame_type, size_t *size)
{
    switch (frame_type) {
    case PN_FRAME_STATUS:
        *size = PN_PAYLOAD_SIZE_STATUS;
        return true;
    case PN_FRAME_EVENT:
        *size = PN_PAYLOAD_SIZE_EVENT;
        return true;
    case PN_FRAME_HELLO:
        *size = PN_PAYLOAD_SIZE_HELLO;
        return true;
    case PN_FRAME_HOST_HEARTBEAT:
        *size = PN_PAYLOAD_SIZE_HOST_HEARTBEAT;
        return true;
    case PN_FRAME_HELLO_REQ:
        *size = PN_PAYLOAD_SIZE_HELLO_REQ;
        return true;
    default:
        return false;
    }
}

static bool type_accepted_by(uint8_t frame_type, pn_receiver_t receiver)
{
    switch (frame_type) {
    case PN_FRAME_STATUS:
    case PN_FRAME_EVENT:
    case PN_FRAME_HELLO:
        return receiver == PN_RECEIVER_HOST;
    case PN_FRAME_HOST_HEARTBEAT:
    case PN_FRAME_HELLO_REQ:
        return receiver == PN_RECEIVER_NODE;
    default:
        return false;
    }
}

size_t pn_frame_build(const pn_frame_t *frame, uint8_t *raw, size_t raw_cap)
{
    size_t payload_size = 0u;
    size_t total;
    uint8_t *p;

    if (!pn_frame_payload_size(frame->type, &payload_size)) {
        return 0u;
    }
    total = PN_HEADER_SIZE + payload_size + PN_CRC_SIZE;
    if (raw_cap < total) {
        return 0u;
    }

    raw[0] = (uint8_t)PN_PROTO_VERSION;
    raw[1] = frame->type;
    put_u16_le(&raw[2], frame->seq);
    p = &raw[PN_HEADER_SIZE];

    switch (frame->type) {
    case PN_FRAME_STATUS:
        put_u32_le(&p[0], frame->payload.status.uptime_ms);
        p[4] = frame->payload.status.inputs;
        p[5] = frame->payload.status.flags;
        p[6] = frame->payload.status.led_state;
        p[7] = 0u; /* reserved */
        break;
    case PN_FRAME_EVENT:
        put_u32_le(&p[0], frame->payload.event.uptime_ms);
        p[4] = frame->payload.event.event_code;
        p[5] = frame->payload.event.inputs;
        p[6] = frame->payload.event.flags;
        p[7] = 0u; /* reserved */
        break;
    case PN_FRAME_HELLO:
        p[0] = frame->payload.hello.fw_major;
        p[1] = frame->payload.hello.fw_minor;
        p[2] = frame->payload.hello.fw_patch;
        p[3] = frame->payload.hello.hw_rev;
        put_u32_le(&p[4], frame->payload.hello.device_serial);
        break;
    case PN_FRAME_HOST_HEARTBEAT:
        p[0] = frame->payload.host_heartbeat.host_state;
        p[1] = 0u; /* reserved */
        break;
    default: /* PN_FRAME_HELLO_REQ: no payload */
        break;
    }

    put_u16_le(&raw[PN_HEADER_SIZE + payload_size],
               pn_crc16(raw, PN_HEADER_SIZE + payload_size));
    return total;
}

pn_reject_t pn_frame_parse(const uint8_t *raw, size_t raw_len, pn_receiver_t receiver,
                           pn_frame_t *out)
{
    size_t payload_size = 0u;
    size_t body_len;
    const uint8_t *p;
    pn_frame_t f;

    if (raw_len < PN_MIN_RAW_FRAME_SIZE) {
        return PN_REJECT_TOO_SHORT;
    }
    body_len = raw_len - PN_CRC_SIZE;
    if (pn_crc16(raw, body_len) != get_u16_le(&raw[body_len])) {
        return PN_REJECT_CRC;
    }
    if (raw[0] != PN_PROTO_VERSION) {
        return PN_REJECT_VERSION;
    }
    if (!type_accepted_by(raw[1], receiver) || !pn_frame_payload_size(raw[1], &payload_size)) {
        return PN_REJECT_TYPE;
    }
    if (body_len != (PN_HEADER_SIZE + payload_size)) {
        return PN_REJECT_LENGTH;
    }

    memset(&f, 0, sizeof f);
    f.type = raw[1];
    f.seq = get_u16_le(&raw[2]);
    p = &raw[PN_HEADER_SIZE];

    switch (f.type) {
    case PN_FRAME_STATUS:
        f.payload.status.uptime_ms = get_u32_le(&p[0]);
        f.payload.status.inputs = p[4];
        f.payload.status.flags = p[5];
        f.payload.status.led_state = p[6];
        if (((p[4] & (uint8_t)~PN_INPUT_MASK) != 0u) || ((p[5] & (uint8_t)~PN_FLAG_MASK) != 0u) ||
            (p[6] > PN_LED_STOPPED_OR_FAULT) || (p[7] != 0u)) {
            return PN_REJECT_FIELD;
        }
        break;
    case PN_FRAME_EVENT:
        f.payload.event.uptime_ms = get_u32_le(&p[0]);
        f.payload.event.event_code = p[4];
        f.payload.event.inputs = p[5];
        f.payload.event.flags = p[6];
        if ((p[4] < PN_EVENT_CLUTCH_DOWN) || (p[4] > PN_EVENT_BOOT) ||
            ((p[5] & (uint8_t)~PN_INPUT_MASK) != 0u) || ((p[6] & (uint8_t)~PN_FLAG_MASK) != 0u) ||
            (p[7] != 0u)) {
            return PN_REJECT_FIELD;
        }
        break;
    case PN_FRAME_HELLO:
        f.payload.hello.fw_major = p[0];
        f.payload.hello.fw_minor = p[1];
        f.payload.hello.fw_patch = p[2];
        f.payload.hello.hw_rev = p[3];
        f.payload.hello.device_serial = get_u32_le(&p[4]);
        break;
    case PN_FRAME_HOST_HEARTBEAT:
        f.payload.host_heartbeat.host_state = p[0];
        if ((p[0] > PN_HOST_FAULT) || (p[1] != 0u)) {
            return PN_REJECT_FIELD;
        }
        break;
    default: /* PN_FRAME_HELLO_REQ: no payload */
        break;
    }

    *out = f;
    return PN_REJECT_NONE;
}

size_t pn_frame_encode_wire(const pn_frame_t *frame, uint8_t *wire, size_t wire_cap)
{
    uint8_t raw[PN_MAX_RAW_FRAME_SIZE];
    size_t raw_len;
    size_t enc_len = 0u;

    raw_len = pn_frame_build(frame, raw, sizeof raw);
    if (raw_len == 0u) {
        return 0u;
    }
    /* The encoded size of a non-empty raw frame shorter than 254 bytes is
     * raw_len + 1; one more byte is needed for the delimiter. */
    if (wire_cap < (raw_len + 2u)) {
        return 0u;
    }
    if (pn_cobs_encode(raw, raw_len, wire, wire_cap - 1u, &enc_len) != PN_COBS_OK) {
        return 0u;
    }
    wire[enc_len] = (uint8_t)PN_FRAME_DELIMITER;
    return enc_len + 1u;
}

void pn_rx_init(pn_rx_t *rx, pn_receiver_t receiver)
{
    memset(rx, 0, sizeof *rx);
    rx->receiver = receiver;
}

pn_rx_result_t pn_rx_push(pn_rx_t *rx, uint8_t byte, pn_frame_t *out, pn_reject_t *reason)
{
    uint8_t raw[PN_RX_MAX_DECODED_SIZE];
    size_t raw_len = 0u;
    size_t enc_len;
    bool overflow;
    pn_reject_t r;

    if (byte != PN_FRAME_DELIMITER) {
        if (rx->overflow) {
            return PN_RX_NONE;
        }
        if ((size_t)rx->len >= sizeof rx->buf) {
            rx->overflow = true;
            return PN_RX_NONE;
        }
        rx->buf[rx->len] = byte;
        rx->len++;
        return PN_RX_NONE;
    }

    /* Delimiter: close the current frame and resynchronize. */
    enc_len = (size_t)rx->len;
    overflow = rx->overflow;
    rx->len = 0u;
    rx->overflow = false;

    if (overflow) {
        *reason = PN_REJECT_OVERFLOW;
        return PN_RX_REJECT;
    }
    if (enc_len == 0u) {
        return PN_RX_NONE;
    }

    /* The decoded size is at most enc_len - 1, so `raw` cannot overflow;
     * any decoder error is therefore a COBS error. */
    if (pn_cobs_decode(rx->buf, enc_len, raw, sizeof raw, &raw_len) != PN_COBS_OK) {
        *reason = PN_REJECT_COBS;
        return PN_RX_REJECT;
    }

    r = pn_frame_parse(raw, raw_len, rx->receiver, out);
    if (r != PN_REJECT_NONE) {
        *reason = r;
        return PN_RX_REJECT;
    }
    return PN_RX_FRAME;
}
