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
 * wire encoder and a byte-oriented stream receiver. It has no state besides
 * the pn_rx_t object owned by the caller.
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
/* COBS adds one byte to any input shorter than 254 bytes. */
#define PN_MAX_ENCODED_FRAME_SIZE (PN_MAX_RAW_FRAME_SIZE + 1u)
/* Encoded frame plus the delimiter. */
#define PN_MAX_WIRE_FRAME_SIZE (PN_MAX_ENCODED_FRAME_SIZE + 1u)
#define PN_FRAME_DELIMITER 0x00u

/* `inputs` bits. All other bits are 0. */
#define PN_INPUT_CLUTCH_PRESSED 0x01u
#define PN_INPUT_STOP_ASSERTED 0x02u
#define PN_INPUT_AUX_PRESSED 0x04u

/* `flags` bits. All other bits are 0. */
#define PN_FLAG_WATCHDOG_RESET 0x01u
#define PN_FLAG_HOST_TIMEOUT 0x02u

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
    uint8_t reserved; /* always sent as 0; reported as received */
} pn_status_t;

typedef struct {
    uint32_t uptime_ms;
    uint8_t event_code;
    uint8_t inputs; /* state after the event */
    uint8_t flags;
    uint8_t reserved; /* always sent as 0; reported as received */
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
    uint8_t reserved; /* always sent as 0; reported as received */
} pn_host_heartbeat_t;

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

typedef enum {
    PN_PARSE_OK = 0,
    /* Shorter than header + CRC, longer than the longest v1 frame, or the
     * payload size does not match the frame type. */
    PN_PARSE_ERR_SIZE = 1,
    PN_PARSE_ERR_CRC = 2,
    PN_PARSE_ERR_VERSION = 3,
    /* Valid CRC and version, frame type not defined in v1. */
    PN_PARSE_ERR_TYPE = 4
} pn_parse_result_t;

/*
 * Payload size of a v1 frame type. Returns false if the type is unknown
 * (*size is then left untouched).
 */
bool pn_frame_payload_size(uint8_t frame_type, size_t *size);

/*
 * Serializes a frame into raw (header, payload, CRC). The proto_version byte
 * is PN_PROTO_VERSION and every `reserved` byte is written as 0 regardless of
 * the value in the struct.
 * Returns the raw size, or 0 if the frame type is unknown or raw_cap is too
 * small (nothing is written in that case).
 */
size_t pn_frame_build(const pn_frame_t *frame, uint8_t *raw, size_t raw_cap);

/*
 * Validates and deserializes a raw frame. Checks run in this order and the
 * first failure is reported:
 *   1. total size within [PN_MIN_RAW_FRAME_SIZE, PN_MAX_RAW_FRAME_SIZE]
 *   2. CRC
 *   3. proto_version
 *   4. frame_type known
 *   5. payload size matches the frame type
 * The CRC is checked before the version because a corrupted version byte is
 * a transmission error, not a protocol mismatch. On any error *out is left
 * untouched.
 */
pn_parse_result_t pn_frame_parse(const uint8_t *raw, size_t raw_len, pn_frame_t *out);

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
    PN_RX_NONE = 0,        /* no complete frame yet (or an empty frame) */
    PN_RX_FRAME = 1,       /* *out holds a valid frame */
    PN_RX_ERR_COBS = 2,    /* malformed COBS between two delimiters */
    PN_RX_ERR_SIZE = 3,    /* too long for any v1 frame, or PN_PARSE_ERR_SIZE */
    PN_RX_ERR_CRC = 4,     /* PN_PARSE_ERR_CRC */
    PN_RX_ERR_VERSION = 5, /* PN_PARSE_ERR_VERSION */
    PN_RX_ERR_TYPE = 6     /* PN_PARSE_ERR_TYPE */
} pn_rx_result_t;

typedef struct {
    uint8_t buf[PN_MAX_ENCODED_FRAME_SIZE];
    uint8_t len;
    bool overflow; /* discarding bytes until the next delimiter */
} pn_rx_t;

void pn_rx_init(pn_rx_t *rx);

/*
 * Feeds one received byte.
 *
 * Bytes are accumulated until the 0x00 delimiter. At the delimiter the
 * accumulated bytes are COBS-decoded and parsed, and exactly one result other
 * than PN_RX_NONE is returned (a frame or one error). Two consecutive
 * delimiters (an empty frame) return PN_RX_NONE and are not an error.
 *
 * If more than PN_MAX_ENCODED_FRAME_SIZE bytes arrive without a delimiter,
 * the receiver discards everything up to the next delimiter and then reports
 * a single PN_RX_ERR_SIZE. After any delimiter the receiver is synchronized
 * again, so garbage on the line costs at most the frame it overlaps.
 */
pn_rx_result_t pn_rx_push(pn_rx_t *rx, uint8_t byte, pn_frame_t *out);

#endif /* PN_PROTOCOL_H */
