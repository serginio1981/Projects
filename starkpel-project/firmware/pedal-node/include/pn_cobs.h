#ifndef PN_COBS_H
#define PN_COBS_H

/*
 * COBS (Consistent Overhead Byte Stuffing), standard variant.
 *
 * The encoder output never contains 0x00, so 0x00 can be used as the frame
 * delimiter on the wire. These functions do NOT add or expect the delimiter:
 * the caller appends it after encoding and strips it before decoding.
 *
 * Edge case fixed by this implementation: when the input ends exactly at the
 * end of a full block of 254 non-zero bytes, the encoder does not append a
 * trailing 0x01 code byte (254 non-zero bytes encode to 255 bytes). The
 * decoder accepts both forms. Frames of protocol v1 are at most 14 bytes, so
 * this case cannot occur on the wire; it only matters for generic vectors.
 *
 * Input and output buffers must not overlap.
 */

#include <stddef.h>
#include <stdint.h>

/* Upper bound of the encoded size (without delimiter) for n input bytes. */
#define PN_COBS_ENCODED_MAX(n) ((n) + ((n) / 254u) + 1u)

typedef enum {
    PN_COBS_OK = 0,
    /* The output buffer is too small. Its contents are unspecified. */
    PN_COBS_ERR_OVERFLOW = 1,
    /* Decoder only: empty input, a 0x00 inside the input, or a block that
     * runs past the end of the input. */
    PN_COBS_ERR_MALFORMED = 2
} pn_cobs_status_t;

/*
 * Encodes in[0..in_len) into out. On PN_COBS_OK, *out_len is the encoded
 * size (at least 1, even for an empty input). Never writes past out_cap.
 * in may be NULL only if in_len is 0.
 */
pn_cobs_status_t pn_cobs_encode(const uint8_t *in, size_t in_len,
                                uint8_t *out, size_t out_cap, size_t *out_len);

/*
 * Decodes in[0..in_len) (one encoded frame, without the 0x00 delimiter) into
 * out. On PN_COBS_OK, *out_len is the decoded size. Never reads past in_len
 * and never writes past out_cap.
 */
pn_cobs_status_t pn_cobs_decode(const uint8_t *in, size_t in_len,
                                uint8_t *out, size_t out_cap, size_t *out_len);

#endif /* PN_COBS_H */
