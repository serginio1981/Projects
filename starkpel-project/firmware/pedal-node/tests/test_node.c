#include <string.h>

#include "pn_cobs.h"
#include "pn_crc16.h"
#include "pn_hal_sim.h"
#include "pn_node.h"
#include "pn_test.h"
#include "test_support.h"

/*
 * Time convention of these tests: pn_node_init runs at simulated time 0 and
 * a run of n ticks executes them at times previous + 1 .. previous + n.
 *
 * run_silent: no host on the line. run_hosted: a host that sends
 * HOST_HEARTBEAT at 10 Hz (see ts_run_with_host), so that host_timeout stays
 * clear.
 */

static pn_node_t g_node;
static ts_link_t g_link;

static void run_silent(uint32_t ticks)
{
    ts_run(&g_node, &g_link, ticks);
}

static void run_hosted(uint32_t ticks, uint8_t host_state)
{
    ts_run_with_host(&g_node, &g_link, ticks, host_state);
}

/* Power-on with default inputs (stop loop closed), nothing run yet. */
static void power_on(void)
{
    pn_hal_sim_reset();
    ts_link_init(&g_link, NULL, NULL);
    ts_boot(&g_node, &g_link);
}

/*
 * Power-on and run until t = 100 ms with a host that reports an active
 * session: its first heartbeat is processed at t = 1 (so host_timeout would
 * come back at t = 501 without further heartbeats) and the stop is released
 * at t = 51. Ends with the LED idle and an empty frame log.
 */
static void power_on_and_settle(void)
{
    power_on();
    run_hosted(100u, (uint8_t)PN_HOST_SESSION_ACTIVE);
    PN_CHECK_EQ(pn_node_inputs(&g_node), 0u);
    PN_CHECK_EQ(pn_node_flags(&g_node), 0u);
    PN_CHECK_EQ(pn_node_led_state(&g_node), PN_LED_IDLE);
    PN_CHECK_EQ(pn_node_stats(&g_node)->rx_frames, 1u);
    ts_link_clear(&g_link);
}

/* Sends one heartbeat and runs the tick that processes it. */
static void heartbeat_and_tick(uint16_t seq, uint8_t host_state)
{
    ts_host_heartbeat(seq, host_state);
    run_silent(1u);
}

/* Seals a hand-made raw frame, COBS-encodes it and sends it to the node. */
static void send_raw(uint8_t *raw, size_t len_with_crc)
{
    uint8_t wire[64];
    size_t enc_len = 0u;
    const uint16_t crc = pn_crc16(raw, len_with_crc - 2u);

    raw[len_with_crc - 2u] = (uint8_t)(crc & 0xFFu);
    raw[len_with_crc - 1u] = (uint8_t)(crc >> 8);
    PN_CHECK_EQ(pn_cobs_encode(raw, len_with_crc, wire, sizeof wire - 1u, &enc_len), PN_COBS_OK);
    wire[enc_len] = 0x00u;
    ts_host_send_bytes(wire, enc_len + 1u);
}

static uint32_t total_rejects(const pn_node_stats_t *st)
{
    return st->rx_rejects.cobs_errors + st->rx_rejects.length_errors +
           st->rx_rejects.crc_errors + st->rx_rejects.version_errors +
           st->rx_rejects.type_errors + st->rx_rejects.field_errors;
}

/* ------------------------------------------------------------------------ */
/* Boot                                                                      */
/* ------------------------------------------------------------------------ */

static void test_boot_sequence_without_host(void)
{
    const pn_frame_t *f;

    pn_hal_sim_reset();
    pn_hal_sim_set_identity(3u, 0x12345678u);
    ts_link_init(&g_link, NULL, NULL);
    ts_boot(&g_node, &g_link);

    /* HELLO, then the boot EVENT, before any tick. */
    PN_CHECK_EQ(g_link.log_count, 2u);
    f = &g_link.log[0];
    PN_CHECK_EQ(f->type, PN_FRAME_HELLO);
    PN_CHECK_EQ(f->seq, 0u);
    PN_CHECK_EQ(f->payload.hello.fw_major, PN_FW_VERSION_MAJOR);
    PN_CHECK_EQ(f->payload.hello.fw_minor, PN_FW_VERSION_MINOR);
    PN_CHECK_EQ(f->payload.hello.fw_patch, PN_FW_VERSION_PATCH);
    PN_CHECK_EQ(f->payload.hello.hw_rev, 3u);
    PN_CHECK_EQ(f->payload.hello.device_serial, 0x12345678u);
    f = &g_link.log[1];
    PN_CHECK_EQ(f->type, PN_FRAME_EVENT);
    PN_CHECK_EQ(f->seq, 1u);
    PN_CHECK_EQ(f->payload.event.event_code, PN_EVENT_BOOT);
    PN_CHECK_EQ(f->payload.event.uptime_ms, 0u);
    /* Safe initial state: stop asserted until proven closed for 50 ms, and
     * host_timeout until the first heartbeat. */
    PN_CHECK_EQ(f->payload.event.inputs, PN_INPUT_STOP_ASSERTED);
    PN_CHECK_EQ(f->payload.event.flags, PN_FLAG_HOST_TIMEOUT);
    PN_CHECK_EQ(pn_hal_sim_led(), PN_LED_STOPPED_OR_FAULT);
    PN_CHECK_EQ(pn_hal_sim_led_write_count(), 1u);

    /* No STATUS before t = 20. */
    run_silent(19u);
    PN_CHECK_EQ(g_link.log_count, 2u);
    run_silent(1u);
    PN_CHECK_EQ(g_link.log_count, 3u);
    f = &g_link.log[2];
    PN_CHECK_EQ(f->type, PN_FRAME_STATUS);
    PN_CHECK_EQ(f->seq, 2u);
    PN_CHECK_EQ(f->payload.status.uptime_ms, 20u);
    PN_CHECK_EQ(f->payload.status.inputs, PN_INPUT_STOP_ASSERTED);
    PN_CHECK_EQ(f->payload.status.flags, PN_FLAG_HOST_TIMEOUT);
    PN_CHECK_EQ(f->payload.status.led_state, PN_LED_STOPPED_OR_FAULT);

    /* The loop is closed from the first sample (t = 1): the stop is released
     * 50 ms later, at t = 51, not before. */
    run_silent(30u); /* t = 50 */
    PN_CHECK_EQ(ts_count_events(&g_link, (uint8_t)PN_EVENT_STOP_RELEASED), 0u);
    PN_CHECK_EQ(g_link.log_count, 4u); /* + STATUS at t = 40 */
    run_silent(1u); /* t = 51 */
    PN_CHECK_EQ(g_link.log_count, 5u);
    f = &g_link.log[4];
    PN_CHECK_EQ(f->type, PN_FRAME_EVENT);
    PN_CHECK_EQ(f->seq, 4u);
    PN_CHECK_EQ(f->payload.event.event_code, PN_EVENT_STOP_RELEASED);
    PN_CHECK_EQ(f->payload.event.uptime_ms, 51u);
    PN_CHECK_EQ(f->payload.event.inputs, 0u);
    PN_CHECK_EQ(f->payload.event.flags, PN_FLAG_HOST_TIMEOUT);
    /* Without a host the LED stays in "stopped or fault". */
    PN_CHECK_EQ(pn_hal_sim_led(), PN_LED_STOPPED_OR_FAULT);
    PN_CHECK_EQ(pn_hal_sim_led_write_count(), 1u);

    run_silent(9u); /* t = 60 */
    f = ts_last(&g_link, (uint8_t)PN_FRAME_STATUS);
    PN_CHECK(f != NULL);
    if (f != NULL) {
        PN_CHECK_EQ(f->seq, 5u);
        PN_CHECK_EQ(f->payload.status.uptime_ms, 60u);
        PN_CHECK_EQ(f->payload.status.inputs, 0u);
        PN_CHECK_EQ(f->payload.status.flags, PN_FLAG_HOST_TIMEOUT);
        PN_CHECK_EQ(f->payload.status.led_state, PN_LED_STOPPED_OR_FAULT);
    }
    PN_CHECK_EQ(g_link.errors, 0u);
}

static void test_boot_sequence_with_host(void)
{
    const pn_frame_t *f;

    power_on();
    /* The first heartbeat clears host_timeout in the tick that processes it;
     * the stop is still asserted, so the LED does not change yet. */
    run_hosted(1u, (uint8_t)PN_HOST_SESSION_ACTIVE); /* t = 1 */
    PN_CHECK_EQ(pn_node_flags(&g_node), 0u);
    PN_CHECK_EQ(pn_node_inputs(&g_node), PN_INPUT_STOP_ASSERTED);
    PN_CHECK_EQ(pn_hal_sim_led(), PN_LED_STOPPED_OR_FAULT);
    PN_CHECK_EQ(pn_hal_sim_led_write_count(), 1u);

    run_hosted(49u, (uint8_t)PN_HOST_SESSION_ACTIVE); /* t = 50 */
    PN_CHECK_EQ(pn_node_inputs(&g_node), PN_INPUT_STOP_ASSERTED);
    run_hosted(1u, (uint8_t)PN_HOST_SESSION_ACTIVE); /* t = 51 */
    f = ts_find_event(&g_link, (uint8_t)PN_EVENT_STOP_RELEASED);
    PN_CHECK(f != NULL);
    if (f != NULL) {
        PN_CHECK_EQ(f->payload.event.uptime_ms, 51u);
        PN_CHECK_EQ(f->payload.event.inputs, 0u);
        PN_CHECK_EQ(f->payload.event.flags, 0u);
    }
    PN_CHECK_EQ(pn_hal_sim_led(), PN_LED_IDLE);
    PN_CHECK_EQ(pn_hal_sim_led_write_count(), 2u);

    run_hosted(9u, (uint8_t)PN_HOST_SESSION_ACTIVE); /* t = 60 */
    f = ts_last(&g_link, (uint8_t)PN_FRAME_STATUS);
    PN_CHECK(f != NULL);
    if (f != NULL) {
        PN_CHECK_EQ(f->payload.status.uptime_ms, 60u);
        PN_CHECK_EQ(f->payload.status.inputs, 0u);
        PN_CHECK_EQ(f->payload.status.flags, 0u);
        PN_CHECK_EQ(f->payload.status.led_state, PN_LED_IDLE);
    }
    PN_CHECK_EQ(g_link.errors, 0u);
}

static void test_boot_with_open_stop_loop_stays_stopped(void)
{
    const pn_frame_t *f;

    pn_hal_sim_reset();
    pn_hal_sim_set_stop_loop_closed(false); /* cable unplugged or button held */
    ts_link_init(&g_link, NULL, NULL);
    ts_boot(&g_node, &g_link);
    run_hosted(200u, (uint8_t)PN_HOST_SESSION_ACTIVE);

    /* Already asserted at boot: no stop EVENT at all, STATUS says stopped. */
    PN_CHECK_EQ(ts_count(&g_link, (uint8_t)PN_FRAME_EVENT), 1u); /* boot only */
    f = ts_last(&g_link, (uint8_t)PN_FRAME_STATUS);
    PN_CHECK(f != NULL);
    if (f != NULL) {
        PN_CHECK_EQ(f->payload.status.inputs, PN_INPUT_STOP_ASSERTED);
        PN_CHECK_EQ(f->payload.status.flags, 0u);
        PN_CHECK_EQ(f->payload.status.led_state, PN_LED_STOPPED_OR_FAULT);
    }

    /* Loop closed from t = 201: released at t = 251. */
    pn_hal_sim_set_stop_loop_closed(true);
    run_hosted(50u, (uint8_t)PN_HOST_SESSION_ACTIVE); /* t = 250 */
    PN_CHECK_EQ(ts_count_events(&g_link, (uint8_t)PN_EVENT_STOP_RELEASED), 0u);
    run_hosted(1u, (uint8_t)PN_HOST_SESSION_ACTIVE); /* t = 251 */
    f = ts_find_event(&g_link, (uint8_t)PN_EVENT_STOP_RELEASED);
    PN_CHECK(f != NULL);
    if (f != NULL) {
        PN_CHECK_EQ(f->payload.event.uptime_ms, 251u);
    }
    PN_CHECK_EQ(pn_hal_sim_led(), PN_LED_IDLE);
}

static void test_watchdog_reset_flag_comes_from_reset_cause(void)
{
    const pn_frame_t *f;

    pn_hal_sim_reset();
    pn_hal_sim_set_reset_cause(PN_RESET_WATCHDOG);
    ts_link_init(&g_link, NULL, NULL);
    ts_boot(&g_node, &g_link);
    run_silent(20u);
    f = ts_find_event(&g_link, (uint8_t)PN_EVENT_BOOT);
    PN_CHECK(f != NULL);
    if (f != NULL) {
        PN_CHECK_EQ(f->payload.event.flags, PN_FLAG_WATCHDOG_RESET | PN_FLAG_HOST_TIMEOUT);
    }
    f = ts_last(&g_link, (uint8_t)PN_FRAME_STATUS);
    PN_CHECK(f != NULL);
    if (f != NULL) {
        PN_CHECK_EQ(f->payload.status.flags, PN_FLAG_WATCHDOG_RESET | PN_FLAG_HOST_TIMEOUT);
    }
    /* The flag describes the last reset: it stays set for the whole run,
     * whatever happens to host_timeout. */
    run_hosted(600u, (uint8_t)PN_HOST_IDLE);
    PN_CHECK_EQ(pn_node_flags(&g_node), PN_FLAG_WATCHDOG_RESET);
    run_silent(600u);
    PN_CHECK_EQ(pn_node_flags(&g_node), PN_FLAG_WATCHDOG_RESET | PN_FLAG_HOST_TIMEOUT);

    pn_hal_sim_reset();
    pn_hal_sim_set_reset_cause(PN_RESET_OTHER);
    ts_link_init(&g_link, NULL, NULL);
    ts_boot(&g_node, &g_link);
    PN_CHECK_EQ(pn_node_flags(&g_node), PN_FLAG_HOST_TIMEOUT);

    power_on();
    PN_CHECK_EQ(pn_node_flags(&g_node), PN_FLAG_HOST_TIMEOUT);
}

/* ------------------------------------------------------------------------ */
/* Inputs                                                                    */
/* ------------------------------------------------------------------------ */

static void test_clutch_events_after_5_ms(void)
{
    const pn_frame_t *f;

    power_on_and_settle(); /* t = 100 */

    /* Pressed from the sample at t = 101: clutch_down at t = 106. */
    pn_hal_sim_set_clutch(true);
    run_silent(5u); /* t = 105 */
    PN_CHECK_EQ(ts_count(&g_link, (uint8_t)PN_FRAME_EVENT), 0u);
    PN_CHECK_EQ(pn_node_inputs(&g_node), 0u);
    run_silent(1u); /* t = 106 */
    PN_CHECK_EQ(ts_count(&g_link, (uint8_t)PN_FRAME_EVENT), 1u);
    f = ts_find_event(&g_link, (uint8_t)PN_EVENT_CLUTCH_DOWN);
    PN_CHECK(f != NULL);
    if (f != NULL) {
        PN_CHECK_EQ(f->payload.event.uptime_ms, 106u);
        PN_CHECK_EQ(f->payload.event.inputs, PN_INPUT_CLUTCH_PRESSED);
        PN_CHECK_EQ(f->payload.event.flags, 0u);
    }

    /* Released from t = 107: clutch_up at t = 112. */
    pn_hal_sim_set_clutch(false);
    run_silent(5u); /* t = 111 */
    PN_CHECK_EQ(ts_count(&g_link, (uint8_t)PN_FRAME_EVENT), 1u);
    run_silent(1u); /* t = 112 */
    f = ts_find_event(&g_link, (uint8_t)PN_EVENT_CLUTCH_UP);
    PN_CHECK(f != NULL);
    if (f != NULL) {
        PN_CHECK_EQ(f->payload.event.uptime_ms, 112u);
        PN_CHECK_EQ(f->payload.event.inputs, 0u);
    }
    PN_CHECK_EQ(ts_count(&g_link, (uint8_t)PN_FRAME_EVENT), 2u);
}

static void test_aux_events_after_5_ms(void)
{
    const pn_frame_t *f;

    power_on_and_settle(); /* t = 100 */
    pn_hal_sim_set_aux(true);
    run_silent(5u);
    PN_CHECK_EQ(ts_count(&g_link, (uint8_t)PN_FRAME_EVENT), 0u);
    run_silent(1u); /* t = 106 */
    f = ts_find_event(&g_link, (uint8_t)PN_EVENT_AUX_DOWN);
    PN_CHECK(f != NULL);
    if (f != NULL) {
        PN_CHECK_EQ(f->payload.event.uptime_ms, 106u);
        PN_CHECK_EQ(f->payload.event.inputs, PN_INPUT_AUX_PRESSED);
    }
    /* The aux pedal does not drive the LED. */
    PN_CHECK_EQ(pn_hal_sim_led(), PN_LED_IDLE);
    pn_hal_sim_set_aux(false);
    run_silent(5u);
    PN_CHECK_EQ(ts_count_events(&g_link, (uint8_t)PN_EVENT_AUX_UP), 0u);
    run_silent(1u); /* t = 112 */
    f = ts_find_event(&g_link, (uint8_t)PN_EVENT_AUX_UP);
    PN_CHECK(f != NULL);
    if (f != NULL) {
        PN_CHECK_EQ(f->payload.event.uptime_ms, 112u);
        PN_CHECK_EQ(f->payload.event.inputs, 0u);
    }
    PN_CHECK_EQ(ts_count(&g_link, (uint8_t)PN_FRAME_EVENT), 2u);
}

static void test_contact_bounce_produces_one_event(void)
{
    unsigned i;

    power_on_and_settle();

    /* 40 ms of bounce (the level changes every 1 to 4 ms), then stable. */
    for (i = 0u; i < 40u; i++) {
        pn_hal_sim_set_clutch(((i * 7u) % 5u) < 2u);
        pn_hal_sim_set_aux((i % 4u) < 2u);
        run_hosted(1u, (uint8_t)PN_HOST_SESSION_ACTIVE);
    }
    PN_CHECK_EQ(ts_count(&g_link, (uint8_t)PN_FRAME_EVENT), 0u);

    pn_hal_sim_set_clutch(true);
    pn_hal_sim_set_aux(true);
    run_hosted(30u, (uint8_t)PN_HOST_SESSION_ACTIVE);
    PN_CHECK_EQ(ts_count_events(&g_link, (uint8_t)PN_EVENT_CLUTCH_DOWN), 1u);
    PN_CHECK_EQ(ts_count_events(&g_link, (uint8_t)PN_EVENT_AUX_DOWN), 1u);
    PN_CHECK_EQ(ts_count(&g_link, (uint8_t)PN_FRAME_EVENT), 2u);

    /* Bounce on release as well. */
    for (i = 0u; i < 40u; i++) {
        pn_hal_sim_set_clutch((i % 3u) == 0u);
        run_hosted(1u, (uint8_t)PN_HOST_SESSION_ACTIVE);
    }
    PN_CHECK_EQ(ts_count_events(&g_link, (uint8_t)PN_EVENT_CLUTCH_UP), 0u);
    pn_hal_sim_set_clutch(false);
    run_hosted(30u, (uint8_t)PN_HOST_SESSION_ACTIVE);
    PN_CHECK_EQ(ts_count_events(&g_link, (uint8_t)PN_EVENT_CLUTCH_UP), 1u);
    PN_CHECK_EQ(ts_count_events(&g_link, (uint8_t)PN_EVENT_CLUTCH_DOWN), 1u);
    PN_CHECK_EQ(ts_count(&g_link, (uint8_t)PN_FRAME_EVENT), 3u);
}

static void test_stop_asserts_on_first_open_sample(void)
{
    const pn_frame_t *f;

    power_on_and_settle(); /* t = 100 */

    /* One tick with the loop open is enough, and the EVENT is handed to the
     * transmitter within that same tick. */
    pn_hal_sim_set_stop_loop_closed(false);
    pn_hal_sim_advance(1u); /* t = 101 */
    pn_node_tick(&g_node);
    PN_CHECK_EQ(pn_hal_sim_tx_pending(), 16u);
    PN_CHECK_EQ(pn_hal_sim_led(), PN_LED_STOPPED_OR_FAULT);
    ts_link_drain(&g_link);
    PN_CHECK_EQ(g_link.log_count, 1u);
    f = ts_find_event(&g_link, (uint8_t)PN_EVENT_STOP_ASSERTED);
    PN_CHECK(f != NULL);
    if (f != NULL) {
        PN_CHECK_EQ(f->payload.event.uptime_ms, 101u);
        PN_CHECK_EQ(f->payload.event.inputs, PN_INPUT_STOP_ASSERTED);
    }
}

static void test_stop_releases_only_after_50_ms_closed(void)
{
    const uint8_t host = (uint8_t)PN_HOST_SESSION_ACTIVE;
    const pn_frame_t *f;
    unsigned round;

    power_on_and_settle(); /* t = 100 */
    pn_hal_sim_set_stop_loop_closed(false);
    run_hosted(1u, host); /* t = 101: asserted */
    PN_CHECK_EQ(ts_count_events(&g_link, (uint8_t)PN_EVENT_STOP_ASSERTED), 1u);

    /* Closed for 50 samples and then open for one, ten times over: the
     * release never completes, and no second "asserted" EVENT is sent. */
    for (round = 0u; round < 10u; round++) {
        pn_hal_sim_set_stop_loop_closed(true);
        run_hosted(50u, host);
        pn_hal_sim_set_stop_loop_closed(false);
        run_hosted(1u, host);
    }
    PN_CHECK_EQ(ts_count_events(&g_link, (uint8_t)PN_EVENT_STOP_RELEASED), 0u);
    PN_CHECK_EQ(ts_count_events(&g_link, (uint8_t)PN_EVENT_STOP_ASSERTED), 1u);
    PN_CHECK_EQ(pn_node_inputs(&g_node), PN_INPUT_STOP_ASSERTED);

    /* t = 611 now. Closed from the sample at t = 612: released at t = 662. */
    PN_CHECK_EQ(pn_hal_sim_time(), 611u);
    pn_hal_sim_set_stop_loop_closed(true);
    run_hosted(50u, host); /* t = 661 */
    PN_CHECK_EQ(ts_count_events(&g_link, (uint8_t)PN_EVENT_STOP_RELEASED), 0u);
    run_hosted(1u, host); /* t = 662 */
    f = ts_find_event(&g_link, (uint8_t)PN_EVENT_STOP_RELEASED);
    PN_CHECK(f != NULL);
    if (f != NULL) {
        PN_CHECK_EQ(f->payload.event.uptime_ms, 662u);
        PN_CHECK_EQ(f->payload.event.inputs, 0u);
        PN_CHECK_EQ(f->payload.event.flags, 0u);
    }

    /* A 1 ms interruption of the loop (a glitch or a very short press) is a
     * stop: asserted at once, released 50 ms after the loop closes again. */
    ts_link_clear(&g_link);
    pn_hal_sim_set_stop_loop_closed(false);
    run_hosted(1u, host); /* t = 663 */
    pn_hal_sim_set_stop_loop_closed(true);
    run_hosted(50u, host); /* t = 713 */
    PN_CHECK_EQ(ts_count_events(&g_link, (uint8_t)PN_EVENT_STOP_ASSERTED), 1u);
    PN_CHECK_EQ(ts_count_events(&g_link, (uint8_t)PN_EVENT_STOP_RELEASED), 0u);
    run_hosted(1u, host); /* t = 714 */
    f = ts_find_event(&g_link, (uint8_t)PN_EVENT_STOP_RELEASED);
    PN_CHECK(f != NULL);
    if (f != NULL) {
        PN_CHECK_EQ(f->payload.event.uptime_ms, 714u);
    }
}

static void test_events_in_one_tick_are_ordered_and_cumulative(void)
{
    const pn_frame_t *f;

    power_on_and_settle(); /* t = 100 */

    /* Clutch and aux pressed together: both change at t = 106. The stop
     * loop opens so that its first open sample is also at t = 106. */
    pn_hal_sim_set_clutch(true);
    pn_hal_sim_set_aux(true);
    run_silent(5u); /* t = 105 */
    pn_hal_sim_set_stop_loop_closed(false);
    run_silent(1u); /* t = 106 */

    PN_CHECK_EQ(g_link.log_count, 3u);
    /* Order: stop, clutch, aux. Each EVENT carries the inputs after it. */
    f = &g_link.log[0];
    PN_CHECK_EQ(f->payload.event.event_code, PN_EVENT_STOP_ASSERTED);
    PN_CHECK_EQ(f->payload.event.inputs, PN_INPUT_STOP_ASSERTED);
    f = &g_link.log[1];
    PN_CHECK_EQ(f->payload.event.event_code, PN_EVENT_CLUTCH_DOWN);
    PN_CHECK_EQ(f->payload.event.inputs, PN_INPUT_STOP_ASSERTED | PN_INPUT_CLUTCH_PRESSED);
    f = &g_link.log[2];
    PN_CHECK_EQ(f->payload.event.event_code, PN_EVENT_AUX_DOWN);
    PN_CHECK_EQ(f->payload.event.inputs,
                PN_INPUT_STOP_ASSERTED | PN_INPUT_CLUTCH_PRESSED | PN_INPUT_AUX_PRESSED);
    PN_CHECK_EQ(g_link.log[0].payload.event.uptime_ms, 106u);
    PN_CHECK_EQ(g_link.log[2].payload.event.uptime_ms, 106u);
    /* Consecutive sequence numbers. */
    PN_CHECK_EQ((uint16_t)(g_link.log[1].seq - g_link.log[0].seq), 1u);
    PN_CHECK_EQ((uint16_t)(g_link.log[2].seq - g_link.log[1].seq), 1u);
}

static void test_inputs_are_sampled_once_per_tick(void)
{
    power_on();
    PN_CHECK_EQ(pn_hal_sim_input_read_count(), 0u);
    run_silent(250u);
    PN_CHECK_EQ(pn_hal_sim_input_read_count(), 250u);
}

/* ------------------------------------------------------------------------ */
/* Host frames, LED                                                          */
/* ------------------------------------------------------------------------ */

static void test_hello_on_request(void)
{
    const pn_frame_t *f;
    uint16_t seq_before;
    unsigned i;

    pn_hal_sim_reset();
    pn_hal_sim_set_identity(7u, 0xA1B2C3D4u);
    ts_link_init(&g_link, NULL, NULL);
    ts_boot(&g_node, &g_link);
    run_silent(105u);
    f = ts_last(&g_link, (uint8_t)PN_FRAME_STATUS); /* the one at t = 100 */
    PN_CHECK(f != NULL);
    seq_before = (f != NULL) ? f->seq : 0u;
    ts_link_clear(&g_link);

    ts_host_hello_req(0u);
    run_silent(1u);
    PN_CHECK_EQ(g_link.log_count, 1u);
    f = ts_nth(&g_link, (uint8_t)PN_FRAME_HELLO, 0u);
    PN_CHECK(f != NULL);
    if (f != NULL) {
        PN_CHECK_EQ(f->seq, (uint16_t)(seq_before + 1u));
        PN_CHECK_EQ(f->payload.hello.fw_major, PN_FW_VERSION_MAJOR);
        PN_CHECK_EQ(f->payload.hello.fw_minor, PN_FW_VERSION_MINOR);
        PN_CHECK_EQ(f->payload.hello.fw_patch, PN_FW_VERSION_PATCH);
        PN_CHECK_EQ(f->payload.hello.hw_rev, 7u);
        PN_CHECK_EQ(f->payload.hello.device_serial, 0xA1B2C3D4u);
    }

    /* Several requests processed in one tick are answered once. */
    ts_link_clear(&g_link);
    ts_host_hello_req(1u);
    ts_host_hello_req(2u);
    ts_host_hello_req(3u);
    run_silent(1u);
    PN_CHECK_EQ(ts_count(&g_link, (uint8_t)PN_FRAME_HELLO), 1u);
    /* A request in a later tick is answered again. */
    ts_host_hello_req(4u);
    run_silent(1u);
    PN_CHECK_EQ(ts_count(&g_link, (uint8_t)PN_FRAME_HELLO), 2u);
    PN_CHECK_EQ(pn_node_stats(&g_node)->rx_frames, 5u);

    /* HELLO_REQ is not a heartbeat: it does not clear host_timeout... */
    PN_CHECK_EQ(pn_node_flags(&g_node), PN_FLAG_HOST_TIMEOUT);

    /* ...and it does not postpone it either. One heartbeat is processed at
     * t = 109; requests keep arriving every 100 ms; host_timeout is still
     * raised at t = 609. */
    heartbeat_and_tick(0u, (uint8_t)PN_HOST_IDLE);
    PN_CHECK_EQ(pn_hal_sim_time(), 109u);
    PN_CHECK_EQ(pn_node_flags(&g_node), 0u);
    for (i = 0u; i < 4u; i++) {
        ts_host_hello_req((uint16_t)(5u + i));
        run_silent(100u);
        PN_CHECK_EQ(pn_node_flags(&g_node), 0u);
    }
    ts_host_hello_req(9u);
    run_silent(99u); /* t = 608 */
    PN_CHECK_EQ(pn_node_flags(&g_node), 0u);
    ts_host_hello_req(10u);
    run_silent(1u); /* t = 609 */
    PN_CHECK_EQ(pn_node_flags(&g_node), PN_FLAG_HOST_TIMEOUT);
    PN_CHECK_EQ(pn_node_stats(&g_node)->rx_frames, 12u);
    PN_CHECK_EQ(total_rejects(pn_node_stats(&g_node)), 0u);
}

static void test_led_follows_state(void)
{
    const pn_frame_t *f;

    power_on();
    run_silent(60u); /* t = 60: stop released at t = 51, no host yet */
    PN_CHECK_EQ(pn_node_inputs(&g_node), 0u);
    PN_CHECK_EQ(pn_node_flags(&g_node), PN_FLAG_HOST_TIMEOUT);
    PN_CHECK_EQ(pn_hal_sim_led(), PN_LED_STOPPED_OR_FAULT);

    /* Host present, no session: LED off, whatever the clutch does. */
    heartbeat_and_tick(0u, (uint8_t)PN_HOST_IDLE); /* t = 61 */
    PN_CHECK_EQ(pn_node_flags(&g_node), 0u);
    PN_CHECK_EQ(pn_hal_sim_led(), PN_LED_OFF);
    pn_hal_sim_set_clutch(true);
    run_silent(6u); /* t = 67 */
    PN_CHECK_EQ(pn_node_inputs(&g_node), PN_INPUT_CLUTCH_PRESSED);
    PN_CHECK_EQ(pn_hal_sim_led(), PN_LED_OFF);

    /* Session active + clutch pressed: engaged. */
    heartbeat_and_tick(1u, (uint8_t)PN_HOST_SESSION_ACTIVE); /* t = 68 */
    PN_CHECK_EQ(pn_hal_sim_led(), PN_LED_ENGAGED);
    PN_CHECK_EQ(pn_node_led_state(&g_node), PN_LED_ENGAGED);

    /* The STATUS frame reports the LED state. */
    ts_link_clear(&g_link);
    run_silent(20u); /* t = 88 */
    f = ts_last(&g_link, (uint8_t)PN_FRAME_STATUS);
    PN_CHECK(f != NULL);
    if (f != NULL) {
        PN_CHECK_EQ(f->payload.status.led_state, PN_LED_ENGAGED);
        PN_CHECK_EQ(f->payload.status.inputs, PN_INPUT_CLUTCH_PRESSED);
        PN_CHECK_EQ(f->payload.status.flags, 0u);
    }

    /* Paused session: idle LED even with the clutch pressed. */
    heartbeat_and_tick(2u, (uint8_t)PN_HOST_PAUSED);
    PN_CHECK_EQ(pn_hal_sim_led(), PN_LED_IDLE);
    heartbeat_and_tick(3u, (uint8_t)PN_HOST_SESSION_ACTIVE);
    PN_CHECK_EQ(pn_hal_sim_led(), PN_LED_ENGAGED);
    heartbeat_and_tick(4u, (uint8_t)PN_HOST_IDLE);
    PN_CHECK_EQ(pn_hal_sim_led(), PN_LED_OFF);

    /* Host fault. */
    heartbeat_and_tick(5u, (uint8_t)PN_HOST_FAULT);
    PN_CHECK_EQ(pn_hal_sim_led(), PN_LED_STOPPED_OR_FAULT);
    heartbeat_and_tick(6u, (uint8_t)PN_HOST_SESSION_ACTIVE); /* t = 93 */
    PN_CHECK_EQ(pn_hal_sim_led(), PN_LED_ENGAGED);
    PN_CHECK_EQ(pn_hal_sim_time(), 93u);

    /* Stop wins over engaged. */
    pn_hal_sim_set_stop_loop_closed(false);
    run_silent(1u); /* t = 94 */
    PN_CHECK_EQ(pn_hal_sim_led(), PN_LED_STOPPED_OR_FAULT);
    pn_hal_sim_set_stop_loop_closed(true);
    run_silent(50u); /* t = 144 */
    PN_CHECK_EQ(pn_hal_sim_led(), PN_LED_STOPPED_OR_FAULT);
    run_silent(1u); /* t = 145 */
    PN_CHECK_EQ(pn_hal_sim_led(), PN_LED_ENGAGED);

    /* Clutch released with a session active: idle. */
    pn_hal_sim_set_clutch(false);
    run_silent(6u); /* t = 151 */
    PN_CHECK_EQ(pn_hal_sim_led(), PN_LED_IDLE);

    /* A heartbeat whose host_state is not defined in v1 is rejected whole:
     * it changes nothing and it is not a heartbeat. */
    heartbeat_and_tick(7u, 9u); /* t = 152 */
    PN_CHECK_EQ(pn_hal_sim_led(), PN_LED_IDLE);
    PN_CHECK_EQ(pn_node_stats(&g_node)->rx_rejects.field_errors, 1u);
    PN_CHECK_EQ(pn_node_stats(&g_node)->rx_frames, 7u);
    /* The last valid heartbeat was processed at t = 93. */
    run_silent(440u); /* t = 592 */
    PN_CHECK_EQ(pn_node_flags(&g_node), 0u);
    run_silent(1u); /* t = 593 */
    PN_CHECK_EQ(pn_node_flags(&g_node), PN_FLAG_HOST_TIMEOUT);
    PN_CHECK_EQ(pn_hal_sim_led(), PN_LED_STOPPED_OR_FAULT);
}

static void test_led_is_written_only_on_change(void)
{
    power_on();
    PN_CHECK_EQ(pn_hal_sim_led_write_count(), 1u); /* init */
    run_silent(400u);
    PN_CHECK_EQ(pn_hal_sim_led_write_count(), 1u); /* no host: no change */
    heartbeat_and_tick(0u, (uint8_t)PN_HOST_SESSION_ACTIVE); /* t = 401 */
    PN_CHECK_EQ(pn_hal_sim_led(), PN_LED_IDLE);
    PN_CHECK_EQ(pn_hal_sim_led_write_count(), 2u);
    run_hosted(400u, (uint8_t)PN_HOST_SESSION_ACTIVE); /* t = 801 */
    PN_CHECK_EQ(pn_hal_sim_led_write_count(), 2u);
    run_silent(600u); /* host_timeout at t = 1301 */
    PN_CHECK_EQ(pn_hal_sim_led(), PN_LED_STOPPED_OR_FAULT);
    PN_CHECK_EQ(pn_hal_sim_led_write_count(), 3u);
}

/* ------------------------------------------------------------------------ */
/* host_timeout                                                              */
/* ------------------------------------------------------------------------ */

static void test_host_timeout_from_boot_until_first_heartbeat(void)
{
    const pn_frame_t *f;
    size_t i;

    power_on();
    PN_CHECK_EQ(pn_node_flags(&g_node), PN_FLAG_HOST_TIMEOUT);
    run_silent(2000u);
    PN_CHECK_EQ(ts_count(&g_link, (uint8_t)PN_FRAME_STATUS), 100u);
    for (i = 0u; i < 100u; i++) {
        f = ts_nth(&g_link, (uint8_t)PN_FRAME_STATUS, i);
        PN_CHECK((f != NULL) && (f->payload.status.flags == PN_FLAG_HOST_TIMEOUT));
        PN_CHECK((f != NULL) && (f->payload.status.led_state == PN_LED_STOPPED_OR_FAULT));
    }
    PN_CHECK_EQ(pn_node_inputs(&g_node), 0u);

    /* The first valid heartbeat clears it in the tick that processes it. */
    heartbeat_and_tick(0u, (uint8_t)PN_HOST_SESSION_ACTIVE);
    PN_CHECK_EQ(pn_node_flags(&g_node), 0u);
    PN_CHECK_EQ(pn_hal_sim_led(), PN_LED_IDLE);
    ts_link_clear(&g_link);
    run_silent(20u);
    f = ts_last(&g_link, (uint8_t)PN_FRAME_STATUS);
    PN_CHECK(f != NULL);
    if (f != NULL) {
        PN_CHECK_EQ(f->payload.status.flags, 0u);
        PN_CHECK_EQ(f->payload.status.led_state, PN_LED_IDLE);
    }
}

static void test_host_timeout_and_recovery(void)
{
    const pn_frame_t *f;
    uint16_t seq = 0u;
    unsigned i;

    power_on_and_settle(); /* t = 100 */

    /* Heartbeats every 200 ms for 3 s: the flag never appears. */
    for (i = 0u; i < 15u; i++) {
        ts_host_heartbeat(seq, (uint8_t)PN_HOST_SESSION_ACTIVE);
        seq++;
        run_silent(200u);
        PN_CHECK_EQ(pn_node_flags(&g_node), 0u);
    }
    PN_CHECK_EQ(ts_count(&g_link, (uint8_t)PN_FRAME_STATUS), 150u);
    for (i = 0u; i < 150u; i++) {
        f = ts_nth(&g_link, (uint8_t)PN_FRAME_STATUS, i);
        PN_CHECK((f != NULL) && (f->payload.status.flags == 0u));
    }

    /* The last heartbeat was processed at t = 2901. Silence: the flag is
     * set at t = 3401, not one tick earlier. */
    PN_CHECK_EQ(pn_hal_sim_time(), 3100u);
    run_silent(300u); /* t = 3400 */
    PN_CHECK_EQ(pn_node_flags(&g_node), 0u);
    PN_CHECK_EQ(pn_hal_sim_led(), PN_LED_IDLE);
    run_silent(1u); /* t = 3401 */
    PN_CHECK_EQ(pn_node_flags(&g_node), PN_FLAG_HOST_TIMEOUT);
    PN_CHECK_EQ(pn_hal_sim_led(), PN_LED_STOPPED_OR_FAULT);

    /* It stays set while the silence lasts. */
    ts_link_clear(&g_link);
    run_silent(2000u);
    PN_CHECK_EQ(pn_node_flags(&g_node), PN_FLAG_HOST_TIMEOUT);
    PN_CHECK_EQ(ts_count(&g_link, (uint8_t)PN_FRAME_STATUS), 100u);
    for (i = 0u; i < 100u; i++) {
        f = ts_nth(&g_link, (uint8_t)PN_FRAME_STATUS, i);
        PN_CHECK((f != NULL) && (f->payload.status.flags == PN_FLAG_HOST_TIMEOUT));
    }

    /* Recovery: one valid heartbeat clears it in the tick that processes it,
     * and the next STATUS already shows it cleared. */
    ts_link_clear(&g_link);
    heartbeat_and_tick(seq, (uint8_t)PN_HOST_IDLE);
    PN_CHECK_EQ(pn_node_flags(&g_node), 0u);
    PN_CHECK_EQ(pn_hal_sim_led(), PN_LED_OFF);
    run_silent(20u);
    f = ts_last(&g_link, (uint8_t)PN_FRAME_STATUS);
    PN_CHECK(f != NULL);
    if (f != NULL) {
        PN_CHECK_EQ(f->payload.status.flags, 0u);
        PN_CHECK_EQ(f->payload.status.led_state, PN_LED_OFF);
    }

    /* And the 500 ms count restarts from that heartbeat (t = 5402). */
    PN_CHECK_EQ(pn_hal_sim_time(), 5422u);
    run_silent(479u); /* t = 5901 */
    PN_CHECK_EQ(pn_node_flags(&g_node), 0u);
    run_silent(1u); /* t = 5902 */
    PN_CHECK_EQ(pn_node_flags(&g_node), PN_FLAG_HOST_TIMEOUT);
}

static void test_stale_host_state_is_dropped_on_timeout(void)
{
    power_on_and_settle();
    pn_hal_sim_set_clutch(true);
    heartbeat_and_tick(0u, (uint8_t)PN_HOST_SESSION_ACTIVE);
    run_silent(10u);
    PN_CHECK_EQ(pn_hal_sim_led(), PN_LED_ENGAGED);

    run_silent(600u);
    PN_CHECK_EQ(pn_hal_sim_led(), PN_LED_STOPPED_OR_FAULT);
    /* The old "session active" report is forgotten (internal state). */
    PN_CHECK_EQ(g_node.host_state, PN_HOST_IDLE);

    /* The host comes back idle, then paused: the LED follows the new
     * reports only. */
    heartbeat_and_tick(1u, (uint8_t)PN_HOST_IDLE);
    PN_CHECK_EQ(pn_hal_sim_led(), PN_LED_OFF);
    heartbeat_and_tick(2u, (uint8_t)PN_HOST_PAUSED);
    PN_CHECK_EQ(pn_hal_sim_led(), PN_LED_IDLE);
}

/* ------------------------------------------------------------------------ */
/* Invalid frames                                                            */
/* ------------------------------------------------------------------------ */

static void test_invalid_frames_are_counted_and_ignored(void)
{
    uint8_t raw[32];
    uint8_t wire[PN_MAX_WIRE_FRAME_SIZE];
    pn_frame_t hb;
    const pn_node_stats_t *st;
    size_t n;

    power_on_and_settle(); /* t = 100, one heartbeat accepted at t = 1 */
    st = pn_node_stats(&g_node);
    run_silent(300u); /* t = 400 */

    /* 1. CRC error: a heartbeat with one data bit flipped on the wire. */
    memset(&hb, 0, sizeof hb);
    hb.type = (uint8_t)PN_FRAME_HOST_HEARTBEAT;
    hb.seq = 0x0102u;
    hb.payload.host_heartbeat.host_state = (uint8_t)PN_HOST_SESSION_ACTIVE;
    n = pn_frame_encode_wire(&hb, wire, sizeof wire);
    PN_CHECK_EQ(n, 10u);
    wire[3] = (uint8_t)(wire[3] ^ 0x40u);
    ts_host_send_bytes(wire, n);
    run_silent(1u);
    PN_CHECK_EQ(st->rx_rejects.crc_errors, 1u);

    /* 2. Unknown protocol version, valid CRC. */
    memset(raw, 0, sizeof raw);
    raw[0] = 0x02u;
    raw[1] = (uint8_t)PN_FRAME_HOST_HEARTBEAT;
    raw[4] = (uint8_t)PN_HOST_SESSION_ACTIVE;
    send_raw(raw, 8u);
    run_silent(1u);
    PN_CHECK_EQ(st->rx_rejects.version_errors, 1u);

    /* 3. Wrong payload size for the type: a heartbeat with 3 payload bytes
     *    and a HELLO_REQ with 2. */
    memset(raw, 0, sizeof raw);
    raw[0] = 0x01u;
    raw[1] = (uint8_t)PN_FRAME_HOST_HEARTBEAT;
    raw[4] = (uint8_t)PN_HOST_SESSION_ACTIVE;
    send_raw(raw, 9u);
    memset(raw, 0, sizeof raw);
    raw[0] = 0x01u;
    raw[1] = (uint8_t)PN_FRAME_HELLO_REQ;
    send_raw(raw, 8u);
    run_silent(1u);
    PN_CHECK_EQ(st->rx_rejects.length_errors, 2u);

    /* 4. Too short to be a frame (3 bytes), and more bytes than the receive
     *    limit without a delimiter. Both are length errors. */
    {
        static const uint8_t too_short[] = {0x04, 0x01, 0x10, 0x05, 0x00};
        uint8_t too_long[41];

        memset(too_long, 0x33, sizeof too_long);
        too_long[40] = 0x00u;
        ts_host_send_bytes(too_short, sizeof too_short);
        ts_host_send_bytes(too_long, sizeof too_long);
    }
    run_silent(1u);
    PN_CHECK_EQ(st->rx_rejects.length_errors, 4u);

    /* 5. Malformed COBS: the code byte points past the end of the frame. */
    {
        static const uint8_t bad_cobs[] = {0x09, 0x01, 0x10, 0x00};

        ts_host_send_bytes(bad_cobs, sizeof bad_cobs);
    }
    run_silent(1u);
    PN_CHECK_EQ(st->rx_rejects.cobs_errors, 1u);

    /* 6. Valid frame of an undefined type, and a valid node -> host frame
     *    (STATUS) arriving at the node. */
    memset(raw, 0, sizeof raw);
    raw[0] = 0x01u;
    raw[1] = 0x7Eu;
    send_raw(raw, 8u);
    memset(raw, 0, sizeof raw);
    raw[0] = 0x01u;
    raw[1] = (uint8_t)PN_FRAME_STATUS;
    send_raw(raw, 14u);
    run_silent(1u);
    PN_CHECK_EQ(st->rx_rejects.type_errors, 2u);

    /* 7. Heartbeats with a field value that v1 does not define: host_state
     *    out of range, and a reserved byte that is not 0. */
    memset(raw, 0, sizeof raw);
    raw[0] = 0x01u;
    raw[1] = (uint8_t)PN_FRAME_HOST_HEARTBEAT;
    raw[4] = 0x04u;
    send_raw(raw, 8u);
    memset(raw, 0, sizeof raw);
    raw[0] = 0x01u;
    raw[1] = (uint8_t)PN_FRAME_HOST_HEARTBEAT;
    raw[4] = (uint8_t)PN_HOST_SESSION_ACTIVE;
    raw[5] = 0x01u;
    send_raw(raw, 8u);
    run_silent(1u);
    PN_CHECK_EQ(st->rx_rejects.field_errors, 2u);

    /* None of them was accepted, answered or taken as a heartbeat. */
    PN_CHECK_EQ(st->rx_frames, 1u);
    PN_CHECK_EQ(st->rx_rejects.crc_errors, 1u);
    PN_CHECK_EQ(st->rx_rejects.version_errors, 1u);
    PN_CHECK_EQ(st->rx_rejects.length_errors, 4u);
    PN_CHECK_EQ(st->rx_rejects.cobs_errors, 1u);
    PN_CHECK_EQ(st->rx_rejects.type_errors, 2u);
    PN_CHECK_EQ(st->rx_rejects.field_errors, 2u);
    PN_CHECK_EQ(ts_count(&g_link, (uint8_t)PN_FRAME_HELLO), 0u);
    PN_CHECK_EQ(pn_hal_sim_time(), 407u);
    run_silent(93u); /* t = 500 */
    PN_CHECK_EQ(pn_node_flags(&g_node), 0u);
    run_silent(1u); /* t = 501: 500 ms after the only valid heartbeat */
    PN_CHECK_EQ(pn_node_flags(&g_node), PN_FLAG_HOST_TIMEOUT);
    PN_CHECK_EQ(g_link.errors, 0u);
}

static void test_resynchronization_after_garbage(void)
{
    uint8_t garbage[300];
    const pn_node_stats_t *st;
    size_t i;

    power_on_and_settle();
    st = pn_node_stats(&g_node);
    PN_CHECK_EQ(st->rx_frames, 1u);

    /* 300 bytes of noise without a single delimiter, then two heartbeats.
     * The first heartbeat is glued to the noise and is lost with it (one
     * overflow, counted as a length error); the second one must be
     * accepted. */
    for (i = 0u; i < sizeof garbage; i++) {
        garbage[i] = (uint8_t)(1u + ((i * 37u) % 255u));
    }
    ts_host_send_bytes(garbage, sizeof garbage);
    ts_host_heartbeat(0u, (uint8_t)PN_HOST_SESSION_ACTIVE);
    ts_host_heartbeat(1u, (uint8_t)PN_HOST_SESSION_ACTIVE);
    run_silent(10u);
    PN_CHECK_EQ(pn_hal_sim_rx_pending(), 0u);
    PN_CHECK_EQ(st->rx_rejects.length_errors, 1u);
    PN_CHECK_EQ(total_rejects(st), 1u);
    PN_CHECK_EQ(st->rx_frames, 2u);

    /* Noise that does contain delimiters: six short chunks whose first byte
     * announces more data than there is, then a heartbeat that must be
     * accepted. */
    for (i = 0u; i < 40u; i++) {
        garbage[i] = (uint8_t)(((i % 7u) == 6u) ? 0u : (0x80u + i));
    }
    ts_host_send_bytes(garbage, 40u);
    garbage[0] = 0x00u;
    ts_host_send_bytes(garbage, 1u);
    ts_host_heartbeat(2u, (uint8_t)PN_HOST_SESSION_ACTIVE);
    run_silent(10u);
    PN_CHECK_EQ(st->rx_frames, 3u);
    PN_CHECK_EQ(st->rx_rejects.cobs_errors, 6u);
    PN_CHECK_EQ(total_rejects(st), 7u);
}

static void test_rx_work_per_tick_is_bounded(void)
{
    uint32_t before;
    unsigned i;

    power_on_and_settle();
    before = pn_node_stats(&g_node)->rx_frames;
    /* 20 heartbeats (10 bytes each) arrive at once. One tick processes at
     * most PN_RX_MAX_BYTES_PER_TICK = 64 bytes: 6 whole frames. */
    for (i = 0u; i < 20u; i++) {
        ts_host_heartbeat((uint16_t)i, (uint8_t)PN_HOST_IDLE);
    }
    PN_CHECK_EQ(pn_hal_sim_rx_pending(), 200u);
    run_silent(1u);
    PN_CHECK_EQ(pn_hal_sim_rx_pending(), 136u);
    PN_CHECK_EQ(pn_node_stats(&g_node)->rx_frames - before, 6u);
    run_silent(3u);
    PN_CHECK_EQ(pn_hal_sim_rx_pending(), 0u);
    PN_CHECK_EQ(pn_node_stats(&g_node)->rx_frames - before, 20u);
}

static void test_rx_byte_entry_point(void)
{
    uint8_t wire[PN_MAX_WIRE_FRAME_SIZE];
    pn_frame_t hb;
    size_t n;
    size_t i;

    power_on();
    run_silent(550u); /* t = 550 */
    PN_CHECK_EQ(pn_node_flags(&g_node), PN_FLAG_HOST_TIMEOUT);

    /* A port may push bytes itself instead of being polled. */
    memset(&hb, 0, sizeof hb);
    hb.type = (uint8_t)PN_FRAME_HOST_HEARTBEAT;
    hb.payload.host_heartbeat.host_state = (uint8_t)PN_HOST_IDLE;
    n = pn_frame_encode_wire(&hb, wire, sizeof wire);
    for (i = 0u; i < n; i++) {
        pn_node_rx_byte(&g_node, wire[i]);
    }
    PN_CHECK_EQ(pn_node_stats(&g_node)->rx_frames, 1u);
    PN_CHECK_EQ(pn_node_flags(&g_node), 0u);
    /* The count restarts at the time of that call (t = 550). */
    run_silent(499u);
    PN_CHECK_EQ(pn_node_flags(&g_node), 0u);
    run_silent(1u);
    PN_CHECK_EQ(pn_node_flags(&g_node), PN_FLAG_HOST_TIMEOUT);
}

/* ------------------------------------------------------------------------ */
/* Transmitter back-pressure                                                 */
/* ------------------------------------------------------------------------ */

typedef struct {
    bool have_seq;
    uint16_t last_seq;
    unsigned long frames;
    unsigned long gaps;    /* number of discontinuities */
    unsigned long missing; /* total frames skipped in those gaps */
} seq_watch_t;

static void seq_watch_frame(const pn_frame_t *frame, void *ctx)
{
    seq_watch_t *w = (seq_watch_t *)ctx;

    if (w->have_seq) {
        const uint16_t step = (uint16_t)(frame->seq - w->last_seq);

        if (step != 1u) {
            w->gaps++;
            w->missing += (unsigned long)(uint16_t)(step - 1u);
        }
    }
    w->have_seq = true;
    w->last_seq = frame->seq;
    w->frames++;
}

static void test_slow_transmitter_keeps_frames_intact(void)
{
    seq_watch_t watch;
    unsigned i;

    memset(&watch, 0, sizeof watch);
    pn_hal_sim_reset();
    /* The port accepts at most 3 bytes per call (a slow UART). */
    pn_hal_sim_set_tx_limit(3u);
    ts_link_init(&g_link, seq_watch_frame, &watch);
    ts_boot(&g_node, &g_link);
    for (i = 0u; i < 3000u; i++) {
        if ((i % 250u) == 0u) {
            pn_hal_sim_set_clutch(((i / 250u) % 2u) == 0u);
        }
        run_silent(1u);
    }
    /* 3 bytes per tick is more than the 16 bytes per 20 ms that STATUS
     * needs: nothing is lost and nothing arrives damaged. */
    PN_CHECK_EQ(g_link.errors, 0u);
    PN_CHECK_EQ(watch.gaps, 0u);
    PN_CHECK_EQ(pn_node_stats(&g_node)->tx_frames_dropped, 0u);
    PN_CHECK(watch.frames >= 150u);
    PN_CHECK(pn_node_stats(&g_node)->tx_frames - watch.frames <= 1u);
}

static void test_stalled_transmitter_drops_whole_frames(void)
{
    seq_watch_t watch;
    const pn_node_stats_t *st;
    uint32_t feeds_before;

    memset(&watch, 0, sizeof watch);
    pn_hal_sim_reset();
    ts_link_init(&g_link, seq_watch_frame, &watch);
    ts_boot(&g_node, &g_link);
    st = pn_node_stats(&g_node);
    run_silent(100u);
    PN_CHECK_EQ(st->tx_frames_dropped, 0u);

    /* The transmitter accepts nothing for 2 s (e.g. a USB host that is not
     * reading). The queue fills up and whole frames are dropped. */
    pn_hal_sim_set_tx_limit(0u);
    feeds_before = pn_hal_sim_wdt_feed_count();
    run_silent(2000u);
    PN_CHECK(st->tx_frames_dropped > 80u);
    PN_CHECK_EQ(g_node.tx_count, PN_TX_QUEUE_SIZE);
    /* A stalled transmitter is not a stalled loop: the watchdog is fed. */
    PN_CHECK_EQ(pn_hal_sim_wdt_feed_count() - feeds_before, 2000u);

    /* The transmitter recovers: the queued frames and then new ones arrive,
     * all of them whole; the loss is visible as one gap in seq. */
    pn_hal_sim_set_tx_limit(PN_HAL_SIM_NO_LIMIT);
    run_silent(1000u);
    PN_CHECK_EQ(g_link.errors, 0u);
    PN_CHECK_EQ(watch.gaps, 1u);
    PN_CHECK_EQ(watch.missing, st->tx_frames_dropped);
    PN_CHECK_EQ(watch.frames, st->tx_frames);
    PN_CHECK_EQ(st->tx_frames + st->tx_frames_dropped, g_node.tx_seq);
}

/* ------------------------------------------------------------------------ */
/* Watchdog                                                                  */
/* ------------------------------------------------------------------------ */

static void test_watchdog_policy_function(void)
{
    const uint8_t all = (uint8_t)PN_NODE_STAGE_ALL;

    /* Healthy tick. */
    PN_CHECK(pn_node_loop_progressed(all, true, 1000u, 999u, 990u));
    /* First feed after reset: there is no previous feed to compare with. */
    PN_CHECK(pn_node_loop_progressed(all, false, 0u, 0u, 0u));
    /* Any stage missing. */
    PN_CHECK(!pn_node_loop_progressed((uint8_t)(all & ~PN_NODE_STAGE_INPUTS), true, 1000u, 999u,
                                      990u));
    PN_CHECK(!pn_node_loop_progressed((uint8_t)(all & ~PN_NODE_STAGE_RX), true, 1000u, 999u,
                                      990u));
    PN_CHECK(!pn_node_loop_progressed((uint8_t)(all & ~PN_NODE_STAGE_LINK), true, 1000u, 999u,
                                      990u));
    PN_CHECK(!pn_node_loop_progressed((uint8_t)(all & ~PN_NODE_STAGE_TX), true, 1000u, 999u,
                                      990u));
    PN_CHECK(!pn_node_loop_progressed(0u, true, 1000u, 999u, 990u));
    /* Clock did not advance since the last feed. */
    PN_CHECK(!pn_node_loop_progressed(all, true, 1000u, 1000u, 990u));
    /* STATUS too old: exactly the limit is still fine, one more is not. */
    PN_CHECK(pn_node_loop_progressed(all, true, 1000u, 999u, 900u));
    PN_CHECK(!pn_node_loop_progressed(all, true, 1000u, 999u, 899u));
    /* All of it across the wrap of the millisecond counter. */
    PN_CHECK(pn_node_loop_progressed(all, true, 5u, 4u, 0xFFFFFFF0u));
    PN_CHECK(pn_node_loop_progressed(all, true, 0u, 0xFFFFFFFFu, 0xFFFFFFF0u));
    PN_CHECK(!pn_node_loop_progressed(all, true, 100u, 99u, 0xFFFFFFF0u));
}

static void test_watchdog_fed_once_per_progressing_tick(void)
{
    uint8_t wire[PN_MAX_WIRE_FRAME_SIZE];
    pn_frame_t hb;
    size_t n;
    size_t i;

    power_on();
    /* Neither init nor byte reception feed the watchdog. */
    PN_CHECK_EQ(pn_hal_sim_wdt_feed_count(), 0u);
    memset(&hb, 0, sizeof hb);
    hb.type = (uint8_t)PN_FRAME_HOST_HEARTBEAT;
    n = pn_frame_encode_wire(&hb, wire, sizeof wire);
    for (i = 0u; i < n; i++) {
        pn_node_rx_byte(&g_node, wire[i]);
    }
    PN_CHECK_EQ(pn_node_stats(&g_node)->rx_frames, 1u);
    PN_CHECK_EQ(pn_hal_sim_wdt_feed_count(), 0u);

    /* One feed per tick while time advances. */
    run_silent(1000u);
    PN_CHECK_EQ(pn_hal_sim_wdt_feed_count(), 1000u);

    /* Ticks without time advancing (stopped time base, or a caller spinning
     * faster than the clock) do not feed. */
    for (i = 0u; i < 50u; i++) {
        pn_node_tick(&g_node);
    }
    PN_CHECK_EQ(pn_hal_sim_wdt_feed_count(), 1000u);
    run_silent(1u);
    PN_CHECK_EQ(pn_hal_sim_wdt_feed_count(), 1001u);
}

static void test_watchdog_expires_when_the_loop_stops(void)
{
    const pn_frame_t *f;

    power_on();
    pn_hal_sim_wdt_set_timeout(250u);

    /* Healthy loop for 5 s: never expires. */
    run_silent(5000u);
    PN_CHECK(!pn_hal_sim_wdt_expired());

    /* The loop hangs: time passes, nobody calls pn_node_tick. */
    pn_hal_sim_advance(249u);
    PN_CHECK(!pn_hal_sim_wdt_expired());
    pn_hal_sim_advance(1u);
    PN_CHECK(pn_hal_sim_wdt_expired());

    /* Watchdog reset: the node boots again and says so. */
    pn_hal_sim_reboot(PN_RESET_WATCHDOG);
    ts_link_clear(&g_link);
    ts_boot(&g_node, &g_link);
    run_silent(20u);
    f = ts_nth(&g_link, (uint8_t)PN_FRAME_HELLO, 0u);
    PN_CHECK(f != NULL);
    if (f != NULL) {
        PN_CHECK_EQ(f->seq, 0u); /* seq restarts with the node */
    }
    f = ts_find_event(&g_link, (uint8_t)PN_EVENT_BOOT);
    PN_CHECK(f != NULL);
    if (f != NULL) {
        PN_CHECK_EQ(f->payload.event.flags, PN_FLAG_WATCHDOG_RESET | PN_FLAG_HOST_TIMEOUT);
        PN_CHECK_EQ(f->payload.event.uptime_ms, 0u);
    }
    f = ts_last(&g_link, (uint8_t)PN_FRAME_STATUS);
    PN_CHECK(f != NULL);
    if (f != NULL) {
        PN_CHECK_EQ(f->payload.status.flags, PN_FLAG_WATCHDOG_RESET | PN_FLAG_HOST_TIMEOUT);
        PN_CHECK_EQ(f->payload.status.uptime_ms, 20u);
    }
    PN_CHECK(!pn_hal_sim_wdt_expired());
}

static void test_watchdog_not_fed_when_status_stops(void)
{
    uint32_t feeds;
    uint32_t t_corrupt;

    power_on();
    pn_hal_sim_wdt_set_timeout(250u);
    run_silent(1000u); /* t = 1000, STATUS just sent */
    PN_CHECK(!pn_hal_sim_wdt_expired());

    /* Simulated corruption of the schedule: the loop keeps running and the
     * clock keeps advancing, but no STATUS will be generated for a very
     * long time. A watchdog fed blindly on every tick would hide this. */
    t_corrupt = pn_hal_sim_time();
    g_node.next_status_ms = t_corrupt + 1000000u;
    feeds = pn_hal_sim_wdt_feed_count();

    /* Feeding goes on only while the last STATUS (t = 1000) is at most
     * PN_WDT_MAX_STATUS_AGE_MS old. */
    run_silent(PN_WDT_MAX_STATUS_AGE_MS);
    PN_CHECK_EQ(pn_hal_sim_wdt_feed_count() - feeds, PN_WDT_MAX_STATUS_AGE_MS);
    run_silent(249u);
    PN_CHECK_EQ(pn_hal_sim_wdt_feed_count() - feeds, PN_WDT_MAX_STATUS_AGE_MS);
    PN_CHECK(!pn_hal_sim_wdt_expired());
    run_silent(1u);
    PN_CHECK(pn_hal_sim_wdt_expired());
    PN_CHECK_EQ(pn_hal_sim_time(), t_corrupt + PN_WDT_MAX_STATUS_AGE_MS + 250u);
}

int main(void)
{
    PN_RUN(test_boot_sequence_without_host);
    PN_RUN(test_boot_sequence_with_host);
    PN_RUN(test_boot_with_open_stop_loop_stays_stopped);
    PN_RUN(test_watchdog_reset_flag_comes_from_reset_cause);
    PN_RUN(test_clutch_events_after_5_ms);
    PN_RUN(test_aux_events_after_5_ms);
    PN_RUN(test_contact_bounce_produces_one_event);
    PN_RUN(test_stop_asserts_on_first_open_sample);
    PN_RUN(test_stop_releases_only_after_50_ms_closed);
    PN_RUN(test_events_in_one_tick_are_ordered_and_cumulative);
    PN_RUN(test_inputs_are_sampled_once_per_tick);
    PN_RUN(test_hello_on_request);
    PN_RUN(test_led_follows_state);
    PN_RUN(test_led_is_written_only_on_change);
    PN_RUN(test_host_timeout_from_boot_until_first_heartbeat);
    PN_RUN(test_host_timeout_and_recovery);
    PN_RUN(test_stale_host_state_is_dropped_on_timeout);
    PN_RUN(test_invalid_frames_are_counted_and_ignored);
    PN_RUN(test_resynchronization_after_garbage);
    PN_RUN(test_rx_work_per_tick_is_bounded);
    PN_RUN(test_rx_byte_entry_point);
    PN_RUN(test_slow_transmitter_keeps_frames_intact);
    PN_RUN(test_stalled_transmitter_drops_whole_frames);
    PN_RUN(test_watchdog_policy_function);
    PN_RUN(test_watchdog_fed_once_per_progressing_tick);
    PN_RUN(test_watchdog_expires_when_the_loop_stops);
    PN_RUN(test_watchdog_not_fed_when_status_stops);
    return pn_test_finish();
}
