#include <string.h>

#include "pn_cobs.h"
#include "pn_test.h"
#include "test_support.h"

#define GUARD 0xA5u
#define GUARD_LEN 8u
#define BIG 700u

/* A buffer surrounded by guard bytes, to detect writes outside the declared
 * capacity even without sanitizers. */
typedef struct {
    uint8_t mem[GUARD_LEN + BIG + GUARD_LEN];
    size_t cap;
} guarded_t;

static uint8_t *guarded_init(guarded_t *g, size_t cap)
{
    memset(g->mem, (int)GUARD, sizeof g->mem);
    g->cap = cap;
    return &g->mem[GUARD_LEN];
}

static void guarded_check(const guarded_t *g)
{
    size_t i;
    size_t damaged = 0u;

    for (i = 0u; i < GUARD_LEN; i++) {
        if (g->mem[i] != GUARD) {
            damaged++;
        }
    }
    for (i = GUARD_LEN + g->cap; i < sizeof g->mem; i++) {
        if (g->mem[i] != GUARD) {
            damaged++;
        }
    }
    PN_CHECK_EQ(damaged, 0u);
}

static void check_encode(const uint8_t *in, size_t in_len, const uint8_t *expected,
                         size_t expected_len)
{
    guarded_t g;
    uint8_t *out = guarded_init(&g, expected_len);
    size_t out_len = 0u;

    /* The exact capacity must be enough. */
    PN_CHECK_EQ(pn_cobs_encode(in, in_len, out, expected_len, &out_len), PN_COBS_OK);
    PN_CHECK_EQ(out_len, expected_len);
    PN_CHECK_MEM_EQ(out, expected, expected_len);
    guarded_check(&g);
}

static void check_decode(const uint8_t *in, size_t in_len, const uint8_t *expected,
                         size_t expected_len)
{
    guarded_t g;
    uint8_t *out = guarded_init(&g, expected_len);
    size_t out_len = 12345u;

    PN_CHECK_EQ(pn_cobs_decode(in, in_len, out, expected_len, &out_len), PN_COBS_OK);
    PN_CHECK_EQ(out_len, expected_len);
    PN_CHECK_MEM_EQ(out, expected, expected_len);
    guarded_check(&g);
}

static void check_pair(const uint8_t *plain, size_t plain_len, const uint8_t *encoded,
                       size_t encoded_len)
{
    check_encode(plain, plain_len, encoded, encoded_len);
    check_decode(encoded, encoded_len, plain, plain_len);
}

/* Small cases worked out by hand from the definition of COBS. */
static void test_known_small_vectors(void)
{
    static const uint8_t p1[] = {0x00};
    static const uint8_t e1[] = {0x01, 0x01};
    static const uint8_t p2[] = {0x00, 0x00};
    static const uint8_t e2[] = {0x01, 0x01, 0x01};
    static const uint8_t p3[] = {0x00, 0x11, 0x00};
    static const uint8_t e3[] = {0x01, 0x02, 0x11, 0x01};
    static const uint8_t p4[] = {0x11, 0x22, 0x00, 0x33};
    static const uint8_t e4[] = {0x03, 0x11, 0x22, 0x02, 0x33};
    static const uint8_t p5[] = {0x11, 0x22, 0x33, 0x44};
    static const uint8_t e5[] = {0x05, 0x11, 0x22, 0x33, 0x44};
    static const uint8_t p6[] = {0x11, 0x00, 0x00, 0x00};
    static const uint8_t e6[] = {0x02, 0x11, 0x01, 0x01, 0x01};
    static const uint8_t p7[] = {0x11};
    static const uint8_t e7[] = {0x02, 0x11};
    static const uint8_t e_empty[] = {0x01};

    check_pair(p1, sizeof p1, e1, sizeof e1);
    check_pair(p2, sizeof p2, e2, sizeof e2);
    check_pair(p3, sizeof p3, e3, sizeof e3);
    check_pair(p4, sizeof p4, e4, sizeof e4);
    check_pair(p5, sizeof p5, e5, sizeof e5);
    check_pair(p6, sizeof p6, e6, sizeof e6);
    check_pair(p7, sizeof p7, e7, sizeof e7);
    /* Empty input: a single code byte. */
    check_pair(NULL, 0u, e_empty, sizeof e_empty);
}

/* Cases around the maximum block length (254 data bytes). */
static void test_block_boundaries(void)
{
    uint8_t plain[300];
    uint8_t expected[300];
    size_t i;

    /* 253 non-zero bytes: one block with code 0xFE. */
    for (i = 0u; i < 253u; i++) {
        plain[i] = (uint8_t)(i + 1u);
        expected[i + 1u] = (uint8_t)(i + 1u);
    }
    expected[0] = 0xFEu;
    check_pair(plain, 253u, expected, 254u);

    /* 254 non-zero bytes (0x01..0xFE): one full block, no trailing code. */
    for (i = 0u; i < 254u; i++) {
        plain[i] = (uint8_t)(i + 1u);
        expected[i + 1u] = (uint8_t)(i + 1u);
    }
    expected[0] = 0xFFu;
    check_pair(plain, 254u, expected, 255u);

    /* 0x00 followed by 0x01..0xFE: an empty block, then a full block. */
    plain[0] = 0x00u;
    expected[0] = 0x01u;
    expected[1] = 0xFFu;
    for (i = 0u; i < 254u; i++) {
        plain[i + 1u] = (uint8_t)(i + 1u);
        expected[i + 2u] = (uint8_t)(i + 1u);
    }
    check_pair(plain, 255u, expected, 256u);

    /* 0x01..0xFF (255 non-zero bytes): a full block, then a block of one. */
    for (i = 0u; i < 255u; i++) {
        plain[i] = (uint8_t)(i + 1u);
    }
    expected[0] = 0xFFu;
    for (i = 0u; i < 254u; i++) {
        expected[i + 1u] = (uint8_t)(i + 1u);
    }
    expected[255] = 0x02u;
    expected[256] = 0xFFu;
    check_pair(plain, 255u, expected, 257u);

    /* 0x02..0xFF then 0x00: a full block, then two empty blocks. */
    for (i = 0u; i < 254u; i++) {
        plain[i] = (uint8_t)(i + 2u);
        expected[i + 1u] = (uint8_t)(i + 2u);
    }
    plain[254] = 0x00u;
    expected[0] = 0xFFu;
    expected[255] = 0x01u;
    expected[256] = 0x01u;
    check_pair(plain, 255u, expected, 257u);

    /* 0x03..0xFF, 0x00, 0x01: a block of 253, then a block of one. */
    for (i = 0u; i < 253u; i++) {
        plain[i] = (uint8_t)(i + 3u);
        expected[i + 1u] = (uint8_t)(i + 3u);
    }
    plain[253] = 0x00u;
    plain[254] = 0x01u;
    expected[0] = 0xFEu;
    expected[254] = 0x02u;
    expected[255] = 0x01u;
    check_pair(plain, 255u, expected, 256u);
}

static void test_decoder_accepts_trailing_code_after_full_block(void)
{
    /* Some encoders emit an extra 0x01 after a final full block. The decoder
     * must yield the same 254 bytes for both forms. */
    uint8_t encoded[256];
    uint8_t plain[254];
    size_t i;

    encoded[0] = 0xFFu;
    for (i = 0u; i < 254u; i++) {
        plain[i] = (uint8_t)(i + 1u);
        encoded[i + 1u] = (uint8_t)(i + 1u);
    }
    encoded[255] = 0x01u;
    check_decode(encoded, 256u, plain, 254u);
}

static void fill_pattern(uint8_t *buf, size_t len, unsigned pattern, ts_rng_t *rng)
{
    size_t i;

    for (i = 0u; i < len; i++) {
        switch (pattern) {
        case 0u: /* uniform random bytes */
            buf[i] = (uint8_t)ts_rng_next(rng);
            break;
        case 1u: /* all zeros */
            buf[i] = 0u;
            break;
        case 2u: /* no zeros at all */
            buf[i] = (uint8_t)(1u + ts_rng_below(rng, 255u));
            break;
        case 3u: /* a zero every 254 bytes (block boundary) */
            buf[i] = ((i % 254u) == 253u) ? 0u : (uint8_t)(1u + ts_rng_below(rng, 255u));
            break;
        case 4u: /* a zero every 255 bytes (just past the boundary) */
            buf[i] = ((i % 255u) == 254u) ? 0u : (uint8_t)(1u + ts_rng_below(rng, 255u));
            break;
        default: /* mostly zeros */
            buf[i] = (ts_rng_below(rng, 4u) == 0u) ? (uint8_t)ts_rng_next(rng) : 0u;
            break;
        }
    }
}

static void test_round_trip_all_lengths(void)
{
    static uint8_t plain[BIG];
    static uint8_t back[BIG];
    guarded_t enc;
    ts_rng_t rng;
    size_t len;
    unsigned pattern;

    ts_rng_seed(&rng, 0x13579BDFu);
    for (pattern = 0u; pattern < 6u; pattern++) {
        for (len = 0u; len <= 600u; len++) {
            uint8_t *e = guarded_init(&enc, PN_COBS_ENCODED_MAX(len));
            size_t enc_len = 0u;
            size_t back_len = 0u;
            size_t i;
            size_t zeros = 0u;

            fill_pattern(plain, len, pattern, &rng);
            PN_CHECK_EQ(pn_cobs_encode(plain, len, e, PN_COBS_ENCODED_MAX(len), &enc_len),
                        PN_COBS_OK);
            guarded_check(&enc);
            PN_CHECK(enc_len >= (len + 1u));
            PN_CHECK(enc_len <= PN_COBS_ENCODED_MAX(len));
            for (i = 0u; i < enc_len; i++) {
                if (e[i] == 0u) {
                    zeros++;
                }
            }
            PN_CHECK_EQ(zeros, 0u);

            PN_CHECK_EQ(pn_cobs_decode(e, enc_len, back, sizeof back, &back_len), PN_COBS_OK);
            PN_CHECK_EQ(back_len, len);
            PN_CHECK_MEM_EQ(back, plain, len);
        }
    }
}

static void test_encode_rejects_small_output(void)
{
    static const uint8_t plain[] = {0x11, 0x22, 0x00, 0x33};
    guarded_t g;
    size_t cap;

    /* The encoding needs 5 bytes; every smaller capacity must fail without
     * touching memory outside the buffer. */
    for (cap = 0u; cap < 5u; cap++) {
        uint8_t *out = guarded_init(&g, cap);
        size_t out_len = 777u;

        PN_CHECK_EQ(pn_cobs_encode(plain, sizeof plain, out, cap, &out_len),
                    PN_COBS_ERR_OVERFLOW);
        PN_CHECK_EQ(out_len, 777u);
        guarded_check(&g);
    }
    {
        uint8_t *out = guarded_init(&g, 0u);
        size_t out_len = 777u;

        PN_CHECK_EQ(pn_cobs_encode(NULL, 0u, out, 0u, &out_len), PN_COBS_ERR_OVERFLOW);
        guarded_check(&g);
    }
}

static void test_decode_rejects_small_output(void)
{
    static const uint8_t encoded[] = {0x03, 0x11, 0x22, 0x02, 0x33};
    guarded_t g;
    size_t cap;

    for (cap = 0u; cap < 4u; cap++) {
        uint8_t *out = guarded_init(&g, cap);
        size_t out_len = 777u;

        PN_CHECK_EQ(pn_cobs_decode(encoded, sizeof encoded, out, cap, &out_len),
                    PN_COBS_ERR_OVERFLOW);
        PN_CHECK_EQ(out_len, 777u);
        guarded_check(&g);
    }
}

static void expect_malformed(const uint8_t *in, size_t in_len)
{
    guarded_t g;
    uint8_t *out = guarded_init(&g, 64u);
    size_t out_len = 777u;

    PN_CHECK_EQ(pn_cobs_decode(in, in_len, out, 64u, &out_len), PN_COBS_ERR_MALFORMED);
    PN_CHECK_EQ(out_len, 777u);
    guarded_check(&g);
}

static void test_decode_rejects_malformed_input(void)
{
    static const uint8_t zero_code[] = {0x00};
    static const uint8_t zero_inside[] = {0x03, 0x11, 0x00, 0x02, 0x33};
    static const uint8_t zero_as_second_code[] = {0x02, 0x11, 0x00};
    static const uint8_t block_too_long[] = {0x05, 0x11, 0x22};
    static const uint8_t block_too_long_by_one[] = {0x02};
    static const uint8_t second_block_too_long[] = {0x02, 0x11, 0x04, 0x22};
    static const uint8_t full_block_truncated[] = {0xFF, 0x01, 0x02, 0x03};

    expect_malformed(NULL, 0u);
    expect_malformed(zero_code, sizeof zero_code);
    expect_malformed(zero_inside, sizeof zero_inside);
    expect_malformed(zero_as_second_code, sizeof zero_as_second_code);
    expect_malformed(block_too_long, sizeof block_too_long);
    expect_malformed(block_too_long_by_one, sizeof block_too_long_by_one);
    expect_malformed(second_block_too_long, sizeof second_block_too_long);
    expect_malformed(full_block_truncated, sizeof full_block_truncated);
}

static void test_encoded_max_macro(void)
{
    PN_CHECK_EQ(PN_COBS_ENCODED_MAX(0u), 1u);
    PN_CHECK_EQ(PN_COBS_ENCODED_MAX(1u), 2u);
    PN_CHECK_EQ(PN_COBS_ENCODED_MAX(14u), 15u);
    PN_CHECK_EQ(PN_COBS_ENCODED_MAX(253u), 254u);
    PN_CHECK_EQ(PN_COBS_ENCODED_MAX(255u), 257u);
}

int main(void)
{
    PN_RUN(test_known_small_vectors);
    PN_RUN(test_block_boundaries);
    PN_RUN(test_decoder_accepts_trailing_code_after_full_block);
    PN_RUN(test_round_trip_all_lengths);
    PN_RUN(test_encode_rejects_small_output);
    PN_RUN(test_decode_rejects_small_output);
    PN_RUN(test_decode_rejects_malformed_input);
    PN_RUN(test_encoded_max_macro);
    return pn_test_finish();
}
