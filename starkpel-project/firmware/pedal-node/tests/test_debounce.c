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

static void test_symmetric_change_after_hold(void)
{
    pn_debounce_t d;
    unsigned i;

    pn_debounce_init(&d, false, 5u, 5u);
    PN_CHECK(!pn_debounce_state(&d));

    /* First sample at the new level (t0), then t0+1 .. t0+4: no change. */
    for (i = 0u; i < 5u; i++) {
        PN_CHECK(!pn_debounce_sample(&d, true));
        PN_CHECK(!pn_debounce_state(&d));
    }
    /* t0+5: the level has been stable for 5 ms. */
    PN_CHECK(pn_debounce_sample(&d, true));
    PN_CHECK(pn_debounce_state(&d));
    /* Further identical samples report no change. */
    PN_CHECK_EQ(feed_n(&d, true, 100u), 0u);
    PN_CHECK(pn_debounce_state(&d));

    /* Same in the other direction. */
    for (i = 0u; i < 5u; i++) {
        PN_CHECK(!pn_debounce_sample(&d, false));
        PN_CHECK(pn_debounce_state(&d));
    }
    PN_CHECK(pn_debounce_sample(&d, false));
    PN_CHECK(!pn_debounce_state(&d));
}

static void test_bounce_train_restarts_the_hold(void)
{
    /* A contact that bounces for a while before settling: 1 0 1 1 0 1 1 1 0
     * and then stable. Only the stable part may produce the change, 5 ms
     * after its first sample. */
    static const uint8_t train[] = {1, 0, 1, 1, 0, 1, 1, 1, 0, 1, 1, 1, 1, 1};
    pn_debounce_t d;
    size_t i;

    pn_debounce_init(&d, false, 5u, 5u);
    for (i = 0u; i < sizeof train; i++) {
        PN_CHECK(!pn_debounce_sample(&d, train[i] != 0u));
    }
    /* The stable run started at index 9; index 14 is 5 ms later. */
    PN_CHECK(pn_debounce_sample(&d, true));
    PN_CHECK(pn_debounce_state(&d));
}

static void test_glitches_shorter_than_hold_are_ignored(void)
{
    pn_debounce_t d;
    unsigned glitch;
    unsigned round;

    pn_debounce_init(&d, false, 5u, 5u);
    /* Glitches of 1 .. 5 samples, repeated, never reach hold + 1 samples. */
    for (glitch = 1u; glitch <= 5u; glitch++) {
        for (round = 0u; round < 20u; round++) {
            PN_CHECK_EQ(feed_n(&d, true, glitch), 0u);
            PN_CHECK_EQ(feed_n(&d, false, 1u), 0u);
            PN_CHECK(!pn_debounce_state(&d));
        }
    }
    /* A 6-sample pulse does. */
    PN_CHECK_EQ(feed_n(&d, true, 6u), 1u);
    PN_CHECK(pn_debounce_state(&d));
}

static void test_asymmetric_stop_behaviour(void)
{
    /* The stop input: true = asserted. Assert at once, release after 50 ms
     * of stable "not asserted" samples. */
    pn_debounce_t d;
    unsigned i;

    pn_debounce_init(&d, false, 0u, 50u);

    /* Asserts on the very first sample. */
    PN_CHECK(pn_debounce_sample(&d, true));
    PN_CHECK(pn_debounce_state(&d));

    /* 50 "released" samples (t0 .. t0+49) are not enough... */
    for (i = 0u; i < 50u; i++) {
        PN_CHECK(!pn_debounce_sample(&d, false));
        PN_CHECK(pn_debounce_state(&d));
    }
    /* ...the 51st (t0+50) is. */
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

    pn_debounce_init(&d, true, 0u, 50u);
    /* Closed for 50 samples, then one open sample, over and over: the
     * release never completes and nothing is reported (already asserted). */
    for (round = 0u; round < 10u; round++) {
        PN_CHECK_EQ(feed_n(&d, false, 50u), 0u);
        PN_CHECK_EQ(feed_n(&d, true, 1u), 0u);
        PN_CHECK(pn_debounce_state(&d));
    }
    PN_CHECK_EQ(feed_n(&d, false, 51u), 1u);
    PN_CHECK(!pn_debounce_state(&d));
}

static void test_zero_hold_follows_the_input(void)
{
    pn_debounce_t d;
    unsigned i;

    pn_debounce_init(&d, false, 0u, 0u);
    for (i = 0u; i < 10u; i++) {
        PN_CHECK(pn_debounce_sample(&d, true));
        PN_CHECK(pn_debounce_sample(&d, false));
    }
}

static void test_hold_is_clamped(void)
{
    pn_debounce_t d;

    pn_debounce_init(&d, false, 65535u, 65535u);
    PN_CHECK_EQ(d.assert_hold, PN_DEBOUNCE_HOLD_MAX);
    PN_CHECK_EQ(d.release_hold, PN_DEBOUNCE_HOLD_MAX);
    /* 65534 intervals: no change during the first 65534 samples, change on
     * sample 65535, and the run counter never overflows. */
    PN_CHECK_EQ(feed_n(&d, true, 65534u), 0u);
    PN_CHECK(pn_debounce_sample(&d, true));
    PN_CHECK(pn_debounce_state(&d));
}

/*
 * Property test against an oracle that looks at the raw history instead of
 * keeping a counter: the state changes at sample i exactly when the last
 * (hold + 1) raw samples, i included, are all equal to the opposite of the
 * current state.
 */
#define HISTORY 64u

static void run_oracle(uint16_t assert_hold, uint16_t release_hold, uint32_t seed)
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
    pn_debounce_init(&d, false, assert_hold, release_hold);

    for (i = 0ul; i < 200000ul; i++) {
        const uint16_t hold = expected_state ? release_hold : assert_hold;
        bool all_opposite = true;
        bool expect_change;
        bool changed;
        unsigned k;

        /* Bursty input: mostly keep the level, sometimes toggle, so that
         * runs of every length around the hold values appear. */
        if (ts_rng_below(&rng, 12u) == 0u) {
            raw = !raw;
        }
        memmove(&history[1], &history[0], HISTORY - 1u);
        history[0] = raw ? 1u : 0u;

        for (k = 0u; k <= hold; k++) {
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
    run_oracle(0u, 50u, 0x13572468u); /* stop */
    run_oracle(3u, 17u, 0x0F1E2D3Cu);
    run_oracle(0u, 0u, 0x5A5A1234u);
}

int main(void)
{
    PN_RUN(test_symmetric_change_after_hold);
    PN_RUN(test_bounce_train_restarts_the_hold);
    PN_RUN(test_glitches_shorter_than_hold_are_ignored);
    PN_RUN(test_asymmetric_stop_behaviour);
    PN_RUN(test_stop_release_restarts_on_any_open_sample);
    PN_RUN(test_zero_hold_follows_the_input);
    PN_RUN(test_hold_is_clamped);
    PN_RUN(test_against_history_oracle);
    return pn_test_finish();
}
