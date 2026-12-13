#include <string.h>

#include "pn_debounce.h"
#include "pn_test.h"
#include "test_support.h"

/* Feeds `count` identical samples and returns how many reported a change. */
static unsigned feed_n(pn_debounce_t *d, bool raw, unsigned count)
{
    unsigned changes = 0u;
    unsigned i;

    for (i = 0u; i < count; i++) {
        if (pn_debounce_sample(d, raw)) {
            changes++;
        }
    }
    return changes;
}

static void test_symmetric_change_on_fifth_sample(void)
{
    pn_debounce_t d;
    unsigned i;

    pn_debounce_init(&d, false, 5u, 5u);
    PN_CHECK(!pn_debounce_state(&d));

    /* Samples 1 .. 4 at the new level: no change. */
    for (i = 0u; i < 4u; i++) {
        PN_CHECK(!pn_debounce_sample(&d, true));
        PN_CHECK(!pn_debounce_state(&d));
    }
    /* The fifth consecutive sample changes the state. */
    PN_CHECK(pn_debounce_sample(&d, true));
    PN_CHECK(pn_debounce_state(&d));
    /* Further identical samples report no change. */
    PN_CHECK_EQ(feed_n(&d, true, 100u), 0u);
    PN_CHECK(pn_debounce_state(&d));

    /* Same in the other direction. */
    for (i = 0u; i < 4u; i++) {
        PN_CHECK(!pn_debounce_sample(&d, false));
        PN_CHECK(pn_debounce_state(&d));
    }
    PN_CHECK(pn_debounce_sample(&d, false));
    PN_CHECK(!pn_debounce_state(&d));
}

static void test_bounce_train_restarts_the_count(void)
{
    /* A contact that bounces for a while before settling: 1 0 1 1 0 1 1 1 1 0
     * and then stable. The longest run inside the train is 4 samples, one
     * short of the 5 needed; only the stable part may produce the change, on
     * its fifth sample. */
    static const uint8_t train[] = {1, 0, 1, 1, 0, 1, 1, 1, 1, 0, 1, 1, 1, 1};
    pn_debounce_t d;
    size_t i;

    pn_debounce_init(&d, false, 5u, 5u);
    for (i = 0u; i < sizeof train; i++) {
        PN_CHECK(!pn_debounce_sample(&d, train[i] != 0u));
        PN_CHECK(!pn_debounce_state(&d));
    }
    /* The stable run started at index 10; index 14 is its fifth sample. */
    PN_CHECK(pn_debounce_sample(&d, true));
    PN_CHECK(pn_debounce_state(&d));
}

static void test_glitches_shorter_than_the_count_are_ignored(void)
{
    pn_debounce_t d;
    unsigned glitch;
    unsigned round;

    pn_debounce_init(&d, false, 5u, 5u);
    /* Glitches of 1 .. 4 samples, repeated, never reach 5 samples. */
    for (glitch = 1u; glitch <= 4u; glitch++) {
        for (round = 0u; round < 20u; round++) {
            PN_CHECK_EQ(feed_n(&d, true, glitch), 0u);
            PN_CHECK_EQ(feed_n(&d, false, 1u), 0u);
            PN_CHECK(!pn_debounce_state(&d));
        }
    }
    /* A 5-sample pulse does. */
    PN_CHECK_EQ(feed_n(&d, true, 5u), 1u);
    PN_CHECK(pn_debounce_state(&d));
}

static void test_asymmetric_stop_behaviour(void)
{
    /* The stop input: true = asserted. Assert on the first sample, release
     * on the 50th consecutive "not asserted" sample. */
    pn_debounce_t d;
    unsigned i;

    pn_debounce_init(&d, false, 1u, 50u);

    /* Asserts on the very first sample. */
    PN_CHECK(pn_debounce_sample(&d, true));
    PN_CHECK(pn_debounce_state(&d));

    /* 49 "released" samples are not enough... */
    for (i = 0u; i < 49u; i++) {
        PN_CHECK(!pn_debounce_sample(&d, false));
        PN_CHECK(pn_debounce_state(&d));
    }
    /* ...the 50th is. */
    PN_CHECK(pn_debounce_sample(&d, false));
    PN_CHECK(!pn_debounce_state(&d));

    /* A single-sample pulse re-asserts immediately. */
    PN_CHECK(pn_debounce_sample(&d, true));
    PN_CHECK(pn_debounce_state(&d));
}

static void test_stop_release_restarts_on_any_open_sample(void)
{
    pn_debounce_t d;
    unsigned round;

    pn_debounce_init(&d, true, 1u, 50u);
    /* Closed for 49 samples, then one open sample, over and over: the
     * release never completes and nothing is reported (already asserted). */
    for (round = 0u; round < 10u; round++) {
        PN_CHECK_EQ(feed_n(&d, false, 49u), 0u);
        PN_CHECK_EQ(feed_n(&d, true, 1u), 0u);
        PN_CHECK(pn_debounce_state(&d));
    }
    PN_CHECK_EQ(feed_n(&d, false, 49u), 0u);
    PN_CHECK_EQ(feed_n(&d, false, 1u), 1u);
    PN_CHECK(!pn_debounce_state(&d));
}

static void test_count_of_one_follows_the_input(void)
{
    pn_debounce_t d;
    unsigned i;

    pn_debounce_init(&d, false, 1u, 1u);
    for (i = 0u; i < 10u; i++) {
        PN_CHECK(pn_debounce_sample(&d, true));
        PN_CHECK(pn_debounce_sample(&d, false));
    }
}

static void test_count_of_zero_is_treated_as_one(void)
{
    pn_debounce_t d;

    pn_debounce_init(&d, false, 0u, 0u);
    PN_CHECK_EQ(d.assert_samples, 1u);
    PN_CHECK_EQ(d.release_samples, 1u);
    PN_CHECK(pn_debounce_sample(&d, true));
    PN_CHECK(pn_debounce_sample(&d, false));
}

static void test_largest_count_does_not_overflow(void)
{
    pn_debounce_t d;

    pn_debounce_init(&d, false, 65535u, 65535u);
    /* No change during the first 65534 samples, change on sample 65535, and
     * the run counter never wraps. */
    PN_CHECK_EQ(feed_n(&d, true, 65534u), 0u);
    PN_CHECK(!pn_debounce_state(&d));
    PN_CHECK(pn_debounce_sample(&d, true));
    PN_CHECK(pn_debounce_state(&d));
    PN_CHECK_EQ(feed_n(&d, false, 65534u), 0u);
    PN_CHECK(pn_debounce_sample(&d, false));
}

/*
 * Property test against an oracle that looks at the raw history instead of
 * keeping a counter: the state changes at sample i exactly when the last N
 * raw samples, i included, are all equal to the opposite of the current
 * state (N = the count of that direction).
 */
#define HISTORY 64u

static void run_oracle(uint16_t assert_samples, uint16_t release_samples, uint32_t seed)
{
    uint8_t history[HISTORY];
    pn_debounce_t d;
    ts_rng_t rng;
    bool expected_state = false;
    bool raw = false;
    unsigned long changes = 0ul;
    unsigned long i;

    memset(history, 0, sizeof history);
    ts_rng_seed(&rng, seed);
    pn_debounce_init(&d, false, assert_samples, release_samples);

    for (i = 0ul; i < 200000ul; i++) {
        const uint16_t needed = expected_state ? release_samples : assert_samples;
        bool all_opposite = true;
        bool expect_change;
        bool changed;
        unsigned k;

        /* Bursty input: mostly keep the level, sometimes toggle, so that
         * runs of every length around the counts appear. */
        if (ts_rng_below(&rng, 12u) == 0u) {
            raw = !raw;
        }
        memmove(&history[1], &history[0], HISTORY - 1u);
        history[0] = raw ? 1u : 0u;

        for (k = 0u; k < needed; k++) {
            /* Samples before the start of the test do not exist. */
            if ((k > i) || ((history[k] != 0u) == expected_state)) {
                all_opposite = false;
            }
        }
        expect_change = all_opposite;

        changed = pn_debounce_sample(&d, raw);
        PN_CHECK(changed == expect_change);
        if (expect_change) {
            expected_state = !expected_state;
            changes++;
        }
        PN_CHECK(pn_debounce_state(&d) == expected_state);
    }
    /* The input must really have exercised both directions. */
    PN_CHECK(changes > 100ul);
}

static void test_against_history_oracle(void)
{
    run_oracle(5u, 5u, 0x2468ACE1u);  /* clutch and aux */
    run_oracle(1u, 50u, 0x13572468u); /* stop */
    run_oracle(3u, 17u, 0x0F1E2D3Cu);
    run_oracle(1u, 1u, 0x5A5A1234u);
}

int main(void)
{
    PN_RUN(test_symmetric_change_on_fifth_sample);
    PN_RUN(test_bounce_train_restarts_the_count);
    PN_RUN(test_glitches_shorter_than_the_count_are_ignored);
    PN_RUN(test_asymmetric_stop_behaviour);
    PN_RUN(test_stop_release_restarts_on_any_open_sample);
    PN_RUN(test_count_of_one_follows_the_input);
    PN_RUN(test_count_of_zero_is_treated_as_one);
    PN_RUN(test_largest_count_does_not_overflow);
    PN_RUN(test_against_history_oracle);
    return pn_test_finish();
}
