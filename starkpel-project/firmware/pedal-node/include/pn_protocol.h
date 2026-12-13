#ifndef PN_PROTOCOL_H
#define PN_PROTOCOL_H

/*
 * Peripheral node serial protocol, version 1.
 *
 * Raw frame (before COBS), multi-byte fields little-endian:
 *
 *   offset  size  field
 *   0       1     proto_version (0x01)
 *   1       1     frame_type
 *   2       2     seq, u16, one wrapping counter per sender
 *   4       N     payload, fixed size per frame type
 *   4+N     2     crc16 (CRC-16/CCITT-FALSE over bytes 0 .. 4+N-1), u16 LE
 *
 * On the wire each raw frame is COBS-encoded and followed by the 0x00
 * delimiter.
 *
 * This module holds the constants, the raw frame builder and parser, the
 * wire encoder and a byte-oriented stream receiver. The receiver follows the
 * reference receiver of the shared contract vectors (contracts/vectors/
 * pedal-frames.json): same receive limit, same order of checks, same reject
 * reasons and counters. It has no state besides the pn_rx_t object owned by
 * the caller.
 */

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#define PN_PROTO_VERSION 0x01u

/* Frame types: node -> host. */
#define PN_FRAME_STATUS 0x01u
#define PN_FRAME_EVENT 0x02u
#define PN_FRAME_HELLO 0x03u
/* Frame types: host -> node. */
#define PN_FRAME_HOST_HEARTBEAT 0x10u
#define PN_FRAME_HELLO_REQ 0x11u

/* Sizes in bytes. */
#define PN_HEADER_SIZE 4u
#define PN_CRC_SIZE 2u
#define PN_PAYLOAD_SIZE_STATUS 8u
#define PN_PAYLOAD_SIZE_EVENT 8u
#define PN_PAYLOAD_SIZE_HELLO 8u
#define PN_PAYLOAD_SIZE_HOST_HEARTBEAT 2u
#define PN_PAYLOAD_SIZE_HELLO_REQ 0u
#define PN_MAX_PAYLOAD_SIZE 8u
#define PN_MIN_RAW_FRAME_SIZE (PN_HEADER_SIZE + PN_CRC_SIZE)
#define PN_MAX_RAW_FRAME_SIZE (PN_HEADER_SIZE + PN_MAX_PAYLOAD_SIZE + PN_CRC_SIZE)
/* A valid v1 frame on the wire: COBS adds one byte to any input shorter
 * than 254 bytes, and the delimiter adds another. */
#define PN_MAX_WIRE_FRAME_SIZE (PN_MAX_RAW_FRAME_SIZE + 2u)
#define PN_FRAME_DELIMITER 0x00u

/*
 * Receive limit: the largest number of bytes between two delimiters that a
 * receiver stores. A longer run is rejected as an overflow. It is larger
 * than any valid v1 frame on purpose, so that an over-long frame with a
 * valid CRC is still classified by its content.
 */
#define PN_RX_MAX_ENCODED_SIZE 32u
/* COBS-decoding n bytes yields at most n - 1 bytes. */
#define PN_RX_MAX_DECODED_SIZE (PN_RX_MAX_ENCODED_SIZE - 1u)

/* `inputs` bits. All other bits must be 0. */
#define PN_INPUT_CLUTCH_PRESSED 0x01u
#define PN_INPUT_STOP_ASSERTED 0x02u
#define PN_INPUT_AUX_PRESSED 0x04u
#define PN_INPUT_MASK 0x07u

/* `flags` bits. All other bits must be 0. */
#define PN_FLAG_WATCHDOG_RESET 0x01u
#define PN_FLAG_HOST_TIMEOUT 0x02u
#define PN_FLAG_MASK 0x03u

/* `event_code` values. */
#define PN_EVENT_CLUTCH_DOWN 0x01u
#define PN_EVENT_CLUTCH_UP 0x02u
#define PN_EVENT_STOP_ASSERTED 0x03u
#define PN_EVENT_STOP_RELEASED 0x04u
#define PN_EVENT_AUX_DOWN 0x05u
#define PN_EVENT_AUX_UP 0x06u
#define PN_EVENT_BOOT 0x07u

/* `led_state` values. */
#define PN_LED_OFF 0u
#define PN_LED_IDLE 1u
#define PN_LED_ENGAGED 2u
#define PN_LED_STOPPED_OR_FAULT 3u

/* `host_state` values. */
#define PN_HOST_IDLE 0u
#define PN_HOST_SESSION_ACTIVE 1u
#define PN_HOST_PAUSED 2u
#define PN_HOST_FAULT 3u

/* Timing of protocol v1 (provisional design targets). */
#define PN_STATUS_PERIOD_MS 20u /* STATUS heartbeat at 50 Hz */
#define PN_HOST_TIMEOUT_MS 500u /* no valid HOST_HEARTBEAT => host_timeout */

typedef struct {
    uint32_t uptime_ms;
    uint8_t inputs;
    uint8_t flags;
    uint8_t led_state;
} pn_status_t;

typedef struct {
    uint32_t uptime_ms;
    uint8_t event_code;
    uint8_t inputs; /* state after the event */
    uint8_t flags;
} pn_event_t;

typedef struct {
    uint8_t fw_major;
    uint8_t fw_minor;
    uint8_t fw_patch;
    uint8_t hw_rev;
    uint32_t device_serial;
} pn_hello_t;

typedef struct {
    uint8_t host_state;
} pn_host_heartbeat_t;

/* The `reserved` bytes of the payloads are not part of these structs: they
 * are always written as 0, and a received frame whose reserved byte is not 0
 * is rejected. */
typedef struct {
    uint8_t type; /* PN_FRAME_* */
    uint16_t seq;
    union {
        pn_status_t status;                 /* PN_FRAME_STATUS */
        pn_event_t event;                   /* PN_FRAME_EVENT */
        pn_hello_t hello;                   /* PN_FRAME_HELLO */
        pn_host_heartbeat_t host_heartbeat; /* PN_FRAME_HOST_HEARTBEAT */
        /* PN_FRAME_HELLO_REQ has no payload. */
    } payload;
} pn_frame_t;

/* Which end of the link is receiving. Each end accepts only the frame types
 * addressed to it. */
typedef enum {
    PN_RECEIVER_NODE = 0, /* accepts HOST_HEARTBEAT and HELLO_REQ */
    PN_RECEIVER_HOST = 1  /* accepts STATUS, EVENT and HELLO */
} pn_receiver_t;

/*
 * Why a received frame was discarded. The values are in the order in which
 * the checks run; the first check that fails gives the reason.
 */
typedef enum {
    PN_REJECT_NONE = 0,      /* not rejected */
    PN_REJECT_OVERFLOW = 1,  /* more than PN_RX_MAX_ENCODED_SIZE bytes without a delimiter */
    PN_REJECT_COBS = 2,      /* malformed COBS */
    PN_REJECT_TOO_SHORT = 3, /* shorter than header + CRC */
    PN_REJECT_CRC = 4,       /* CRC mismatch */
    PN_REJECT_VERSION = 5,   /* proto_version is not PN_PROTO_VERSION */
    PN_REJECT_TYPE = 6,      /* frame_type unknown or not addressed to this receiver */
    PN_REJECT_LENGTH = 7,    /* payload size does not match the frame type */
    PN_REJECT_FIELD = 8      /* a field holds a value that v1 does not define */
} pn_reject_t;

/* Reject counters. They saturate at UINT32_MAX. */
typedef struct {
    uint32_t cobs_errors;    /* PN_REJECT_COBS */
    uint32_t length_errors;  /* PN_REJECT_OVERFLOW, PN_REJECT_TOO_SHORT, PN_REJECT_LENGTH */
    uint32_t crc_errors;     /* PN_REJECT_CRC */
    uint32_t version_errors; /* PN_REJECT_VERSION */
    uint32_t type_errors;    /* PN_REJECT_TYPE */
    uint32_t field_errors;   /* PN_REJECT_FIELD */
} pn_reject_counters_t;

/* Adds one to the counter that corresponds to `reason`. PN_REJECT_NONE
 * counts nothing. */
void pn_reject_count(pn_reject_counters_t *counters, pn_reject_t reason);

/*
 * Payload size of a v1 frame type. Returns false if the type is unknown
 * (*size is then left untouched).
 */
bool pn_frame_payload_size(uint8_t frame_type, size_t *size);

/*
 * Serializes a frame into raw (header, payload, CRC). The proto_version byte
 * is PN_PROTO_VERSION and every `reserved` byte is 0. The other fields are
 * written as given: the caller is responsible for passing values that v1
 * defines (a receiver rejects the frame otherwise).
 * Returns the raw size, or 0 if the frame type is unknown or raw_cap is too
 * small (nothing is written in that case).
 */
size_t pn_frame_build(const pn_frame_t *frame, uint8_t *raw, size_t raw_cap);

/*
 * Validates and deserializes a raw frame as seen by `receiver`. Checks, in
 * order: too short, CRC, version, type, payload length, field values.
 * The CRC is checked before the version because a corrupted version byte is
 * a transmission error, not a protocol mismatch.
 * Field checks: reserved bytes and reserved bits of `inputs` and `flags`
 * must be 0; led_state, event_code and host_state must hold a defined value.
 * Returns PN_REJECT_NONE and fills *out, or the reject reason (*out is then
 * left untouched).
 */
pn_reject_t pn_frame_parse(const uint8_t *raw, size_t raw_len, pn_receiver_t receiver,
                           pn_frame_t *out);

/*
 * Builds the frame, COBS-encodes it and appends the 0x00 delimiter.
 * Returns the number of bytes written to wire (at most
 * PN_MAX_WIRE_FRAME_SIZE), or 0 on error (unknown type or wire_cap too
 * small).
 */
size_t pn_frame_encode_wire(const pn_frame_t *frame, uint8_t *wire, size_t wire_cap);

/* ------------------------------------------------------------------------ */
/* Stream receiver: bytes in, validated frames out.                          */
/* ------------------------------------------------------------------------ */

typedef enum {
    PN_RX_NONE = 0,  /* no complete frame yet (or an empty frame) */
    PN_RX_FRAME = 1, /* *out holds a valid frame */
    PN_RX_REJECT = 2 /* a frame was discarded; *reason says why */
} pn_rx_result_t;

typedef struct {
    uint8_t buf[PN_RX_MAX_ENCODED_SIZE];
    uint8_t len;
    bool overflow; /* discarding bytes until the next delimiter */
    pn_receiver_t receiver;
} pn_rx_t;

void pn_rx_init(pn_rx_t *rx, pn_receiver_t receiver);

/*
 * Feeds one received byte.
 *
 * Bytes are accumulated until the 0x00 delimiter. At the delimiter the
 * accumulated bytes are COBS-decoded and parsed, and exactly one result other
 * than PN_RX_NONE is returned (a frame or one reject). Two consecutive
 * delimiters (an empty frame) return PN_RX_NONE and are not an error.
 *
 * If more than PN_RX_MAX_ENCODED_SIZE bytes arrive without a delimiter, the
 * receiver discards everything up to the next delimiter and then reports a
 * single PN_REJECT_OVERFLOW. After any delimiter the receiver is
 * synchronized again, so garbage on the line costs at most the frame it
 * overlaps.
 *
 * *out is written only for PN_RX_FRAME and *reason only for PN_RX_REJECT.
 */
pn_rx_result_t pn_rx_push(pn_rx_t *rx, uint8_t byte, pn_frame_t *out, pn_reject_t *reason);

#endif /* PN_PROTOCOL_H */
