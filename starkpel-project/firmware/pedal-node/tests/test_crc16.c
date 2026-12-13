#include <stdio.h>
#include <string.h>

#include "pn_crc16.h"
#include "pn_test.h"
#include "test_support.h"

/*
 * Reference implementation, written from the mathematical definition and
 * sharing nothing with pn_crc16.c: polynomial long division, one bit at a
 * time, of the message followed by 16 zero bits, with the initial value
 * XORed into the first 16 bits of that bit string. The remainder is the CRC.
 *
 * (This equals the usual register algorithm: a register preset to I and fed
 * n message bits computes (I * x^n + M * x^16) mod G.)
 */
#define REF_MAX_BYTES 600u

static uint16_t ref_crc16_ccitt_false(const uint8_t *data, size_t len)
{
    static uint8_t bits[(REF_MAX_BYTES * 8u) + 16u];
    /* G = x^16 + x^12 + x^5 + 1, most significant coefficient first. */
    static const uint8_t generator[17] = {1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1};
    const size_t nbits = len * 8u;
    size_t i;
    size_t k;
    uint16_t crc = 0u;

    if (len > REF_MAX_BYTES) {
        return 0u;
    }
    for (i = 0u; i < nbits; i++) {
        bits[i] = (uint8_t)(((unsigned)data[i / 8u] >> (7u - (i % 8u))) & 1u);
    }
    for (i = nbits; i < (nbits + 16u); i++) {
        bits[i] = 0u;
    }
    for (i = 0u; i < 16u; i++) {
        bits[i] ^= 1u; /* initial value 0xFFFF */
    }
    for (i = 0u; i < nbits; i++) {
        if (bits[i] != 0u) {
            for (k = 0u; k < 17u; k++) {
                bits[i + k] ^= generator[k];
            }
        }
    }
    for (i = 0u; i < 16u; i++) {
        crc = (uint16_t)((uint16_t)(crc << 1) | bits[nbits + i]);
    }
    return crc;
}

static void test_check_value_is_computed(void)
{
    static const uint8_t msg[9] = {'1', '2', '3', '4', '5', '6', '7', '8', '9'};
    const uint16_t from_reference = ref_crc16_ccitt_false(msg, sizeof msg);
    const uint16_t from_firmware = pn_crc16(msg, sizeof msg);

    printf("       check value of \"123456789\": reference 0x%04X, firmware 0x%04X\n",
           (unsigned)from_reference, (unsigned)from_firmware);
    PN_CHECK_EQ(from_firmware, from_reference);
    /* Value expected by the protocol specification, confirmed by the two
     * independent computations above. */
    PN_CHECK_EQ(from_reference, 0x29B1u);
}

static void test_empty_input_is_initial_value(void)
{
    PN_CHECK_EQ(pn_crc16(NULL, 0u), 0xFFFFu);
    PN_CHECK_EQ(ref_crc16_ccitt_false(NULL, 0u), 0xFFFFu);
}

static void test_every_single_byte(void)
{
    unsigned v;

    for (v = 0u; v < 256u; v++) {
        const uint8_t b = (uint8_t)v;

        PN_CHECK_EQ(pn_crc16(&b, 1u), ref_crc16_ccitt_false(&b, 1u));
    }
}

static void test_random_buffers_match_reference(void)
{
    uint8_t buf[REF_MAX_BYTES];
    ts_rng_t rng;
    unsigned round;

    ts_rng_seed(&rng, 0x7F4A7C15u);
    for (round = 0u; round < 400u; round++) {
        const size_t len = (size_t)ts_rng_below(&rng, (uint32_t)REF_MAX_BYTES + 1u);
        size_t i;

        for (i = 0u; i < len; i++) {
            buf[i] = (uint8_t)ts_rng_next(&rng);
        }
        PN_CHECK_EQ(pn_crc16(buf, len), ref_crc16_ccitt_false(buf, len));
    }
}

static void test_incremental_equals_one_shot(void)
{
    uint8_t buf[64];
    ts_rng_t rng;
    size_t split;
    size_t i;

    ts_rng_seed(&rng, 0x12345678u);
    for (i = 0u; i < sizeof buf; i++) {
        buf[i] = (uint8_t)ts_rng_next(&rng);
    }
    for (split = 0u; split <= sizeof buf; split++) {
        uint16_t crc = pn_crc16_update((uint16_t)PN_CRC16_INIT, buf, split);

        crc = pn_crc16_update(crc, &buf[split], sizeof buf - split);
        PN_CHECK_EQ(crc, pn_crc16(buf, sizeof buf));
    }
}

static void test_appending_crc_big_endian_gives_zero(void)
{
    /* Property of a CRC without reflection and without final XOR: the CRC of
     * message || crc (most significant byte first) is 0. Note that the
     * frames of the protocol store the CRC little-endian, so this property
     * does not apply to a frame as transmitted. */
    uint8_t buf[34];
    ts_rng_t rng;
    unsigned round;

    ts_rng_seed(&rng, 0x3C6EF372u);
    for (round = 0u; round < 100u; round++) {
        size_t i;
        uint16_t crc;

        for (i = 0u; i < 32u; i++) {
            buf[i] = (uint8_t)ts_rng_next(&rng);
        }
        crc = pn_crc16(buf, 32u);
        buf[32] = (uint8_t)(crc >> 8);
        buf[33] = (uint8_t)(crc & 0xFFu);
        PN_CHECK_EQ(pn_crc16(buf, 34u), 0u);
    }
}

static void test_detects_every_single_bit_error(void)
{
    uint8_t buf[14];
    size_t i;
    uint16_t good;

    for (i = 0u; i < sizeof buf; i++) {
        buf[i] = (uint8_t)(0x30u + i);
    }
    good = pn_crc16(buf, sizeof buf);
    for (i = 0u; i < (sizeof buf * 8u); i++) {
        buf[i / 8u] = (uint8_t)(buf[i / 8u] ^ (uint8_t)(1u << (i % 8u)));
        PN_CHECK(pn_crc16(buf, sizeof buf) != good);
        buf[i / 8u] = (uint8_t)(buf[i / 8u] ^ (uint8_t)(1u << (i % 8u)));
    }
}

int main(void)
{
    PN_RUN(test_check_value_is_computed);
    PN_RUN(test_empty_input_is_initial_value);
    PN_RUN(test_every_single_byte);
    PN_RUN(test_random_buffers_match_reference);
    PN_RUN(test_incremental_equals_one_shot);
    PN_RUN(test_appending_crc_big_endian_gives_zero);
    PN_RUN(test_detects_every_single_bit_error);
    return pn_test_finish();
}
