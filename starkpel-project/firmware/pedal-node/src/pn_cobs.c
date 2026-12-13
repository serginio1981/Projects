#include "pn_cobs.h"

#include <stdbool.h>

pn_cobs_status_t pn_cobs_encode(const uint8_t *in, size_t in_len,
                                uint8_t *out, size_t out_cap, size_t *out_len)
{
    size_t code_pos = 0u; /* where the code byte of the open block goes */
    size_t w = 1u;        /* next write position */
    uint8_t code = 1u;    /* 1 + number of data bytes in the open block */
    bool block_open = true;
    size_t i;

    if (out_cap < 1u) {
        return PN_COBS_ERR_OVERFLOW;
    }

    for (i = 0u; i < in_len; i++) {
        if (!block_open) {
            /* The previous block was closed because it was full (0xFF).
             * Open the next one only now that there is more input. */
            if (w >= out_cap) {
                return PN_COBS_ERR_OVERFLOW;
            }
            code_pos = w;
            w++;
            code = 1u;
            block_open = true;
        }

        if (in[i] == 0u) {
            /* A zero ends the block; a new block always follows it. */
            out[code_pos] = code;
            if (w >= out_cap) {
                return PN_COBS_ERR_OVERFLOW;
            }
            code_pos = w;
            w++;
            code = 1u;
        } else {
            if (w >= out_cap) {
                return PN_COBS_ERR_OVERFLOW;
            }
            out[w] = in[i];
            w++;
            code++;
            if (code == 0xFFu) {
                out[code_pos] = code;
                block_open = false;
            }
        }
    }

    if (block_open) {
        out[code_pos] = code;
    }
    *out_len = w;
    return PN_COBS_OK;
}

pn_cobs_status_t pn_cobs_decode(const uint8_t *in, size_t in_len,
                                uint8_t *out, size_t out_cap, size_t *out_len)
{
    size_t r = 0u;
    size_t w = 0u;

    if (in_len == 0u) {
        return PN_COBS_ERR_MALFORMED;
    }

    while (r < in_len) {
        const uint8_t code = in[r];
        size_t n;
        size_t k;

        r++;
        if (code == 0u) {
            return PN_COBS_ERR_MALFORMED;
        }
        n = (size_t)code - 1u;
        if (n > (in_len - r)) {
            return PN_COBS_ERR_MALFORMED;
        }
        for (k = 0u; k < n; k++) {
            const uint8_t b = in[r];

            r++;
            if (b == 0u) {
                return PN_COBS_ERR_MALFORMED;
            }
            if (w >= out_cap) {
                return PN_COBS_ERR_OVERFLOW;
            }
            out[w] = b;
            w++;
        }
        /* A block shorter than 0xFF stands for its data plus one zero,
         * except for the last block of the frame. */
        if ((code != 0xFFu) && (r < in_len)) {
            if (w >= out_cap) {
                return PN_COBS_ERR_OVERFLOW;
            }
            out[w] = 0u;
            w++;
        }
    }

    *out_len = w;
    return PN_COBS_OK;
}
