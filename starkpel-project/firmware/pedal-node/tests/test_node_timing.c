#include <string.h>

#include "pn_hal_sim.h"
#include "pn_node.h"
#include "pn_test.h"
#include "test_support.h"

/*
 * Timing of the node in simulated time: STATUS cadence, sequence numbers
 * across the u16 wrap, the millisecond counter across the u32 wrap, late
 * ticks and stalls.
 */

static pn_node_t g_node;
static ts_link_t g_link;

/* Watches every frame the node sends. */
typedef struct {
    bool have_seq;
    uint16_t last_seq;
    unsigned long frames;
    unsigned long seq_breaks; /* frames whose seq is not previous + 1 */
    unsigned long seq_wraps;  /* 0xFFFF -> 0x0000 transitions */

    bool have_status;
    uint32_t first_status_uptime;
    uint32_t last_status_uptime;
    unsigned long status_frames;
    unsigned long status_not_20_ms; /* STATUS not exactly 20 ms after the previous one */
    unsigned long status_with_host_timeout;

    unsigned long events;
    unsigned long hellos;
} watch_t;

static watch_t g_watch;

static void watch_frame(const pn_frame_t *frame, void *ctx)
{
    watch_t *w = (watch_t *)ctx;

    if (w->have_seq) {
        if ((uint16_t)(frame->seq - w->last_seq) != 1u) {
            w->seq_breaks++;
        }
        if ((w->last_seq == 0xFFFFu) && (frame->seq == 0u)) {
            w->seq_wraps++;
        }
    }
    w->have_seq = true;
    w->last_seq = frame->seq;
    w->frames++;

    if (frame->type == PN_FRAME_STATUS) {
        const uint32_t up = frame->payload.status.uptime_ms;

        if (w->have_status) {
            if ((uint32_t)(up - w->last_status_uptime) != PN_STATUS_PERIOD_MS) {
                w->status_not_20_ms++;
            }
        } else {
            w->first_status_uptime = up;
        }
        w->have_status = true;
        w->last_status_uptime = up;
        w->status_frames++;
        if ((frame->payload.status.flags & PN_FLAG_HOST_TIMEOUT) != 0u) {
            w->status_with_host_timeout++;
        }
    } else if (frame->type == PN_FRAME_EVENT) {
        w->events++;
    } else {
        w->hellos++;
    }
}

static void power_on_at(uint32_t start_ms)
{
    pn_hal_sim_reset();
    pn_hal_sim_set_time(start_ms);
    memset(&g_watch, 0, sizeof g_watch);
    ts_link_init(&g_link, watch_frame, &g_watch);
    ts_boot(&g_node, &g_link);
}

/* One millisecond: advance, tick, decode what was sent. */
static void step(void)
{
    pn_hal_sim_advance(1u);
    pn_node_tick(&g_node);
    ts_link_drain(&g_link);
}

/* ------------------------------------------------------------------------ */

static void test_status_every_20_ms_across_seq_wraps(void)
{
    /* 3000 s of simulated time: 150000 STATUS frames plus the other frames,
     * i.e. more than two wraps of the u16 sequence number. */
    const uint32_t total_ms = 3000000u;
    const pn_node_stats_t *st;
    bool clutch = false;
    bool aux = false;
    uint32_t k;

    power_on_at(0u);
    pn_hal_sim_wdt_set_timeout(250u);
    st = pn_node_stats(&g_node);

    for (k = 0u; k < total_ms; k++) {
        /* A host at 10 Hz and some activity on every input, at periods that
         * do not line up with the STATUS period. */
        if ((k % 100u) == 0u) {
            ts_host_heartbeat((uint16_t)(k / 100u), (uint8_t)PN_HOST_SESSION_ACTIVE);
        }
        if ((k % 777u) == 0u) {
            clutch = !clutch;
            pn_hal_sim_set_clutch(clutch);
        }
        if ((k % 1301u) == 0u) {
            aux = !aux;
            pn_hal_sim_set_aux(aux);
        }
        if ((k % 9973u) == 5000u) {
            pn_hal_sim_set_stop_loop_closed(false);
        }
        if ((k % 9973u) == 5030u) {
            pn_hal_sim_set_stop_loop_closed(true);
        }
        if ((k % 4001u) == 2000u) {
            ts_host_hello_req((uint16_t)k);
        }
        step();
    }

    /* Exactly one STATUS every 20 ms, from t = 20 to the end. */
    PN_CHECK_EQ(g_watch.status_frames, total_ms / PN_STATUS_PERIOD_MS);
    PN_CHECK_EQ(g_watch.first_status_uptime, PN_STATUS_PERIOD_MS);
    PN_CHECK_EQ(g_watch.last_status_uptime, total_ms);
    PN_CHECK_EQ(g_watch.status_not_20_ms, 0u);
    PN_CHECK_EQ(g_watch.status_with_host_timeout, 0u);

    /* One sequence shared by all frame types, without gaps, across at least
     * two wraps. */
    PN_CHECK_EQ(g_watch.seq_breaks, 0u);
    PN_CHECK(g_watch.seq_wraps >= 2u);
    PN_CHECK(g_watch.frames > 2u * 65536u);
    PN_CHECK_EQ(g_watch.frames, st->tx_frames);
    PN_CHECK_EQ((uint16_t)g_watch.frames, g_node.tx_seq);
    PN_CHECK_EQ(st->tx_frames_dropped, 0u);
    PN_CHECK_EQ(g_link.errors, 0u);

    /* The other traffic did happen, one EVENT per debounced change:
     *   clutch: toggled at k = 0, 777, ...            -> 3861 changes
     *   aux:    toggled at k = 0, 1301, ...           -> 2306 changes
     *   stop:   opened 301 times and closed 301 times -> 602 changes
     *   plus the boot EVENT and the stop release 50 ms after boot;
     * one HELLO at boot and one per request (750 requests). */
    PN_CHECK_EQ(g_watch.events, 3861u + 2306u + 602u + 2u);
    PN_CHECK_EQ(g_watch.hellos, 751u);
    PN_CHECK_EQ(st->rx_frames, (total_ms / 100u) + 750u);
    PN_CHECK_EQ(g_watch.frames, 150000u + 6771u + 751u);

    /* And the loop was seen as healthy on every tick. */
    PN_CHECK_EQ(pn_hal_sim_wdt_feed_count(), total_ms);
    PN_CHECK(!pn_hal_sim_wdt_expired());
}

static void test_millisecond_counter_wraps_at_2_pow_32(void)
{
    /* The node boots 5000 ms before the wrap of the u32 millisecond
     * counter. Offsets below are in ms since boot. */
    const uint32_t start = 0xFFFFFFFFu - 4999u; /* 2^32 - 5000 */
    const pn_frame_t *f;
    bool saw_uptime_before_wrap = false;
    bool saw_uptime_zero = false;
    uint32_t k;

    power_on_at(start);
    pn_hal_sim_wdt_set_timeout(250u);
    f = ts_find_event(&g_link, (uint8_t)PN_EVENT_BOOT);
    PN_CHECK(f != NULL);
    if (f != NULL) {
        PN_CHECK_EQ(f->payload.event.uptime_ms, start);
    }

    for (k = 0u; k < 10000u; k++) {
        if ((k % 100u) == 0u) {
            ts_host_heartbeat((uint16_t)(k / 100u), (uint8_t)PN_HOST_SESSION_ACTIVE);
        }
        if (k == 4900u) {
            ts_link_clear(&g_link); /* keep the frames around the wrap */
        }
        /* Clutch pressed from the sample at 2^32 - 3: the fifth sample is
         * at time 1, after the wrap. */
        if (k == 4996u) {
            pn_hal_sim_set_clutch(true);
        }
        /* Stop loop open for the single sample at 2^32 - 1, closed from the
         * sample at time 0: released on the 50th closed sample, at time 49. */
        if (k == 4998u) {
            pn_hal_sim_set_stop_loop_closed(false);
        }
        if (k == 4999u) {
            pn_hal_sim_set_stop_loop_closed(true);
        }
        step();
        if (k == 5100u) {
            size_t i;

            for (i = 0u; i < g_link.log_count; i++) {
                if (g_link.log[i].type == PN_FRAME_STATUS) {
                    if (g_link.log[i].payload.status.uptime_ms == 0xFFFFFFECu) {
                        saw_uptime_before_wrap = true;
                    }
                    if (g_link.log[i].payload.status.uptime_ms == 0u) {
                        saw_uptime_zero = true;
                    }
                }
            }
            f = ts_find_event(&g_link, (uint8_t)PN_EVENT_STOP_ASSERTED);
            PN_CHECK(f != NULL);
            if (f != NULL) {
                PN_CHECK_EQ(f->payload.event.uptime_ms, 0xFFFFFFFFu);
            }
            f = ts_find_event(&g_link, (uint8_t)PN_EVENT_CLUTCH_DOWN);
            PN_CHECK(f != NULL);
            if (f != NULL) {
                PN_CHECK_EQ(f->payload.event.uptime_ms, 1u);
            }
            f = ts_find_event(&g_link, (uint8_t)PN_EVENT_STOP_RELEASED);
            PN_CHECK(f != NULL);
            if (f != NULL) {
                PN_CHECK_EQ(f->payload.event.uptime_ms, 49u);
            }
        }
    }

    /* The cadence does not notice the wrap: 500 STATUS frames, each 20 ms
     * (modulo 2^32) after the previous one, one of them at uptime 0. */
    PN_CHECK_EQ(g_watch.status_frames, 500u);
    PN_CHECK_EQ(g_watch.first_status_uptime, start + 20u);
    PN_CHECK_EQ(g_watch.last_status_uptime, 5000u);
    PN_CHECK_EQ(g_watch.status_not_20_ms, 0u);
    PN_CHECK(saw_uptime_before_wrap);
    PN_CHECK(saw_uptime_zero);
    /* No spurious host_timeout (the host never went silent)... */
    PN_CHECK_EQ(g_watch.status_with_host_timeout, 0u);
    PN_CHECK_EQ(pn_node_flags(&g_node), 0u);
    /* ...no lost frame, and the watchdog was fed on every tick. */
    PN_CHECK_EQ(g_watch.seq_breaks, 0u);
    PN_CHECK_EQ(g_link.errors, 0u);
    PN_CHECK_EQ(pn_hal_sim_wdt_feed_count(), 10000u);
    PN_CHECK(!pn_hal_sim_wdt_expired());
}

static void test_host_timeout_deadline_across_the_wrap(void)
{
    /* Boot 300 ms before the wrap; the only heartbeat is processed at
     * 2^32 - 299, so the deadline (500 ms later) is at time 201. */
    power_on_at(0xFFFFFFFFu - 299u);
    ts_host_heartbeat(0u, (uint8_t)PN_HOST_SESSION_ACTIVE);
    step();
    PN_CHECK_EQ(pn_hal_sim_time(), 0xFFFFFFFFu - 298u);
    PN_CHECK_EQ(pn_node_flags(&g_node), 0u);

    while (pn_hal_sim_time() != 200u) {
        step();
        PN_CHECK_EQ(pn_node_flags(&g_node), 0u);
    }
    step(); /* time 201 */
    PN_CHECK_EQ(pn_node_flags(&g_node), PN_FLAG_HOST_TIMEOUT);
}

static void test_host_timeout_is_latched_over_a_long_silence(void)
{
    static const uint32_t jump_to[] = {0x40000000u, 0x80000000u, 0xC0000000u, 100u};
    size_t j;
    unsigned i;

    power_on_at(0u);
    ts_host_heartbeat(0u, (uint8_t)PN_HOST_SESSION_ACTIVE);
    for (i = 0u; i < 600u; i++) {
        step();
    }
    PN_CHECK_EQ(pn_node_flags(&g_node), PN_FLAG_HOST_TIMEOUT);

    /* The silence lasts longer than a whole turn of the u32 counter. At the
     * end "now - last heartbeat" is small again when computed modulo 2^32
     * (time 100 against a heartbeat at time 1); the flag must not come down
     * by itself. The clock is moved in jumps because 2^32 ticks cannot be
     * simulated one by one. */
    for (j = 0u; j < sizeof jump_to / sizeof jump_to[0]; j++) {
        const unsigned long status_before = g_watch.status_frames;

        pn_hal_sim_set_time(jump_to[j]);
        for (i = 0u; i < 100u; i++) {
            step();
            PN_CHECK_EQ(pn_node_flags(&g_node), PN_FLAG_HOST_TIMEOUT);
        }
        /* After each jump: one STATUS at once, then one every 20 ms. */
        PN_CHECK_EQ(g_watch.status_frames - status_before, 5u);
        PN_CHECK_EQ(g_watch.last_status_uptime, jump_to[j] + 81u);
    }
    for (i = 0u; i < 300u; i++) {
        step();
        PN_CHECK_EQ(pn_node_flags(&g_node), PN_FLAG_HOST_TIMEOUT);
    }
    PN_CHECK_EQ(g_watch.status_with_host_timeout, g_watch.status_frames - 25u);

    /* Only a heartbeat clears it. */
    ts_host_heartbeat(1u, (uint8_t)PN_HOST_SESSION_ACTIVE);
    step();
    PN_CHECK_EQ(pn_node_flags(&g_node), 0u);
}

static void test_irregular_ticks_keep_the_status_phase(void)
{
    ts_rng_t rng;
    unsigned long slot = 0u;
    unsigned long bad = 0u;
    size_t seen = 0u;

    power_on_at(0u);
    ts_rng_seed(&rng, 0x2545F491u);
    ts_link_clear(&g_link);

    /* The caller is late at random: 1, 2 or 3 ms between ticks. Every STATUS
     * leaves on the first tick at or after its nominal time (a multiple of
     * 20 ms), so the lateness never accumulates. */
    while (pn_hal_sim_time() < 200000u) {
        if ((pn_hal_sim_time() % 100u) < 3u) {
            ts_host_heartbeat(0u, (uint8_t)PN_HOST_SESSION_ACTIVE);
        }
        pn_hal_sim_advance(1u + ts_rng_below(&rng, 3u));
        pn_node_tick(&g_node);
        ts_link_drain(&g_link);
        for (; seen < g_link.log_count; seen++) {
            if (g_link.log[seen].type == PN_FRAME_STATUS) {
                const uint32_t up = g_link.log[seen].payload.status.uptime_ms;

                slot++;
                if (((up / PN_STATUS_PERIOD_MS) != slot) || ((up % PN_STATUS_PERIOD_MS) > 2u)) {
                    bad++;
                }
            }
        }
        if (g_link.log_count > (TS_LOG_CAPACITY / 2u)) {
            ts_link_clear(&g_link);
            seen = 0u;
        }
    }
    PN_CHECK_EQ(bad, 0u);
    PN_CHECK_EQ(slot, pn_hal_sim_time() / PN_STATUS_PERIOD_MS);
    PN_CHECK_EQ(g_watch.status_frames, slot);
    PN_CHECK_EQ(g_watch.status_with_host_timeout, 0u);
    PN_CHECK_EQ(g_watch.seq_breaks, 0u);
    PN_CHECK_EQ(g_link.errors, 0u);
}

static void test_debounce_counts_samples_not_milliseconds(void)
{
    const pn_frame_t *f;
    unsigned i;

    power_on_at(0u);
    ts_host_heartbeat(0u, (uint8_t)PN_HOST_SESSION_ACTIVE);
    for (i = 0u; i < 100u; i++) {
        step();
    }
    ts_link_clear(&g_link);

    /* Ticks 3 ms apart: the clutch still needs 5 samples (it is the caller
     * who must tick every 1 ms for a sample to mean 1 ms). */
    pn_hal_sim_set_clutch(true);
    for (i = 0u; i < 4u; i++) {
        pn_hal_sim_advance(3u);
        pn_node_tick(&g_node);
        ts_link_drain(&g_link);
    }
    PN_CHECK_EQ(ts_count_events(&g_link, (uint8_t)PN_EVENT_CLUTCH_DOWN), 0u);
    pn_hal_sim_advance(3u);
    pn_node_tick(&g_node);
    ts_link_drain(&g_link);
    f = ts_find_event(&g_link, (uint8_t)PN_EVENT_CLUTCH_DOWN);
    PN_CHECK(f != NULL);
    if (f != NULL) {
        PN_CHECK_EQ(f->payload.event.uptime_ms, 115u);
    }
}

static void test_stall_is_followed_by_one_status_not_a_burst(void)
{
    const pn_frame_t *f;
    unsigned i;

    power_on_at(0u);
    ts_host_heartbeat(0u, (uint8_t)PN_HOST_SESSION_ACTIVE);
    for (i = 0u; i < 100u; i++) {
        step();
    }
    PN_CHECK_EQ(pn_node_flags(&g_node), 0u);
    ts_link_clear(&g_link);

    /* The loop does not run for 1000 ms (no watchdog in this test). The
     * clutch is pressed meanwhile. */
    pn_hal_sim_set_clutch(true);
    pn_hal_sim_advance(1000u);
    step(); /* t = 1101 */

    /* One STATUS, stamped with the current time; the 50 missed ones are not
     * sent. The host has been silent for more than 500 ms: host_timeout.
     * The loop was blind for more than PN_MAX_SAMPLE_GAP_MS, so the stop is
     * reported asserted again (EVENT first) until the loop is seen closed
     * for 50 samples; one sample of the clutch is not a press. */
    PN_CHECK_EQ(g_link.log_count, 2u);
    f = &g_link.log[0];
    PN_CHECK_EQ(f->type, PN_FRAME_EVENT);
    PN_CHECK_EQ(f->payload.event.event_code, PN_EVENT_STOP_ASSERTED);
    PN_CHECK_EQ(f->payload.event.uptime_ms, 1101u);
    PN_CHECK_EQ(f->payload.event.flags, PN_FLAG_HOST_TIMEOUT);
    f = ts_last(&g_link, (uint8_t)PN_FRAME_STATUS);
    PN_CHECK(f != NULL);
    if (f != NULL) {
        PN_CHECK_EQ(f->payload.status.uptime_ms, 1101u);
        PN_CHECK_EQ(f->payload.status.flags, PN_FLAG_HOST_TIMEOUT);
        PN_CHECK_EQ(f->payload.status.inputs, PN_INPUT_STOP_ASSERTED);
    }
    PN_CHECK_EQ(pn_node_stats(&g_node)->sample_gaps, 1u);

    /* From there on: one STATUS every 20 ms, in the new phase. */
    for (i = 0u; i < 40u; i++) {
        step(); /* up to t = 1141 */
    }
    PN_CHECK_EQ(ts_count(&g_link, (uint8_t)PN_FRAME_STATUS), 3u);
    f = ts_nth(&g_link, (uint8_t)PN_FRAME_STATUS, 1u);
    PN_CHECK((f != NULL) && (f->payload.status.uptime_ms == 1121u));
    f = ts_nth(&g_link, (uint8_t)PN_FRAME_STATUS, 2u);
    PN_CHECK((f != NULL) && (f->payload.status.uptime_ms == 1141u));
    /* The clutch needed its 5 samples after the stall (t = 1101 .. 1105). */
    f = ts_find_event(&g_link, (uint8_t)PN_EVENT_CLUTCH_DOWN);
    PN_CHECK(f != NULL);
    if (f != NULL) {
        PN_CHECK_EQ(f->payload.event.uptime_ms, 1105u);
    }

    /* A delay shorter than one period keeps the phase: the STATUS due at
     * t = 1161 leaves late, at t = 1165, and the next one at t = 1181.
     * (24 ms without a tick is also a blind interval: the clutch, pressed
     * since t = 1105, is reported released and has to be seen again.) */
    ts_link_clear(&g_link);
    pn_hal_sim_advance(23u);
    step(); /* t = 1165 */
    f = ts_last(&g_link, (uint8_t)PN_FRAME_STATUS);
    PN_CHECK((f != NULL) && (f->payload.status.uptime_ms == 1165u));
    PN_CHECK((f != NULL) && (f->payload.status.inputs == PN_INPUT_STOP_ASSERTED));
    f = ts_find_event(&g_link, (uint8_t)PN_EVENT_CLUTCH_UP);
    PN_CHECK((f != NULL) && (f->payload.event.uptime_ms == 1165u));
    for (i = 0u; i < 16u; i++) {
        step(); /* up to t = 1181 */
    }
    PN_CHECK_EQ(ts_count(&g_link, (uint8_t)PN_FRAME_STATUS), 2u);
    f = ts_last(&g_link, (uint8_t)PN_FRAME_STATUS);
    PN_CHECK((f != NULL) && (f->payload.status.uptime_ms == 1181u));

    /* A delay of exactly one period: the missed frame is skipped. */
    ts_link_clear(&g_link);
    pn_hal_sim_advance(39u);
    step(); /* t = 1221: the frames of t = 1201 and t = 1221 were due */
    PN_CHECK_EQ(ts_count(&g_link, (uint8_t)PN_FRAME_STATUS), 1u);
    f = ts_last(&g_link, (uint8_t)PN_FRAME_STATUS);
    PN_CHECK((f != NULL) && (f->payload.status.uptime_ms == 1221u));
    for (i = 0u; i < 20u; i++) {
        step(); /* up to t = 1241 */
    }
    PN_CHECK_EQ(ts_count(&g_link, (uint8_t)PN_FRAME_STATUS), 2u);
    PN_CHECK_EQ(g_watch.seq_breaks, 0u);
    PN_CHECK_EQ(g_link.errors, 0u);
}

/* Longest run of consecutive 1 ms ticks without a STATUS, over `ticks`. */
static uint32_t longest_status_silence(uint32_t ticks)
{
    uint32_t silence = 0u;
    uint32_t longest = 0u;
    uint32_t i;

    for (i = 0u; i < ticks; i++) {
        const unsigned long before = g_watch.status_frames;

        step();
        if (g_watch.status_frames != before) {
            silence = 0u;
        } else {
            silence++;
            if (silence > longest) {
                longest = silence;
            }
        }
    }
    return longest;
}

/*
 * The millisecond counter of a port can misbehave: one wrong reading (a
 * 32-bit load that is not atomic), a step back, a jump. STATUS must keep
 * going, "always" (contract, section 8.3), instead of waiting for a deadline
 * that such a reading left far away; the inputs go through the blind
 * interval rule, which is the safe side.
 */
static void test_status_survives_clock_discontinuities(void)
{
    static const uint32_t forward_jumps[] = {65536u,      0x01000000u, 0x7FFFFFF0u,
                                             0x80000000u, 0x80000019u, 0xFFFF0000u};
    static const uint32_t starts[] = {0u, 4000000u, 0xFFFFFC00u};
    size_t s;
    size_t k;
    unsigned i;

    for (s = 0u; s < (sizeof starts / sizeof starts[0]); s++) {
        /* (a) One wrong reading, ahead of the real time, then the real time
         * again. */
        for (k = 0u; k < (sizeof forward_jumps / sizeof forward_jumps[0]); k++) {
            uint32_t t;
            uint32_t feeds;

            power_on_at(starts[s]);
            for (i = 0u; i < 1000u; i++) {
                step();
            }
            PN_CHECK_EQ(pn_node_inputs(&g_node), 0u);
            t = pn_hal_sim_time();
            pn_hal_sim_set_time(t + 1u + forward_jumps[k]);
            pn_node_tick(&g_node);
            pn_hal_sim_set_time(t + 1u);
            feeds = pn_hal_sim_wdt_feed_count();
            PN_CHECK(longest_status_silence(2000u) < PN_STATUS_PERIOD_MS);
            /* The loop is healthy: the watchdog is fed on every tick. */
            PN_CHECK_EQ(pn_hal_sim_wdt_feed_count() - feeds, 2000u);
            /* The node did not trust what it knew about the inputs. */
            PN_CHECK(pn_node_stats(&g_node)->sample_gaps >= 1u);
            PN_CHECK(g_watch.events >= 4u); /* boot, release, assert, release */
            PN_CHECK_EQ(pn_node_inputs(&g_node), 0u);
            PN_CHECK_EQ(g_link.errors, 0u);
        }

        /* (b) The counter steps back and goes on from there. */
        for (k = 0u; k < 4u; k++) {
            static const uint32_t back[] = {1u, 21u, 3600000u, 0x80000000u};
            uint32_t feeds;

            power_on_at(starts[s]);
            for (i = 0u; i < 1000u; i++) {
                step();
            }
            pn_hal_sim_set_time(pn_hal_sim_time() - back[k]);
            feeds = pn_hal_sim_wdt_feed_count();
            PN_CHECK(longest_status_silence(2000u) < PN_STATUS_PERIOD_MS + 1u);
            PN_CHECK(pn_hal_sim_wdt_feed_count() - feeds >= 1999u);
            PN_CHECK_EQ(pn_node_inputs(&g_node), 0u);
            PN_CHECK_EQ(g_link.errors, 0u);
        }

        /* (c) The counter jumps ahead and goes on from there. */
        for (k = 0u; k < (sizeof forward_jumps / sizeof forward_jumps[0]); k++) {
            uint32_t feeds;

            power_on_at(starts[s]);
            for (i = 0u; i < 1000u; i++) {
                step();
            }
            pn_hal_sim_advance(forward_jumps[k]);
            feeds = pn_hal_sim_wdt_feed_count();
            PN_CHECK(longest_status_silence(2000u) < PN_STATUS_PERIOD_MS);
            PN_CHECK_EQ(pn_hal_sim_wdt_feed_count() - feeds, 2000u);
            PN_CHECK_EQ(pn_node_inputs(&g_node), 0u);
            PN_CHECK_EQ(g_link.errors, 0u);
        }
    }
}

int main(void)
{
    PN_RUN(test_status_every_20_ms_across_seq_wraps);
    PN_RUN(test_millisecond_counter_wraps_at_2_pow_32);
    PN_RUN(test_host_timeout_deadline_across_the_wrap);
    PN_RUN(test_host_timeout_is_latched_over_a_long_silence);
    PN_RUN(test_irregular_ticks_keep_the_status_phase);
    PN_RUN(test_debounce_counts_samples_not_milliseconds);
    PN_RUN(test_stall_is_followed_by_one_status_not_a_burst);
    PN_RUN(test_status_survives_clock_discontinuities);
    return pn_test_finish();
}
