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
 * at t = 50. Ends with the LED idle and an empty frame log.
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
     * on the 50th consecutive closed sample, at t = 50, not before. */
    run_silent(29u); /* t = 49 */
    PN_CHECK_EQ(ts_count_events(&g_link, (uint8_t)PN_EVENT_STOP_RELEASED), 0u);
    PN_CHECK_EQ(pn_node_inputs(&g_node), PN_INPUT_STOP_ASSERTED);
    PN_CHECK_EQ(g_link.log_count, 4u); /* + STATUS at t = 40 */
    run_silent(1u); /* t = 50 */
    PN_CHECK_EQ(g_link.log_count, 5u);
    f = &g_link.log[4];
    PN_CHECK_EQ(f->type, PN_FRAME_EVENT);
    PN_CHECK_EQ(f->seq, 4u);
    PN_CHECK_EQ(f->payload.event.event_code, PN_EVENT_STOP_RELEASED);
    PN_CHECK_EQ(f->payload.event.uptime_ms, 50u);
    PN_CHECK_EQ(f->payload.event.inputs, 0u);
    PN_CHECK_EQ(f->payload.event.flags, PN_FLAG_HOST_TIMEOUT);
    /* Without a host the LED stays in "stopped or fault". */
    PN_CHECK_EQ(pn_hal_sim_led(), PN_LED_STOPPED_OR_FAULT);
    PN_CHECK_EQ(pn_hal_sim_led_write_count(), 1u);

    run_silent(10u); /* t = 60 */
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

/*
 * Start-up bytes. Reference bytes produced by tools/ref_frames.py (CRC of
 * the Python standard library, COBS written apart), for hw_rev 2 and serial
 * 0x89ABCDEF.
 */
static const uint8_t ref_boot_hello_wire[16] = {0x03, 0x01, 0x03, 0x01, 0x01, 0x02, 0x01, 0x08,
                                                0x02, 0xEF, 0xCD, 0xAB, 0x89, 0x13, 0xF6, 0x00};
static const uint8_t ref_boot_event_wire[16] = {0x04, 0x01, 0x02, 0x01, 0x01, 0x01, 0x01, 0x01,
                                                0x04, 0x07, 0x02, 0x02, 0x03, 0x55, 0x11, 0x00};
static const uint8_t ref_boot_event_wdt_wire[16] = {0x04, 0x01, 0x02, 0x01, 0x01, 0x01,
                                                    0x01, 0x01, 0x04, 0x07, 0x02, 0x03,
                                                    0x03, 0x64, 0x22, 0x00};

static void test_boot_bytes_start_with_a_delimiter(void)
{
    uint8_t tx[64];
    size_t n;

    /* One delimiter, HELLO, the boot EVENT: 33 bytes, before any tick. */
    pn_hal_sim_reset();
    pn_hal_sim_set_identity(2u, 0x89ABCDEFu);
    pn_node_init(&g_node);
    n = pn_hal_sim_tx_take(tx, sizeof tx);
    PN_CHECK_EQ(n, 33u);
    if (n == 33u) {
        PN_CHECK_EQ(tx[0], PN_FRAME_DELIMITER);
        PN_CHECK_MEM_EQ(&tx[1], ref_boot_hello_wire, sizeof ref_boot_hello_wire);
        PN_CHECK_MEM_EQ(&tx[17], ref_boot_event_wire, sizeof ref_boot_event_wire);
    }
    PN_CHECK_EQ(g_node.tx_abort_left, 0u);
    PN_CHECK_EQ(pn_node_stats(&g_node)->tx_frames, 2u);

    /* A port that is busy at start-up: the delimiter still goes first when
     * the port takes bytes again (one byte per call here: the delimiter and
     * the first byte of HELLO in the first tick). */
    pn_hal_sim_reset();
    pn_hal_sim_set_identity(2u, 0x89ABCDEFu);
    pn_hal_sim_set_tx_limit(0u);
    pn_node_init(&g_node);
    PN_CHECK_EQ(pn_hal_sim_tx_pending(), 0u);
    PN_CHECK_EQ(g_node.tx_abort_left, 1u);
    pn_hal_sim_advance(1u);
    pn_node_tick(&g_node);
    PN_CHECK_EQ(pn_hal_sim_tx_pending(), 0u);
    pn_hal_sim_set_tx_limit(1u);
    pn_hal_sim_advance(1u);
    pn_node_tick(&g_node);
    n = pn_hal_sim_tx_take(tx, sizeof tx);
    PN_CHECK_EQ(n, 2u);
    if (n == 2u) {
        PN_CHECK_EQ(tx[0], PN_FRAME_DELIMITER);
        PN_CHECK_EQ(tx[1], ref_boot_hello_wire[0]);
    }
    PN_CHECK_EQ(g_node.tx_abort_left, 0u);
}

/*
 * A reset can cut a frame at any byte. Whatever the host receiver was
 * holding, the HELLO that announces the restart must be accepted: the cut
 * frame is closed by the delimiter that precedes HELLO and rejected alone.
 */
static void test_boot_hello_survives_a_frame_cut_by_the_reset(void)
{
    unsigned cut;

    for (cut = 1u; cut < PN_MAX_WIRE_FRAME_SIZE; cut++) {
        uint8_t tx[64];
        pn_rx_t host;
        /* With 15 bytes taken only the delimiter of the STATUS was missing:
         * the delimiter of the start-up completes it and it is a valid frame.
         * With fewer, the delimiter closes a fragment, which is rejected. */
        const unsigned whole = (cut == (PN_MAX_WIRE_FRAME_SIZE - 1u)) ? 1u : 0u;
        pn_frame_t frames[4];
        unsigned frame_count = 0u;
        unsigned rejects = 0u;
        unsigned rejects_before_hello = 0u;
        size_t n;
        size_t k;

        pn_hal_sim_reset();
        pn_hal_sim_set_identity(2u, 0x89ABCDEFu);
        ts_link_init(&g_link, NULL, NULL);
        ts_boot(&g_node, &g_link);
        run_silent(19u); /* t = 19: everything so far was sent whole */
        PN_CHECK_EQ(pn_hal_sim_tx_pending(), 0u);

        /* The port takes `cut` bytes of the STATUS of t = 20, and then the
         * watchdog resets the node. */
        pn_hal_sim_set_tx_limit((size_t)cut);
        pn_hal_sim_advance(1u);
        pn_node_tick(&g_node);
        pn_rx_init(&host, PN_RECEIVER_HOST);
        n = pn_hal_sim_tx_take(tx, sizeof tx);
        PN_CHECK_EQ(n, cut);
        for (k = 0u; k < n; k++) {
            pn_frame_t f;
            pn_reject_t why = PN_REJECT_NONE;

            PN_CHECK_EQ(pn_rx_push(&host, tx[k], &f, &why), PN_RX_NONE);
        }

        pn_hal_sim_set_tx_limit(PN_HAL_SIM_NO_LIMIT);
        pn_hal_sim_reboot(PN_RESET_WATCHDOG);
        pn_node_init(&g_node);
        n = pn_hal_sim_tx_take(tx, sizeof tx);
        PN_CHECK_EQ(n, 33u);
        if (n == 33u) {
            PN_CHECK_EQ(tx[0], PN_FRAME_DELIMITER);
            PN_CHECK_MEM_EQ(&tx[1], ref_boot_hello_wire, sizeof ref_boot_hello_wire);
            PN_CHECK_MEM_EQ(&tx[17], ref_boot_event_wdt_wire, sizeof ref_boot_event_wdt_wire);
        }
        for (k = 0u; k < n; k++) {
            pn_frame_t f;
            pn_reject_t why = PN_REJECT_NONE;
            const pn_rx_result_t r = pn_rx_push(&host, tx[k], &f, &why);

            if (r == PN_RX_REJECT) {
                rejects++;
                /* The fragment ends at the first byte of the start-up. */
                PN_CHECK_EQ(k, 0u);
                if (frame_count == 0u) {
                    rejects_before_hello++;
                }
            } else if ((r == PN_RX_FRAME) && (frame_count < 4u)) {
                frames[frame_count] = f;
                frame_count++;
            }
        }
        /* The cut STATUS is closed by itself (rejected, or accepted if it
         * was whole); HELLO (seq 0) and the boot EVENT (seq 1,
         * watchdog_reset) are accepted. */
        PN_CHECK_EQ(rejects, 1u - whole);
        PN_CHECK_EQ(rejects_before_hello, 1u - whole);
        PN_CHECK_EQ(frame_count, 2u + whole);
        if (frame_count == (2u + whole)) {
            if (whole != 0u) {
                PN_CHECK_EQ(frames[0].type, PN_FRAME_STATUS);
                PN_CHECK_EQ(frames[0].payload.status.uptime_ms, 20u);
            }
            PN_CHECK_EQ(frames[whole].type, PN_FRAME_HELLO);
            PN_CHECK_EQ(frames[whole].seq, 0u);
            PN_CHECK_EQ(frames[whole].payload.hello.device_serial, 0x89ABCDEFu);
            PN_CHECK_EQ(frames[whole + 1u].type, PN_FRAME_EVENT);
            PN_CHECK_EQ(frames[whole + 1u].seq, 1u);
            PN_CHECK_EQ(frames[whole + 1u].payload.event.event_code, PN_EVENT_BOOT);
            PN_CHECK_EQ(frames[whole + 1u].payload.event.flags,
                        PN_FLAG_WATCHDOG_RESET | PN_FLAG_HOST_TIMEOUT);
        }
    }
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

    run_hosted(48u, (uint8_t)PN_HOST_SESSION_ACTIVE); /* t = 49 */
    PN_CHECK_EQ(pn_node_inputs(&g_node), PN_INPUT_STOP_ASSERTED);
    run_hosted(1u, (uint8_t)PN_HOST_SESSION_ACTIVE); /* t = 50 */
    f = ts_find_event(&g_link, (uint8_t)PN_EVENT_STOP_RELEASED);
    PN_CHECK(f != NULL);
    if (f != NULL) {
        PN_CHECK_EQ(f->payload.event.uptime_ms, 50u);
        PN_CHECK_EQ(f->payload.event.inputs, 0u);
        PN_CHECK_EQ(f->payload.event.flags, 0u);
    }
    PN_CHECK_EQ(pn_hal_sim_led(), PN_LED_IDLE);
    PN_CHECK_EQ(pn_hal_sim_led_write_count(), 2u);

    run_hosted(10u, (uint8_t)PN_HOST_SESSION_ACTIVE); /* t = 60 */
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

    /* Loop closed from the sample at t = 201: released on the 50th closed
     * sample, at t = 250. */
    pn_hal_sim_set_stop_loop_closed(true);
    run_hosted(49u, (uint8_t)PN_HOST_SESSION_ACTIVE); /* t = 249 */
    PN_CHECK_EQ(ts_count_events(&g_link, (uint8_t)PN_EVENT_STOP_RELEASED), 0u);
    run_hosted(1u, (uint8_t)PN_HOST_SESSION_ACTIVE); /* t = 250 */
    f = ts_find_event(&g_link, (uint8_t)PN_EVENT_STOP_RELEASED);
    PN_CHECK(f != NULL);
    if (f != NULL) {
        PN_CHECK_EQ(f->payload.event.uptime_ms, 250u);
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

static void test_clutch_events_on_the_fifth_sample(void)
{
    const pn_frame_t *f;

    power_on_and_settle(); /* t = 100 */

    /* Pressed from the sample at t = 101: clutch_down on the fifth
     * consecutive pressed sample, at t = 105. */
    pn_hal_sim_set_clutch(true);
    run_silent(4u); /* t = 104 */
    PN_CHECK_EQ(ts_count(&g_link, (uint8_t)PN_FRAME_EVENT), 0u);
    PN_CHECK_EQ(pn_node_inputs(&g_node), 0u);
    run_silent(1u); /* t = 105 */
    PN_CHECK_EQ(ts_count(&g_link, (uint8_t)PN_FRAME_EVENT), 1u);
    PN_CHECK_EQ(pn_node_inputs(&g_node), PN_INPUT_CLUTCH_PRESSED);
    f = ts_find_event(&g_link, (uint8_t)PN_EVENT_CLUTCH_DOWN);
    PN_CHECK(f != NULL);
    if (f != NULL) {
        PN_CHECK_EQ(f->payload.event.uptime_ms, 105u);
        PN_CHECK_EQ(f->payload.event.inputs, PN_INPUT_CLUTCH_PRESSED);
        PN_CHECK_EQ(f->payload.event.flags, 0u);
    }

    /* Released from the sample at t = 106: clutch_up at t = 110. */
    pn_hal_sim_set_clutch(false);
    run_silent(4u); /* t = 109 */
    PN_CHECK_EQ(ts_count(&g_link, (uint8_t)PN_FRAME_EVENT), 1u);
    PN_CHECK_EQ(pn_node_inputs(&g_node), PN_INPUT_CLUTCH_PRESSED);
    run_silent(1u); /* t = 110 */
    f = ts_find_event(&g_link, (uint8_t)PN_EVENT_CLUTCH_UP);
    PN_CHECK(f != NULL);
    if (f != NULL) {
        PN_CHECK_EQ(f->payload.event.uptime_ms, 110u);
        PN_CHECK_EQ(f->payload.event.inputs, 0u);
    }
    PN_CHECK_EQ(ts_count(&g_link, (uint8_t)PN_FRAME_EVENT), 2u);
}

static void test_aux_events_on_the_fifth_sample(void)
{
    const pn_frame_t *f;

    power_on_and_settle(); /* t = 100 */
    pn_hal_sim_set_aux(true);
    run_silent(4u); /* t = 104 */
    PN_CHECK_EQ(ts_count(&g_link, (uint8_t)PN_FRAME_EVENT), 0u);
    run_silent(1u); /* t = 105 */
    f = ts_find_event(&g_link, (uint8_t)PN_EVENT_AUX_DOWN);
    PN_CHECK(f != NULL);
    if (f != NULL) {
        PN_CHECK_EQ(f->payload.event.uptime_ms, 105u);
        PN_CHECK_EQ(f->payload.event.inputs, PN_INPUT_AUX_PRESSED);
    }
    /* The aux pedal does not drive the LED. */
    PN_CHECK_EQ(pn_hal_sim_led(), PN_LED_IDLE);
    pn_hal_sim_set_aux(false);
    run_silent(4u); /* t = 109 */
    PN_CHECK_EQ(ts_count_events(&g_link, (uint8_t)PN_EVENT_AUX_UP), 0u);
    run_silent(1u); /* t = 110 */
    f = ts_find_event(&g_link, (uint8_t)PN_EVENT_AUX_UP);
    PN_CHECK(f != NULL);
    if (f != NULL) {
        PN_CHECK_EQ(f->payload.event.uptime_ms, 110u);
        PN_CHECK_EQ(f->payload.event.inputs, 0u);
    }
    PN_CHECK_EQ(ts_count(&g_link, (uint8_t)PN_FRAME_EVENT), 2u);
}

static void test_contact_bounce_produces_one_event(void)
{
    unsigned i;

    power_on_and_settle();

    /* 40 ms of bounce, then stable. The clutch stays pressed for 4 samples
     * out of every 5 (one sample short of what the filter needs); the aux
     * pedal alternates every 2 samples. */
    for (i = 0u; i < 40u; i++) {
        pn_hal_sim_set_clutch((i % 5u) < 4u);
        pn_hal_sim_set_aux((i % 4u) < 2u);
        run_hosted(1u, (uint8_t)PN_HOST_SESSION_ACTIVE);
    }
    PN_CHECK_EQ(ts_count(&g_link, (uint8_t)PN_FRAME_EVENT), 0u);
    PN_CHECK_EQ(pn_node_inputs(&g_node), 0u);

    pn_hal_sim_set_clutch(true);
    pn_hal_sim_set_aux(true);
    run_hosted(30u, (uint8_t)PN_HOST_SESSION_ACTIVE);
    PN_CHECK_EQ(ts_count_events(&g_link, (uint8_t)PN_EVENT_CLUTCH_DOWN), 1u);
    PN_CHECK_EQ(ts_count_events(&g_link, (uint8_t)PN_EVENT_AUX_DOWN), 1u);
    PN_CHECK_EQ(ts_count(&g_link, (uint8_t)PN_FRAME_EVENT), 2u);

    /* Bounce on release as well: released for 4 samples out of every 5. */
    for (i = 0u; i < 40u; i++) {
        pn_hal_sim_set_clutch((i % 5u) == 4u);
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

    /* Closed for 49 samples and then open for one, ten times over: the
     * release never completes, and no second "asserted" EVENT is sent. */
    for (round = 0u; round < 10u; round++) {
        pn_hal_sim_set_stop_loop_closed(true);
        run_hosted(49u, host);
        pn_hal_sim_set_stop_loop_closed(false);
        run_hosted(1u, host);
    }
    PN_CHECK_EQ(ts_count_events(&g_link, (uint8_t)PN_EVENT_STOP_RELEASED), 0u);
    PN_CHECK_EQ(ts_count_events(&g_link, (uint8_t)PN_EVENT_STOP_ASSERTED), 1u);
    PN_CHECK_EQ(pn_node_inputs(&g_node), PN_INPUT_STOP_ASSERTED);

    /* t = 601 now. Closed from the sample at t = 602: released on the 50th
     * closed sample, at t = 651. */
    PN_CHECK_EQ(pn_hal_sim_time(), 601u);
    pn_hal_sim_set_stop_loop_closed(true);
    run_hosted(49u, host); /* t = 650 */
    PN_CHECK_EQ(ts_count_events(&g_link, (uint8_t)PN_EVENT_STOP_RELEASED), 0u);
    run_hosted(1u, host); /* t = 651 */
    f = ts_find_event(&g_link, (uint8_t)PN_EVENT_STOP_RELEASED);
    PN_CHECK(f != NULL);
    if (f != NULL) {
        PN_CHECK_EQ(f->payload.event.uptime_ms, 651u);
        PN_CHECK_EQ(f->payload.event.inputs, 0u);
        PN_CHECK_EQ(f->payload.event.flags, 0u);
    }

    /* A 1 ms interruption of the loop (a glitch or a very short press) is a
     * stop: asserted at once, released only after 50 closed samples. */
    ts_link_clear(&g_link);
    pn_hal_sim_set_stop_loop_closed(false);
    run_hosted(1u, host); /* t = 652 */
    pn_hal_sim_set_stop_loop_closed(true);
    run_hosted(49u, host); /* t = 701 */
    PN_CHECK_EQ(ts_count_events(&g_link, (uint8_t)PN_EVENT_STOP_ASSERTED), 1u);
    PN_CHECK_EQ(ts_count_events(&g_link, (uint8_t)PN_EVENT_STOP_RELEASED), 0u);
    run_hosted(1u, host); /* t = 702 */
    f = ts_find_event(&g_link, (uint8_t)PN_EVENT_STOP_RELEASED);
    PN_CHECK(f != NULL);
    if (f != NULL) {
        PN_CHECK_EQ(f->payload.event.uptime_ms, 702u);
    }
}

static void test_events_in_one_tick_are_ordered_and_cumulative(void)
{
    const pn_frame_t *f;

    power_on_and_settle(); /* t = 100 */

    /* Clutch and aux pressed together: both change at t = 105. The stop
     * loop opens so that its first open sample is also at t = 105. */
    pn_hal_sim_set_clutch(true);
    pn_hal_sim_set_aux(true);
    run_silent(4u); /* t = 104 */
    PN_CHECK_EQ(g_link.log_count, 0u);
    pn_hal_sim_set_stop_loop_closed(false);
    run_silent(1u); /* t = 105 */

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
    PN_CHECK_EQ(g_link.log[0].payload.event.uptime_ms, 105u);
    PN_CHECK_EQ(g_link.log[1].payload.event.uptime_ms, 105u);
    PN_CHECK_EQ(g_link.log[2].payload.event.uptime_ms, 105u);
    /* Consecutive sequence numbers. */
    PN_CHECK_EQ((uint16_t)(g_link.log[1].seq - g_link.log[0].seq), 1u);
    PN_CHECK_EQ((uint16_t)(g_link.log[2].seq - g_link.log[1].seq), 1u);
}

/* Every frame of a tick describes the state at the end of that tick: the
 * STATUS that is due in the tick of a change leaves after the EVENT and
 * already carries the new inputs, flags and LED. */
static void test_status_of_a_tick_follows_its_events(void)
{
    const pn_frame_t *f;

    power_on_and_settle(); /* t = 100 */
    run_hosted(15u, (uint8_t)PN_HOST_SESSION_ACTIVE); /* t = 115 */
    PN_CHECK_EQ(g_link.log_count, 0u);
    /* Pressed from the sample at t = 116: the fifth sample is at t = 120,
     * the tick of a STATUS. */
    pn_hal_sim_set_clutch(true);
    run_hosted(5u, (uint8_t)PN_HOST_SESSION_ACTIVE); /* t = 120 */
    PN_CHECK_EQ(g_link.log_count, 2u);
    f = &g_link.log[0];
    PN_CHECK_EQ(f->type, PN_FRAME_EVENT);
    PN_CHECK_EQ(f->payload.event.event_code, PN_EVENT_CLUTCH_DOWN);
    PN_CHECK_EQ(f->payload.event.uptime_ms, 120u);
    f = &g_link.log[1];
    PN_CHECK_EQ(f->type, PN_FRAME_STATUS);
    PN_CHECK_EQ(f->seq, (uint16_t)(g_link.log[0].seq + 1u));
    PN_CHECK_EQ(f->payload.status.uptime_ms, 120u);
    PN_CHECK_EQ(f->payload.status.inputs, PN_INPUT_CLUTCH_PRESSED);
    PN_CHECK_EQ(f->payload.status.led_state, PN_LED_ENGAGED);

    /* The same for the stop: loop open at the sample of t = 140. */
    ts_link_clear(&g_link);
    run_hosted(19u, (uint8_t)PN_HOST_SESSION_ACTIVE); /* t = 139 */
    pn_hal_sim_set_stop_loop_closed(false);
    run_hosted(1u, (uint8_t)PN_HOST_SESSION_ACTIVE); /* t = 140 */
    PN_CHECK_EQ(g_link.log_count, 2u);
    f = &g_link.log[0];
    PN_CHECK_EQ(f->type, PN_FRAME_EVENT);
    PN_CHECK_EQ(f->payload.event.event_code, PN_EVENT_STOP_ASSERTED);
    PN_CHECK_EQ(f->payload.event.uptime_ms, 140u);
    f = &g_link.log[1];
    PN_CHECK_EQ(f->type, PN_FRAME_STATUS);
    PN_CHECK_EQ(f->payload.status.uptime_ms, 140u);
    PN_CHECK_EQ(f->payload.status.inputs, PN_INPUT_STOP_ASSERTED | PN_INPUT_CLUTCH_PRESSED);
    PN_CHECK_EQ(f->payload.status.led_state, PN_LED_STOPPED_OR_FAULT);

    /* And for the link: the last heartbeat was processed at t = 101, so
     * host_timeout is raised by the tick of t = 601. A clutch release whose
     * fifth sample falls on that tick already reports it. */
    pn_hal_sim_set_stop_loop_closed(true);
    run_silent(456u); /* t = 596 */
    PN_CHECK_EQ(pn_node_flags(&g_node), 0u);
    pn_hal_sim_set_clutch(false);
    ts_link_clear(&g_link);
    run_silent(5u); /* t = 601 */
    PN_CHECK_EQ(g_link.log_count, 2u); /* STATUS of t = 600, EVENT of t = 601 */
    f = &g_link.log[0];
    PN_CHECK_EQ(f->type, PN_FRAME_STATUS);
    PN_CHECK_EQ(f->payload.status.uptime_ms, 600u);
    PN_CHECK_EQ(f->payload.status.flags, 0u);
    f = &g_link.log[1];
    PN_CHECK_EQ(f->type, PN_FRAME_EVENT);
    PN_CHECK_EQ(f->payload.event.event_code, PN_EVENT_CLUTCH_UP);
    PN_CHECK_EQ(f->payload.event.uptime_ms, 601u);
    PN_CHECK_EQ(f->payload.event.flags, PN_FLAG_HOST_TIMEOUT);

    /* A heartbeat that arrives in the tick of a change is seen first. */
    pn_hal_sim_set_clutch(true);
    run_silent(4u); /* t = 605 */
    ts_link_clear(&g_link);
    ts_host_heartbeat(9u, (uint8_t)PN_HOST_SESSION_ACTIVE);
    run_silent(1u); /* t = 606: heartbeat and fifth pressed sample */
    PN_CHECK_EQ(g_link.log_count, 1u);
    f = &g_link.log[0];
    PN_CHECK_EQ(f->type, PN_FRAME_EVENT);
    PN_CHECK_EQ(f->payload.event.event_code, PN_EVENT_CLUTCH_DOWN);
    PN_CHECK_EQ(f->payload.event.flags, 0u);
}

/*
 * A loop that did not run for more than PN_MAX_SAMPLE_GAP_MS cannot vouch
 * for the inputs: they go back to the safe side, as after a reset.
 */
static void test_blind_interval_returns_inputs_to_the_safe_side(void)
{
    const uint8_t host = (uint8_t)PN_HOST_SESSION_ACTIVE;
    const pn_node_stats_t *st;
    const pn_frame_t *f;
    size_t i;

    power_on_and_settle(); /* t = 100 */
    st = pn_node_stats(&g_node);
    pn_hal_sim_set_clutch(true);
    pn_hal_sim_set_aux(true);
    run_hosted(10u, host); /* t = 110: both pressed since t = 105 */
    PN_CHECK_EQ(pn_node_inputs(&g_node), PN_INPUT_CLUTCH_PRESSED | PN_INPUT_AUX_PRESSED);
    PN_CHECK_EQ(st->sample_gaps, 0u);
    ts_link_clear(&g_link);

    /* Exactly PN_MAX_SAMPLE_GAP_MS between two ticks is still tolerated. */
    pn_hal_sim_advance(PN_MAX_SAMPLE_GAP_MS - 1u);
    run_hosted(1u, host); /* t = 130 */
    PN_CHECK_EQ(st->sample_gaps, 0u);
    PN_CHECK_EQ(ts_count(&g_link, (uint8_t)PN_FRAME_EVENT), 0u);
    PN_CHECK_EQ(pn_node_inputs(&g_node), PN_INPUT_CLUTCH_PRESSED | PN_INPUT_AUX_PRESSED);
    ts_link_clear(&g_link);

    /* One millisecond more is not. The pedals are still held down and the
     * stop loop is still closed, but the node did not see that. */
    pn_hal_sim_advance(PN_MAX_SAMPLE_GAP_MS);
    run_hosted(1u, host); /* t = 151 */
    PN_CHECK_EQ(st->sample_gaps, 1u);
    PN_CHECK_EQ(pn_node_inputs(&g_node), PN_INPUT_STOP_ASSERTED);
    PN_CHECK_EQ(pn_hal_sim_led(), PN_LED_STOPPED_OR_FAULT);
    /* EVENTs in the usual order, each with the inputs after its change,
     * then the STATUS that was due. */
    PN_CHECK_EQ(g_link.log_count, 4u);
    for (i = 0u; (i < 3u) && (i < g_link.log_count); i++) {
        PN_CHECK_EQ(g_link.log[i].type, PN_FRAME_EVENT);
        PN_CHECK_EQ(g_link.log[i].payload.event.uptime_ms, 151u);
    }
    PN_CHECK_EQ(g_link.log[0].payload.event.event_code, PN_EVENT_STOP_ASSERTED);
    PN_CHECK_EQ(g_link.log[0].payload.event.inputs,
                PN_INPUT_STOP_ASSERTED | PN_INPUT_CLUTCH_PRESSED | PN_INPUT_AUX_PRESSED);
    PN_CHECK_EQ(g_link.log[1].payload.event.event_code, PN_EVENT_CLUTCH_UP);
    PN_CHECK_EQ(g_link.log[1].payload.event.inputs,
                PN_INPUT_STOP_ASSERTED | PN_INPUT_AUX_PRESSED);
    PN_CHECK_EQ(g_link.log[2].payload.event.event_code, PN_EVENT_AUX_UP);
    PN_CHECK_EQ(g_link.log[2].payload.event.inputs, PN_INPUT_STOP_ASSERTED);
    PN_CHECK_EQ(g_link.log[3].type, PN_FRAME_STATUS);
    PN_CHECK_EQ(g_link.log[3].payload.status.inputs, PN_INPUT_STOP_ASSERTED);
    PN_CHECK_EQ(g_link.log[3].payload.status.led_state, PN_LED_STOPPED_OR_FAULT);

    /* Every input completes its debounce again: the pedals on the fifth
     * sample (t = 151 .. 155). The stop was reported by the EVENT of t = 151
     * (taken by the port at the end of that tick), so its 50 closed samples
     * are those of t = 152 .. 201. */
    ts_link_clear(&g_link);
    run_hosted(3u, host); /* t = 154 */
    PN_CHECK_EQ(g_link.log_count, 0u);
    run_hosted(1u, host); /* t = 155 */
    PN_CHECK_EQ(ts_count_events(&g_link, (uint8_t)PN_EVENT_CLUTCH_DOWN), 1u);
    PN_CHECK_EQ(ts_count_events(&g_link, (uint8_t)PN_EVENT_AUX_DOWN), 1u);
    run_hosted(45u, host); /* t = 200 */
    PN_CHECK_EQ(ts_count_events(&g_link, (uint8_t)PN_EVENT_STOP_RELEASED), 0u);
    run_hosted(1u, host); /* t = 201 */
    f = ts_find_event(&g_link, (uint8_t)PN_EVENT_STOP_RELEASED);
    PN_CHECK(f != NULL);
    if (f != NULL) {
        PN_CHECK_EQ(f->payload.event.uptime_ms, 201u);
        PN_CHECK_EQ(f->payload.event.inputs, PN_INPUT_CLUTCH_PRESSED | PN_INPUT_AUX_PRESSED);
    }

    /* A pedal released while the loop was blind is never reported as
     * pressed afterwards, not even in the first STATUS. */
    ts_link_clear(&g_link);
    pn_hal_sim_set_clutch(false);
    pn_hal_sim_set_aux(false);
    pn_hal_sim_advance(60u);
    run_hosted(40u, host); /* t = 262 .. 301 */
    PN_CHECK_EQ(st->sample_gaps, 2u);
    PN_CHECK(g_link.log_count >= 4u);
    PN_CHECK_EQ(g_link.log[0].payload.event.event_code, PN_EVENT_STOP_ASSERTED);
    PN_CHECK_EQ(g_link.log[1].payload.event.event_code, PN_EVENT_CLUTCH_UP);
    PN_CHECK_EQ(g_link.log[2].payload.event.event_code, PN_EVENT_AUX_UP);
    for (i = 2u; i < g_link.log_count; i++) {
        f = &g_link.log[i];
        if (f->type == PN_FRAME_STATUS) {
            PN_CHECK_EQ(f->payload.status.inputs, PN_INPUT_STOP_ASSERTED);
        } else {
            PN_CHECK_EQ(f->type, PN_FRAME_EVENT);
            PN_CHECK_EQ(f->payload.event.inputs, PN_INPUT_STOP_ASSERTED);
        }
    }
    PN_CHECK_EQ(g_link.errors, 0u);
}

static void test_inputs_are_sampled_once_per_tick(void)
{
    power_on();
    PN_CHECK_EQ(pn_hal_sim_input_read_count(), 0u);
    run_silent(250u);
    PN_CHECK_EQ(pn_hal_sim_input_read_count(), 250u);
}

/*
 * The filters count milliseconds of the clock. A loop that calls
 * pn_node_tick several times within one millisecond (a pacing function that
 * returns at once, a time base that stopped) must not shorten them.
 */
static void test_ticks_within_one_millisecond_are_not_samples(void)
{
    const pn_frame_t *f;
    unsigned ms;
    unsigned i;

    power_on_and_settle(); /* t = 100 */
    pn_hal_sim_set_stop_loop_closed(false);
    run_silent(1u); /* t = 101: stop asserted */
    PN_CHECK_EQ(pn_node_inputs(&g_node), PN_INPUT_STOP_ASSERTED);
    pn_hal_sim_set_stop_loop_closed(true);
    ts_link_clear(&g_link);

    /* 1000 ticks with the loop closed and the clock at t = 101. */
    for (i = 0u; i < 1000u; i++) {
        pn_node_tick(&g_node);
    }
    ts_link_drain(&g_link);
    PN_CHECK_EQ(pn_node_inputs(&g_node), PN_INPUT_STOP_ASSERTED);
    PN_CHECK_EQ(ts_count(&g_link, (uint8_t)PN_FRAME_EVENT), 0u);

    /* Four ticks in each of the next 49 ms (t = 102 .. 150): 49 samples. */
    for (ms = 0u; ms < 49u; ms++) {
        pn_hal_sim_advance(1u);
        for (i = 0u; i < 4u; i++) {
            pn_node_tick(&g_node);
        }
        ts_link_drain(&g_link);
    }
    PN_CHECK_EQ(pn_node_inputs(&g_node), PN_INPUT_STOP_ASSERTED);
    PN_CHECK_EQ(ts_count_events(&g_link, (uint8_t)PN_EVENT_STOP_RELEASED), 0u);
    /* The 50th millisecond with the loop closed releases it. */
    run_silent(1u); /* t = 151 */
    f = ts_find_event(&g_link, (uint8_t)PN_EVENT_STOP_RELEASED);
    PN_CHECK(f != NULL);
    if (f != NULL) {
        PN_CHECK_EQ(f->payload.event.uptime_ms, 151u);
    }

    /* Same for a pedal: 5 distinct milliseconds, however many ticks. */
    ts_link_clear(&g_link);
    pn_hal_sim_set_clutch(true);
    for (i = 0u; i < 100u; i++) {
        pn_node_tick(&g_node); /* still t = 151 */
    }
    for (ms = 0u; ms < 4u; ms++) {
        pn_hal_sim_advance(1u);
        for (i = 0u; i < 3u; i++) {
            pn_node_tick(&g_node);
        }
    }
    ts_link_drain(&g_link); /* t = 155: four samples */
    PN_CHECK_EQ(ts_count(&g_link, (uint8_t)PN_FRAME_EVENT), 0u);
    run_silent(1u); /* t = 156 */
    f = ts_find_event(&g_link, (uint8_t)PN_EVENT_CLUTCH_DOWN);
    PN_CHECK(f != NULL);
    if (f != NULL) {
        PN_CHECK_EQ(f->payload.event.uptime_ms, 156u);
    }

    /* The fail-safe direction does not wait for the clock: an open loop
     * seen by a tick of the same millisecond asserts the stop at once. */
    ts_link_clear(&g_link);
    pn_hal_sim_set_stop_loop_closed(false);
    pn_node_tick(&g_node); /* still t = 156 */
    ts_link_drain(&g_link);
    PN_CHECK_EQ(pn_node_inputs(&g_node), PN_INPUT_STOP_ASSERTED | PN_INPUT_CLUTCH_PRESSED);
    f = ts_find_event(&g_link, (uint8_t)PN_EVENT_STOP_ASSERTED);
    PN_CHECK(f != NULL);
    if (f != NULL) {
        PN_CHECK_EQ(f->payload.event.uptime_ms, 156u);
    }

    /* ...and an open sample seen that way restarts the count of the release:
     * closed for t = 157 .. 186 (30 samples), open in a second tick of
     * t = 186, closed again: released at t = 236, not at t = 206. */
    pn_hal_sim_set_stop_loop_closed(true);
    run_silent(30u); /* t = 186 */
    pn_hal_sim_set_stop_loop_closed(false);
    pn_node_tick(&g_node); /* still t = 186 */
    pn_hal_sim_set_stop_loop_closed(true);
    ts_link_clear(&g_link);
    run_silent(49u); /* t = 235 */
    PN_CHECK_EQ(ts_count_events(&g_link, (uint8_t)PN_EVENT_STOP_RELEASED), 0u);
    PN_CHECK((pn_node_inputs(&g_node) & PN_INPUT_STOP_ASSERTED) != 0u);
    run_silent(1u); /* t = 236 */
    f = ts_find_event(&g_link, (uint8_t)PN_EVENT_STOP_RELEASED);
    PN_CHECK(f != NULL);
    if (f != NULL) {
        PN_CHECK_EQ(f->payload.event.uptime_ms, 236u);
    }
    PN_CHECK_EQ(g_link.errors, 0u);
}

/* A port that returns from pn_hal_read_inputs without writing anything (it
 * could not read its pins) is taken as the safe side: stop loop open, pedals
 * released. */
static void test_inputs_left_untouched_by_the_port_read_as_safe(void)
{
    const uint8_t host = (uint8_t)PN_HOST_SESSION_ACTIVE;
    const pn_frame_t *f;

    power_on_and_settle(); /* t = 100 */
    pn_hal_sim_set_clutch(true);
    pn_hal_sim_set_aux(true);
    run_hosted(10u, host); /* t = 110 */
    PN_CHECK_EQ(pn_node_inputs(&g_node), PN_INPUT_CLUTCH_PRESSED | PN_INPUT_AUX_PRESSED);
    ts_link_clear(&g_link);

    pn_hal_sim_set_inputs_untouched(true);
    run_hosted(1u, host); /* t = 111: first sample that the port did not fill */
    PN_CHECK_EQ(pn_node_inputs(&g_node),
                PN_INPUT_STOP_ASSERTED | PN_INPUT_CLUTCH_PRESSED | PN_INPUT_AUX_PRESSED);
    f = ts_find_event(&g_link, (uint8_t)PN_EVENT_STOP_ASSERTED);
    PN_CHECK(f != NULL);
    if (f != NULL) {
        PN_CHECK_EQ(f->payload.event.uptime_ms, 111u);
    }
    run_hosted(4u, host); /* t = 115: fifth sample of "released" */
    PN_CHECK_EQ(pn_node_inputs(&g_node), PN_INPUT_STOP_ASSERTED);
    PN_CHECK_EQ(ts_count_events(&g_link, (uint8_t)PN_EVENT_CLUTCH_UP), 1u);
    PN_CHECK_EQ(ts_count_events(&g_link, (uint8_t)PN_EVENT_AUX_UP), 1u);
    run_hosted(500u, host); /* t = 615 */
    PN_CHECK_EQ(pn_node_inputs(&g_node), PN_INPUT_STOP_ASSERTED);
    PN_CHECK_EQ(pn_hal_sim_led(), PN_LED_STOPPED_OR_FAULT);

    /* The port reads again: every input earns its way back. */
    pn_hal_sim_set_inputs_untouched(false);
    run_hosted(49u, host); /* t = 664 */
    PN_CHECK_EQ(pn_node_inputs(&g_node),
                PN_INPUT_STOP_ASSERTED | PN_INPUT_CLUTCH_PRESSED | PN_INPUT_AUX_PRESSED);
    run_hosted(1u, host); /* t = 665 */
    PN_CHECK_EQ(pn_node_inputs(&g_node), PN_INPUT_CLUTCH_PRESSED | PN_INPUT_AUX_PRESSED);
    PN_CHECK_EQ(g_link.errors, 0u);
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

    /* Every valid request gets its own HELLO (contract, section 8.3), one
     * per tick: three requests processed in the tick of t = 107 are answered
     * at t = 107, 108 and 109, and by nothing else. */
    ts_link_clear(&g_link);
    ts_host_hello_req(1u);
    ts_host_hello_req(2u);
    ts_host_hello_req(3u);
    run_silent(1u); /* t = 107 */
    PN_CHECK_EQ(pn_node_stats(&g_node)->rx_frames, 4u);
    PN_CHECK_EQ(ts_count(&g_link, (uint8_t)PN_FRAME_HELLO), 1u);
    PN_CHECK_EQ(g_node.hello_pending, 2u);
    run_silent(1u); /* t = 108 */
    PN_CHECK_EQ(ts_count(&g_link, (uint8_t)PN_FRAME_HELLO), 2u);
    run_silent(1u); /* t = 109 */
    PN_CHECK_EQ(ts_count(&g_link, (uint8_t)PN_FRAME_HELLO), 3u);
    PN_CHECK_EQ(g_node.hello_pending, 0u);
    run_silent(10u); /* t = 119 */
    PN_CHECK_EQ(ts_count(&g_link, (uint8_t)PN_FRAME_HELLO), 3u);
    for (i = 0u; i < 3u; i++) {
        f = ts_nth(&g_link, (uint8_t)PN_FRAME_HELLO, i);
        PN_CHECK(f != NULL);
        if (f != NULL) {
            /* seq_before + 1 was the first answer; no other frame in between. */
            PN_CHECK_EQ(f->seq, (uint16_t)(seq_before + 2u + i));
            PN_CHECK_EQ(f->payload.hello.device_serial, 0xA1B2C3D4u);
        }
    }
    /* A request in a later tick is answered again. */
    ts_host_hello_req(4u);
    run_silent(1u); /* t = 120 */
    PN_CHECK_EQ(ts_count(&g_link, (uint8_t)PN_FRAME_HELLO), 4u);
    PN_CHECK_EQ(pn_node_stats(&g_node)->rx_frames, 5u);

    /* HELLO_REQ is not a heartbeat: it does not clear host_timeout... */
    PN_CHECK_EQ(pn_node_flags(&g_node), PN_FLAG_HOST_TIMEOUT);

    /* ...and it does not postpone it either. One heartbeat is processed at
     * t = 121; requests keep arriving every 100 ms; host_timeout is still
     * raised at t = 621. */
    heartbeat_and_tick(0u, (uint8_t)PN_HOST_IDLE);
    PN_CHECK_EQ(pn_hal_sim_time(), 121u);
    PN_CHECK_EQ(pn_node_flags(&g_node), 0u);
    for (i = 0u; i < 4u; i++) {
        ts_host_hello_req((uint16_t)(5u + i));
        run_silent(100u);
        PN_CHECK_EQ(pn_node_flags(&g_node), 0u);
    }
    ts_host_hello_req(9u);
    run_silent(99u); /* t = 620 */
    PN_CHECK_EQ(pn_node_flags(&g_node), 0u);
    ts_host_hello_req(10u);
    run_silent(1u); /* t = 621 */
    PN_CHECK_EQ(pn_node_flags(&g_node), PN_FLAG_HOST_TIMEOUT);
    PN_CHECK_EQ(pn_node_stats(&g_node)->rx_frames, 12u);
    PN_CHECK_EQ(total_rejects(pn_node_stats(&g_node)), 0u);
}

/* The answers owed are bounded: while the port takes nothing, requests
 * beyond PN_HELLO_MAX_PENDING are covered by the answers already owed. */
static void test_hello_answers_owed_are_bounded(void)
{
    unsigned i;

    power_on_and_settle(); /* t = 100 */
    pn_hal_sim_set_tx_limit(0u);
    run_silent(20u); /* t = 120: a STATUS waits in the queue, the port is busy */
    PN_CHECK_EQ(g_node.tx_count, PN_MAX_WIRE_FRAME_SIZE);
    ts_link_clear(&g_link);

    /* 5 + 7 requests in two ticks: the first 8 are owed an answer each. */
    for (i = 0u; i < 5u; i++) {
        ts_host_hello_req((uint16_t)i);
    }
    run_silent(1u); /* t = 121 */
    PN_CHECK_EQ(g_node.hello_pending, 5u);
    for (i = 0u; i < 7u; i++) {
        ts_host_hello_req((uint16_t)(5u + i));
    }
    run_silent(1u); /* t = 122 */
    PN_CHECK_EQ(pn_node_stats(&g_node)->rx_frames, 13u); /* 1 heartbeat + 12 requests */
    PN_CHECK_EQ(g_node.hello_pending, PN_HELLO_MAX_PENDING);
    PN_CHECK_EQ(ts_count(&g_link, (uint8_t)PN_FRAME_HELLO), 0u);

    /* The port takes bytes again: exactly PN_HELLO_MAX_PENDING answers, one
     * per tick from the first tick that finds the transmitter idle. */
    pn_hal_sim_set_tx_limit(PN_HAL_SIM_NO_LIMIT);
    run_silent(1u); /* t = 123: the STATUS leaves; the transmitter was busy */
    PN_CHECK_EQ(ts_count(&g_link, (uint8_t)PN_FRAME_HELLO), 0u);
    for (i = 1u; i <= PN_HELLO_MAX_PENDING; i++) {
        run_silent(1u);
        PN_CHECK_EQ(ts_count(&g_link, (uint8_t)PN_FRAME_HELLO), i);
    }
    run_silent(50u);
    PN_CHECK_EQ(ts_count(&g_link, (uint8_t)PN_FRAME_HELLO), PN_HELLO_MAX_PENDING);
    PN_CHECK_EQ(g_node.hello_pending, 0u);
    PN_CHECK_EQ(g_link.errors, 0u);
}

static void test_led_follows_state(void)
{
    const pn_frame_t *f;

    power_on();
    run_silent(60u); /* t = 60: stop released at t = 50, no host yet */
    PN_CHECK_EQ(pn_node_inputs(&g_node), 0u);
    PN_CHECK_EQ(pn_node_flags(&g_node), PN_FLAG_HOST_TIMEOUT);
    PN_CHECK_EQ(pn_hal_sim_led(), PN_LED_STOPPED_OR_FAULT);

    /* Host present, no session: LED off, whatever the clutch does. */
    heartbeat_and_tick(0u, (uint8_t)PN_HOST_IDLE); /* t = 61 */
    PN_CHECK_EQ(pn_node_flags(&g_node), 0u);
    PN_CHECK_EQ(pn_hal_sim_led(), PN_LED_OFF);
    pn_hal_sim_set_clutch(true);
    run_silent(6u); /* t = 67; pressed since the sample at t = 62 */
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
    run_silent(49u); /* t = 143 */
    PN_CHECK_EQ(pn_hal_sim_led(), PN_LED_STOPPED_OR_FAULT);
    run_silent(1u); /* t = 144 */
    PN_CHECK_EQ(pn_hal_sim_led(), PN_LED_ENGAGED);

    /* Clutch released with a session active: idle. */
    pn_hal_sim_set_clutch(false);
    run_silent(4u); /* t = 148 */
    PN_CHECK_EQ(pn_hal_sim_led(), PN_LED_ENGAGED);
    run_silent(1u); /* t = 149 */
    PN_CHECK_EQ(pn_hal_sim_led(), PN_LED_IDLE);

    /* A heartbeat whose host_state is not defined in v1 is rejected whole:
     * it changes nothing and it is not a heartbeat. */
    heartbeat_and_tick(7u, 9u); /* t = 150 */
    PN_CHECK_EQ(pn_hal_sim_led(), PN_LED_IDLE);
    PN_CHECK_EQ(pn_node_stats(&g_node)->rx_rejects.field_errors, 1u);
    PN_CHECK_EQ(pn_node_stats(&g_node)->rx_frames, 7u);
    /* The last valid heartbeat was processed at t = 93. */
    run_silent(442u); /* t = 592 */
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
    /* Largest (delivery time - uptime_ms) seen in a STATUS or EVENT frame.
     * The link is drained after every tick, so "now" is the delivery time. */
    uint32_t max_age_ms;
} seq_watch_t;

static void seq_watch_frame(const pn_frame_t *frame, void *ctx)
{
    seq_watch_t *w = (seq_watch_t *)ctx;
    bool timed = false;
    uint32_t uptime_ms = 0u;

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

    if (frame->type == PN_FRAME_STATUS) {
        timed = true;
        uptime_ms = frame->payload.status.uptime_ms;
    } else if (frame->type == PN_FRAME_EVENT) {
        timed = true;
        uptime_ms = frame->payload.event.uptime_ms;
    }
    if (timed) {
        const uint32_t age = (uint32_t)(pn_hal_sim_time() - uptime_ms);

        if (age > w->max_age_ms) {
            w->max_age_ms = age;
        }
    }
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
     * needs: nothing is lost, nothing arrives damaged and nothing is late. */
    PN_CHECK_EQ(g_link.errors, 0u);
    PN_CHECK_EQ(watch.gaps, 0u);
    PN_CHECK_EQ(pn_node_stats(&g_node)->tx_frames_dropped, 0u);
    PN_CHECK_EQ(pn_node_stats(&g_node)->tx_frames_stale, 0u);
    PN_CHECK(watch.frames >= 150u);
    PN_CHECK(pn_node_stats(&g_node)->tx_frames - watch.frames <= 1u);
    PN_CHECK(watch.max_age_ms < 20u);
}

static void test_stalled_transmitter_discards_stale_frames(void)
{
    seq_watch_t watch;
    const pn_node_stats_t *st;
    const pn_frame_t *f;
    uint32_t feeds_before;

    memset(&watch, 0, sizeof watch);
    pn_hal_sim_reset();
    ts_link_init(&g_link, seq_watch_frame, &watch);
    ts_boot(&g_node, &g_link);
    st = pn_node_stats(&g_node);
    run_silent(100u); /* t = 100: everything sent, the queue is empty */
    PN_CHECK_EQ(st->tx_frames_dropped, 0u);
    PN_CHECK_EQ(st->tx_frames_stale, 0u);
    PN_CHECK_EQ(g_node.tx_count, 0u);
    ts_link_clear(&g_link);

    /* The transmitter accepts nothing for 2 s (e.g. a USB host that is not
     * reading). STATUS frames are queued at t = 120, 140, 160; the tick at
     * t = 180 finds the queue 60 ms old and discards them, and so on every
     * 60 ms: the last discard is at t = 2100. */
    pn_hal_sim_set_tx_limit(0u);
    feeds_before = pn_hal_sim_wdt_feed_count();
    run_silent(2000u); /* t = 2100 */
    PN_CHECK_EQ(st->tx_frames_stale, 99u);
    PN_CHECK_EQ(st->tx_frames_dropped, 0u);
    /* Only the STATUS of t = 2100 is waiting. */
    PN_CHECK_EQ(g_node.tx_count, PN_MAX_WIRE_FRAME_SIZE);
    PN_CHECK_EQ(g_link.log_count, 0u);
    /* A stalled transmitter is not a stalled loop: the watchdog is fed. */
    PN_CHECK_EQ(pn_hal_sim_wdt_feed_count() - feeds_before, 2000u);

    /* The transmitter recovers: what arrives first is current, not the state
     * of two seconds ago; the loss is visible as one gap in seq. */
    pn_hal_sim_set_tx_limit(PN_HAL_SIM_NO_LIMIT);
    run_silent(1u); /* t = 2101 */
    PN_CHECK_EQ(g_link.log_count, 1u);
    f = &g_link.log[0];
    PN_CHECK_EQ(f->type, PN_FRAME_STATUS);
    PN_CHECK_EQ(f->payload.status.uptime_ms, 2100u);
    run_silent(999u);
    PN_CHECK_EQ(g_link.errors, 0u);
    PN_CHECK_EQ(watch.gaps, 1u);
    PN_CHECK_EQ(watch.missing, 99u);
    PN_CHECK_EQ(watch.frames + st->tx_frames_stale, st->tx_frames);
    PN_CHECK_EQ(st->tx_frames, g_node.tx_seq);
    PN_CHECK(watch.max_age_ms <= PN_TX_MAX_BACKLOG_MS);
}

static void test_full_queue_drops_new_frames_whole(void)
{
    seq_watch_t watch;
    const pn_node_stats_t *st;
    unsigned i;

    memset(&watch, 0, sizeof watch);
    pn_hal_sim_reset();
    ts_link_init(&g_link, seq_watch_frame, &watch);
    ts_boot(&g_node, &g_link);
    st = pn_node_stats(&g_node);
    run_silent(100u);

    /* Stalled transmitter and a clutch that changes every 5 ms: one EVENT
     * every 5 ms plus STATUS is more than the queue holds in 60 ms. */
    pn_hal_sim_set_tx_limit(0u);
    for (i = 0u; i < 500u; i++) {
        pn_hal_sim_set_clutch(((i / 5u) % 2u) == 0u);
        run_silent(1u);
        PN_CHECK(g_node.tx_count <= PN_TX_QUEUE_SIZE);
        PN_CHECK(g_node.tx_head < PN_TX_QUEUE_SIZE);
    }
    PN_CHECK(st->tx_frames_dropped > 0u);
    PN_CHECK(st->tx_frames_stale > 0u);
    /* Every frame took a seq, queued or not. */
    PN_CHECK_EQ(st->tx_frames + st->tx_frames_dropped, g_node.tx_seq);

    /* Recovery: whole frames only, none of them old, and every lost frame
     * is accounted for by a gap in seq. */
    pn_hal_sim_set_clutch(false);
    pn_hal_sim_set_tx_limit(PN_HAL_SIM_NO_LIMIT);
    run_silent(500u);
    PN_CHECK_EQ(g_link.errors, 0u);
    PN_CHECK_EQ(g_node.tx_count, 0u);
    PN_CHECK_EQ(watch.missing, st->tx_frames_dropped + st->tx_frames_stale);
    PN_CHECK_EQ(watch.frames + st->tx_frames_stale, st->tx_frames);
    PN_CHECK_EQ(st->tx_frames + st->tx_frames_dropped, g_node.tx_seq);
    PN_CHECK(watch.max_age_ms <= PN_TX_MAX_BACKLOG_MS);
}

/*
 * A frame that the port took only in part and that then became stale must
 * not be completed later: the receiver has to reject it. Every cut position
 * of a 16-byte frame is tried (after 1 .. 15 bytes; 15 means that only the
 * delimiter was left), with different frame contents.
 */
static void test_stale_cut_frame_is_spoiled(void)
{
    static const uint32_t start_ms[] = {0u, 0x12345600u, 0xA5F1C3E0u, 0xFFFFFF00u};
    size_t s;
    unsigned cut;

    for (s = 0u; s < (sizeof start_ms / sizeof start_ms[0]); s++) {
        for (cut = 1u; cut < PN_MAX_WIRE_FRAME_SIZE; cut++) {
            const uint32_t t0 = start_ms[s];
            const pn_node_stats_t *st;
            const pn_frame_t *f;
            uint16_t seq_before;
            size_t i;

            pn_hal_sim_reset();
            pn_hal_sim_set_time(t0);
            ts_link_init(&g_link, NULL, NULL);
            ts_boot(&g_node, &g_link);
            st = pn_node_stats(&g_node);
            run_silent(119u); /* t0 + 119 */
            PN_CHECK_EQ(g_node.tx_count, 0u);
            PN_CHECK_EQ(g_link.errors, 0u);
            f = ts_last(&g_link, (uint8_t)PN_FRAME_STATUS);
            PN_CHECK(f != NULL);
            seq_before = (f != NULL) ? f->seq : (uint16_t)0u;
            ts_link_clear(&g_link);

            /* The port takes `cut` bytes of the STATUS of t0 + 120 and then
             * nothing for 60 ms. */
            pn_hal_sim_set_tx_limit((size_t)cut);
            run_silent(1u); /* t0 + 120 */
            PN_CHECK_EQ(g_node.tx_count, PN_MAX_WIRE_FRAME_SIZE - cut);
            pn_hal_sim_set_tx_limit(0u);
            run_silent(59u); /* t0 + 179: three frames queued, one of them cut */
            PN_CHECK_EQ(st->tx_frames_stale, 0u);
            PN_CHECK_EQ(g_link.frames, 8u); /* nothing new was decoded */
            PN_CHECK_EQ(g_link.errors, 0u);
            run_silent(1u); /* t0 + 180: stale, discarded */
            PN_CHECK_EQ(st->tx_frames_stale, 3u);
            PN_CHECK_EQ(g_link.log_count, 0u);

            /* The port takes bytes again. */
            pn_hal_sim_set_tx_limit(PN_HAL_SIM_NO_LIMIT);
            run_silent(100u); /* t0 + 280 */

            /* The cut frame was rejected, exactly once, and no frame older
             * than the discard was delivered. */
            PN_CHECK_EQ(g_link.errors, 1u);
            PN_CHECK_EQ(g_link.log_count, 6u); /* STATUS of t0 + 180 .. t0 + 280 */
            for (i = 0u; i < g_link.log_count; i++) {
                f = &g_link.log[i];
                PN_CHECK_EQ(f->type, PN_FRAME_STATUS);
                PN_CHECK_EQ(f->payload.status.uptime_ms, t0 + 180u + (20u * (uint32_t)i));
                /* seq: three frames are missing (t0 + 120, 140, 160). */
                PN_CHECK_EQ(f->seq, (uint16_t)(seq_before + 4u + i));
            }
            PN_CHECK_EQ(g_node.tx_abort_left, 0u);
            PN_CHECK(!g_node.tx_mid_frame);
        }
    }
}

/* Same as above when the port stays busy while the spoiling bytes wait, and
 * when it takes them one at a time. */
static void test_spoiling_survives_a_busy_port(void)
{
    const pn_node_stats_t *st;
    unsigned variant;

    for (variant = 0u; variant < 2u; variant++) {
        /* variant 0: cut after 9 bytes (lone delimiter closes the frame);
         * variant 1: cut after 15 bytes (0xFF, then the delimiter). */
        const size_t cut = (variant == 0u) ? 9u : 15u;

        pn_hal_sim_reset();
        ts_link_init(&g_link, NULL, NULL);
        ts_boot(&g_node, &g_link);
        st = pn_node_stats(&g_node);
        run_silent(119u);
        ts_link_clear(&g_link);

        pn_hal_sim_set_tx_limit(cut);
        run_silent(1u); /* t = 120 */
        pn_hal_sim_set_tx_limit(0u);
        /* Stalled for 300 ms more: several discards while the spoiling
         * bytes are still pending. */
        run_silent(300u); /* t = 420 */
        PN_CHECK_EQ(g_node.tx_abort_left, (variant == 0u) ? 1u : 2u);
        PN_CHECK(g_node.tx_mid_frame);
        PN_CHECK(st->tx_frames_stale >= 12u);
        PN_CHECK_EQ(g_link.log_count, 0u);
        PN_CHECK_EQ(g_link.errors, 0u);

        /* One byte per call from now on. */
        pn_hal_sim_set_tx_limit(1u);
        run_silent(1u); /* t = 421 */
        PN_CHECK_EQ(g_node.tx_abort_left, (variant == 0u) ? 0u : 1u);
        run_silent(79u); /* t = 500 */
        PN_CHECK_EQ(g_link.errors, 1u);
        PN_CHECK_EQ(g_node.tx_abort_left, 0u);
        /* Whatever arrived is a current STATUS: nothing from before the
         * last discard (t = 420). */
        PN_CHECK(g_link.log_count >= 1u);
        if (g_link.log_count >= 1u) {
            PN_CHECK_EQ(g_link.log[0].type, PN_FRAME_STATUS);
            PN_CHECK(g_link.log[0].payload.status.uptime_ms >= 420u);
        }
    }
}

/* A loop that stops for a while (and is not reset) must not deliver what it
 * had queued before stopping. */
static void test_frames_queued_before_a_loop_stall_are_discarded(void)
{
    const pn_node_stats_t *st;

    power_on();
    st = pn_node_stats(&g_node);
    run_silent(119u); /* t = 119 */
    ts_link_clear(&g_link);

    pn_hal_sim_set_tx_limit(0u);
    run_silent(1u); /* t = 120: STATUS queued, not sent */
    PN_CHECK_EQ(g_node.tx_count, PN_MAX_WIRE_FRAME_SIZE);
    pn_hal_sim_set_tx_limit(PN_HAL_SIM_NO_LIMIT);

    /* The loop does not run for 200 ms; the port is fine again. */
    pn_hal_sim_advance(199u);
    run_silent(1u); /* t = 320 */
    PN_CHECK_EQ(st->tx_frames_stale, 1u);
    PN_CHECK_EQ(g_link.errors, 0u);
    /* Only frames of t = 320: the stop_asserted EVENT of the blind interval
     * (see test_blind_interval_returns_inputs_to_the_safe_side) and STATUS. */
    PN_CHECK_EQ(g_link.log_count, 2u);
    PN_CHECK_EQ(g_link.log[0].type, PN_FRAME_EVENT);
    PN_CHECK_EQ(g_link.log[0].payload.event.event_code, PN_EVENT_STOP_ASSERTED);
    PN_CHECK_EQ(g_link.log[0].payload.event.uptime_ms, 320u);
    PN_CHECK_EQ(g_link.log[1].type, PN_FRAME_STATUS);
    PN_CHECK_EQ(g_link.log[1].payload.status.uptime_ms, 320u);
}

/* The queue holds exactly eight frames: the eighth fits and is not dropped;
 * the ninth is dropped whole and still takes its seq. */
static void test_queue_takes_a_frame_that_fits_exactly(void)
{
    const pn_node_stats_t *st;

    pn_hal_sim_reset();
    pn_hal_sim_set_tx_limit(0u); /* the port takes nothing from the start */
    ts_link_init(&g_link, NULL, NULL);
    ts_boot(&g_node, &g_link);
    st = pn_node_stats(&g_node);
    PN_CHECK_EQ(g_node.tx_count, 2u * PN_MAX_WIRE_FRAME_SIZE); /* HELLO, boot EVENT */

    pn_hal_sim_set_clutch(true);
    pn_hal_sim_set_aux(true);
    run_silent(5u); /* t = 5: clutch_down, aux_down */
    pn_hal_sim_set_clutch(false);
    pn_hal_sim_set_aux(false);
    run_silent(5u); /* t = 10: clutch_up, aux_up */
    PN_CHECK_EQ(g_node.tx_count, 6u * PN_MAX_WIRE_FRAME_SIZE);
    run_silent(29u); /* t = 39: + STATUS of t = 20 */
    PN_CHECK_EQ(g_node.tx_count, 7u * PN_MAX_WIRE_FRAME_SIZE);
    run_silent(1u); /* t = 40: the STATUS that fills the queue to the last byte */
    PN_CHECK_EQ(g_node.tx_count, PN_TX_QUEUE_SIZE);
    PN_CHECK_EQ(st->tx_frames, 8u);
    PN_CHECK_EQ(st->tx_frames_dropped, 0u);
    PN_CHECK_EQ(g_node.tx_seq, 8u);

    pn_hal_sim_set_clutch(true);
    run_silent(5u); /* t = 45: clutch_down does not fit */
    PN_CHECK_EQ(pn_node_inputs(&g_node), PN_INPUT_STOP_ASSERTED | PN_INPUT_CLUTCH_PRESSED);
    PN_CHECK_EQ(g_node.tx_count, PN_TX_QUEUE_SIZE);
    PN_CHECK_EQ(st->tx_frames, 8u);
    PN_CHECK_EQ(st->tx_frames_dropped, 1u);
    PN_CHECK_EQ(g_node.tx_seq, 9u);

    /* t = 60: everything queued is stale. The port takes bytes again and
     * what arrives is whole and current; the losses show as a gap in seq. */
    run_silent(14u); /* t = 59 */
    PN_CHECK_EQ(st->tx_frames_stale, 0u);
    run_silent(1u); /* t = 60 */
    PN_CHECK_EQ(st->tx_frames_stale, 8u);
    PN_CHECK_EQ(g_node.tx_count, PN_MAX_WIRE_FRAME_SIZE); /* the STATUS of t = 60 */
    pn_hal_sim_set_tx_limit(PN_HAL_SIM_NO_LIMIT);
    ts_link_clear(&g_link);
    run_silent(1u); /* t = 61 */
    PN_CHECK_EQ(g_link.log_count, 1u);
    PN_CHECK_EQ(g_link.log[0].type, PN_FRAME_STATUS);
    PN_CHECK_EQ(g_link.log[0].seq, 9u);
    PN_CHECK_EQ(g_link.log[0].payload.status.uptime_ms, 60u);
    PN_CHECK_EQ(g_link.errors, 0u);
}

/* What a stalled transmitter does must not depend on where the 32-bit
 * millisecond counter is: the same scenario started so that the counter
 * wraps at each millisecond of the stall gives the same discards. */
typedef struct {
    uint32_t stale_at[8]; /* tx_frames_stale every 50 ms of the stall */
    uint16_t queued_at_end;
    uint32_t first_uptime_after; /* relative to the start, of the first frame delivered */
    size_t frames_after;
    uint32_t errors;
} stall_trace_t;

static void run_stall_scenario(uint32_t t0, stall_trace_t *trace)
{
    unsigned i;

    memset(trace, 0, sizeof *trace);
    pn_hal_sim_reset();
    pn_hal_sim_set_time(t0);
    ts_link_init(&g_link, NULL, NULL);
    ts_boot(&g_node, &g_link);
    run_silent(100u);
    pn_hal_sim_set_tx_limit(0u);
    for (i = 0u; i < 8u; i++) {
        run_silent(50u);
        trace->stale_at[i] = pn_node_stats(&g_node)->tx_frames_stale;
    }
    trace->queued_at_end = g_node.tx_count;
    ts_link_clear(&g_link);
    pn_hal_sim_set_tx_limit(PN_HAL_SIM_NO_LIMIT);
    run_silent(1u);
    trace->frames_after = g_link.log_count;
    if ((g_link.log_count > 0u) && (g_link.log[0].type == PN_FRAME_STATUS)) {
        trace->first_uptime_after = (uint32_t)(g_link.log[0].payload.status.uptime_ms - t0);
    }
    trace->errors = g_link.errors;
}

static void test_freshness_rule_across_the_clock_wrap(void)
{
    stall_trace_t reference;
    stall_trace_t trace;
    uint32_t wrap_after_ms;
    unsigned i;

    run_stall_scenario(0u, &reference);
    /* Sanity of the reference: discards every 60 ms from t = 180 on, three
     * STATUS each; the last one at t = 480, then t = 480 and 500 wait. */
    PN_CHECK_EQ(reference.stale_at[0], 0u);  /* t = 150 */
    PN_CHECK_EQ(reference.stale_at[1], 3u);  /* t = 200 */
    PN_CHECK_EQ(reference.stale_at[7], 18u); /* t = 500 */
    PN_CHECK_EQ(reference.queued_at_end, 2u * PN_MAX_WIRE_FRAME_SIZE);
    PN_CHECK_EQ(reference.frames_after, 2u);
    PN_CHECK_EQ(reference.first_uptime_after, 480u);
    PN_CHECK_EQ(reference.errors, 0u);

    /* The counter wraps 90 .. 520 ms after the start: before the stall,
     * at every millisecond of it, and after it. */
    for (wrap_after_ms = 90u; wrap_after_ms <= 520u; wrap_after_ms++) {
        run_stall_scenario((uint32_t)(0u - wrap_after_ms), &trace);
        for (i = 0u; i < 8u; i++) {
            PN_CHECK_EQ(trace.stale_at[i], reference.stale_at[i]);
        }
        PN_CHECK_EQ(trace.queued_at_end, reference.queued_at_end);
        PN_CHECK_EQ(trace.frames_after, reference.frames_after);
        PN_CHECK_EQ(trace.first_uptime_after, reference.first_uptime_after);
        PN_CHECK_EQ(trace.errors, 0u);
    }
}

/* ------------------------------------------------------------------------ */
/* The stop is never released before it has been reported                    */
/* ------------------------------------------------------------------------ */

static void test_stop_is_held_until_the_port_has_taken_it(void)
{
    const pn_node_stats_t *st;
    const pn_frame_t *f;

    power_on_and_settle(); /* t = 100 */
    st = pn_node_stats(&g_node);
    PN_CHECK(!g_node.stop_unreported);

    /* The port takes nothing from t = 101 on (a USB host that is not
     * reading, for instance). The stop is pressed for 1 ms. */
    pn_hal_sim_set_tx_limit(0u);
    pn_hal_sim_set_stop_loop_closed(false);
    run_silent(1u); /* t = 101: asserted; the EVENT waits in the queue */
    PN_CHECK_EQ(pn_node_inputs(&g_node), PN_INPUT_STOP_ASSERTED);
    PN_CHECK(g_node.stop_unreported);
    PN_CHECK_EQ(g_node.stop_report_left, PN_MAX_WIRE_FRAME_SIZE);
    pn_hal_sim_set_stop_loop_closed(true);

    /* 64 ms with the loop closed. The EVENT and the STATUS frames of t = 120,
     * 140 and 160 were discarded as stale at t = 161: nobody has been told,
     * so the stop is still asserted. */
    run_silent(64u); /* t = 165 */
    PN_CHECK_EQ(st->tx_frames_stale, 4u);
    PN_CHECK_EQ(g_link.log_count, 0u);
    PN_CHECK_EQ(pn_node_inputs(&g_node), PN_INPUT_STOP_ASSERTED);
    PN_CHECK(g_node.stop_unreported);
    PN_CHECK_EQ(g_node.stop_report_left, 0u);

    /* The port takes bytes again at t = 166. The next frame is the STATUS of
     * t = 180: it carries the stop bit and it is the report. */
    pn_hal_sim_set_tx_limit(PN_HAL_SIM_NO_LIMIT);
    run_silent(14u); /* t = 179 */
    PN_CHECK_EQ(g_link.log_count, 0u);
    PN_CHECK(g_node.stop_unreported);
    run_silent(1u); /* t = 180 */
    PN_CHECK_EQ(g_link.log_count, 1u);
    PN_CHECK_EQ(g_link.log[0].type, PN_FRAME_STATUS);
    PN_CHECK_EQ(g_link.log[0].payload.status.inputs, PN_INPUT_STOP_ASSERTED);
    PN_CHECK(!g_node.stop_unreported);

    /* From there, the usual 50 closed samples: t = 181 .. 230. */
    run_silent(49u); /* t = 229 */
    PN_CHECK_EQ(pn_node_inputs(&g_node), PN_INPUT_STOP_ASSERTED);
    PN_CHECK_EQ(ts_count_events(&g_link, (uint8_t)PN_EVENT_STOP_RELEASED), 0u);
    run_silent(1u); /* t = 230 */
    f = ts_find_event(&g_link, (uint8_t)PN_EVENT_STOP_RELEASED);
    PN_CHECK(f != NULL);
    if (f != NULL) {
        PN_CHECK_EQ(f->payload.event.uptime_ms, 230u);
        PN_CHECK_EQ(f->payload.event.inputs, 0u);
    }
    PN_CHECK_EQ(g_link.errors, 0u);
}

/* A frame that carries the stop bit but was only taken in part does not
 * count as a report, and neither does a frame that was spoiled. */
static void test_stop_report_needs_a_whole_frame(void)
{
    power_on_and_settle(); /* t = 100 */
    pn_hal_sim_set_tx_limit(15u); /* everything but the delimiter */
    pn_hal_sim_set_stop_loop_closed(false);
    run_silent(1u); /* t = 101: 15 bytes of the EVENT are with the port */
    pn_hal_sim_set_stop_loop_closed(true);
    PN_CHECK(g_node.stop_unreported);
    PN_CHECK_EQ(g_node.stop_report_left, 1u);
    pn_hal_sim_set_tx_limit(0u);
    run_silent(100u); /* t = 201: stale, the cut EVENT is spoiled */
    PN_CHECK(g_node.stop_unreported);
    PN_CHECK_EQ(pn_node_inputs(&g_node), PN_INPUT_STOP_ASSERTED);
    PN_CHECK_EQ(ts_count_events(&g_link, (uint8_t)PN_EVENT_STOP_ASSERTED), 0u);

    /* One byte per call: the delimiter of the frame that reports the stop is
     * what clears it. */
    pn_hal_sim_set_tx_limit(1u);
    ts_link_clear(&g_link);
    while (g_node.stop_unreported && (pn_hal_sim_time() < 400u)) {
        PN_CHECK_EQ(g_link.log_count, 0u); /* no whole frame yet */
        run_silent(1u);
    }
    PN_CHECK(!g_node.stop_unreported);
    PN_CHECK_EQ(g_link.log_count, 1u);
    PN_CHECK((g_link.log[0].type == PN_FRAME_STATUS) || (g_link.log[0].type == PN_FRAME_EVENT));
    PN_CHECK_EQ(g_link.errors, 1u); /* the spoiled EVENT */
    PN_CHECK_EQ(pn_node_inputs(&g_node), PN_INPUT_STOP_ASSERTED);
}

/* At start-up the stop is asserted and nothing has been reported: with a
 * port that takes nothing, the 50 ms of the release start when it does.
 * The start-up HELLO and boot EVENT are not exempt from the freshness rule:
 * a port that takes nothing for PN_TX_MAX_BACKLOG_MS after start-up (a
 * USB-CDC device that the host has not opened yet) loses them, and the host
 * gets the identity by asking with HELLO_REQ (contract, section 9.1). */
static void test_boot_stop_is_held_until_the_port_takes_frames(void)
{
    const pn_node_stats_t *st = pn_node_stats(&g_node);
    const pn_frame_t *f;

    pn_hal_sim_reset();
    pn_hal_sim_set_tx_limit(0u);
    ts_link_init(&g_link, NULL, NULL);
    ts_boot(&g_node, &g_link);
    PN_CHECK(g_node.stop_unreported);
    run_silent(200u); /* t = 200: loop closed all the time, nothing delivered */
    PN_CHECK_EQ(g_link.log_count, 0u);
    PN_CHECK_EQ(pn_node_inputs(&g_node), PN_INPUT_STOP_ASSERTED);
    PN_CHECK(g_node.stop_unreported);

    /* HELLO, the boot EVENT and the STATUS of t = 20 .. 160 were discarded
     * at t = 60, 120 and 180. */
    PN_CHECK_EQ(st->tx_frames_stale, 10u);

    pn_hal_sim_set_tx_limit(PN_HAL_SIM_NO_LIMIT);
    run_silent(1u); /* t = 201: the STATUS of t = 180 and t = 200 leave */
    PN_CHECK(!g_node.stop_unreported);
    PN_CHECK_EQ(ts_count(&g_link, (uint8_t)PN_FRAME_STATUS), 2u);
    PN_CHECK_EQ(g_link.log_count, 2u); /* no HELLO, no boot EVENT */
    PN_CHECK_EQ(ts_count(&g_link, (uint8_t)PN_FRAME_HELLO), 0u);
    PN_CHECK_EQ(ts_count_events(&g_link, (uint8_t)PN_EVENT_BOOT), 0u);
    if (g_link.log_count >= 1u) {
        PN_CHECK_EQ(g_link.log[0].seq, 10u); /* seq 0 .. 9 were discarded */
        PN_CHECK_EQ(g_link.log[0].payload.status.inputs, PN_INPUT_STOP_ASSERTED);
    }
    run_silent(49u); /* t = 250 */
    PN_CHECK_EQ(pn_node_inputs(&g_node), PN_INPUT_STOP_ASSERTED);
    run_silent(1u); /* t = 251: 50th closed sample after the report */
    f = ts_find_event(&g_link, (uint8_t)PN_EVENT_STOP_RELEASED);
    PN_CHECK(f != NULL);
    if (f != NULL) {
        PN_CHECK_EQ(f->payload.event.uptime_ms, 251u);
    }
    /* The host asks for the identity that it did not get. */
    ts_host_hello_req(0u);
    run_silent(1u); /* t = 252 */
    PN_CHECK_EQ(ts_count(&g_link, (uint8_t)PN_FRAME_HELLO), 1u);
    PN_CHECK_EQ(g_link.errors, 0u);
}

/* The stop that the blind interval rule asserts is held the same way. */
static void test_blind_interval_stop_is_held_until_reported(void)
{
    const pn_frame_t *f;

    power_on_and_settle(); /* t = 100 */
    pn_hal_sim_set_tx_limit(0u);
    pn_hal_sim_advance(30u);
    run_silent(1u); /* t = 131: blind for 31 ms, stop asserted; nothing leaves */
    PN_CHECK_EQ(pn_node_stats(&g_node)->sample_gaps, 1u);
    PN_CHECK_EQ(pn_node_inputs(&g_node), PN_INPUT_STOP_ASSERTED);
    PN_CHECK(g_node.stop_unreported);
    /* t = 201: 70 closed samples. The EVENT and the STATUS frames of t = 131,
     * 140, 160 and 180 were discarded at t = 191; the STATUS of t = 200 waits. */
    run_silent(70u);
    PN_CHECK_EQ(pn_node_stats(&g_node)->tx_frames_stale, 5u);
    PN_CHECK_EQ(g_link.log_count, 0u);
    PN_CHECK_EQ(pn_node_inputs(&g_node), PN_INPUT_STOP_ASSERTED);

    pn_hal_sim_set_tx_limit(PN_HAL_SIM_NO_LIMIT);
    run_silent(1u); /* t = 202: the STATUS of t = 200 leaves and reports it */
    PN_CHECK_EQ(g_link.log_count, 1u);
    PN_CHECK_EQ(g_link.log[0].type, PN_FRAME_STATUS);
    PN_CHECK_EQ(g_link.log[0].payload.status.uptime_ms, 200u);
    PN_CHECK_EQ(g_link.log[0].payload.status.inputs, PN_INPUT_STOP_ASSERTED);
    PN_CHECK(!g_node.stop_unreported);
    run_silent(49u); /* t = 251 */
    PN_CHECK_EQ(pn_node_inputs(&g_node), PN_INPUT_STOP_ASSERTED);
    run_silent(1u); /* t = 252: 50th closed sample after the report */
    f = ts_find_event(&g_link, (uint8_t)PN_EVENT_STOP_RELEASED);
    PN_CHECK(f != NULL);
    if (f != NULL) {
        PN_CHECK_EQ(f->payload.event.uptime_ms, 252u);
    }
    PN_CHECK_EQ(g_link.errors, 0u);
}

/*
 * Host model of the contract (section 9.2): the peripheral is connected
 * while a STATUS was accepted within the last 100 ms; when it is lost the
 * host takes the stop as asserted. A press of the stop is "seen" if a frame
 * with the stop bit is accepted or the peripheral is declared lost.
 */
typedef struct {
    pn_rx_t rx;
    uint32_t last_status_ms;
    bool saw_stop;
    bool lost;
    uint32_t rejects;
} host_model_t;

static void host_model_step(host_model_t *h)
{
    uint8_t buf[256];
    size_t n;
    size_t k;

    while ((n = pn_hal_sim_tx_take(buf, sizeof buf)) > 0u) {
        for (k = 0u; k < n; k++) {
            pn_frame_t f;
            pn_reject_t why = PN_REJECT_NONE;
            const pn_rx_result_t r = pn_rx_push(&h->rx, buf[k], &f, &why);

            if (r == PN_RX_REJECT) {
                h->rejects++;
            } else if (r == PN_RX_FRAME) {
                if (f.type == PN_FRAME_STATUS) {
                    h->last_status_ms = pn_hal_sim_time();
                    if ((f.payload.status.inputs & PN_INPUT_STOP_ASSERTED) != 0u) {
                        h->saw_stop = true;
                    }
                } else if ((f.type == PN_FRAME_EVENT) &&
                           ((f.payload.event.inputs & PN_INPUT_STOP_ASSERTED) != 0u)) {
                    h->saw_stop = true;
                }
            }
        }
    }
    if ((uint32_t)(pn_hal_sim_time() - h->last_status_ms) > 100u) {
        h->lost = true;
    }
}

static void host_model_run(host_model_t *h, uint32_t ticks)
{
    uint32_t i;

    for (i = 0u; i < ticks; i++) {
        pn_hal_sim_advance(1u);
        pn_node_tick(&g_node);
        host_model_step(h);
    }
}

/* No press of the stop, however short, goes unnoticed because the port was
 * not taking bytes: every combination of stall length (40 .. 110 ms), press
 * length (1 .. 60 ms) and phase against the STATUS period. */
static void test_no_stop_press_is_lost_to_a_transmitter_stall(void)
{
    unsigned stall;
    unsigned press;
    unsigned phase;
    unsigned unseen = 0u;
    unsigned cases = 0u;
    unsigned stalls_that_discarded = 0u;

    for (stall = 40u; stall <= 110u; stall += 5u) {
        for (press = 1u; press <= 60u; press += 3u) {
            for (phase = 0u; phase < 20u; phase += 3u) {
                host_model_t host;

                pn_hal_sim_reset();
                memset(&host, 0, sizeof host);
                pn_rx_init(&host.rx, PN_RECEIVER_HOST);
                pn_node_init(&g_node);
                host_model_run(&host, 200u + phase);
                PN_CHECK_EQ(pn_node_inputs(&g_node), 0u);
                host.saw_stop = false;
                host.lost = false;

                /* The port stops taking bytes; one tick later the stop is
                 * pressed for `press` ms; the port comes back `stall` ms
                 * after it stopped. */
                pn_hal_sim_set_tx_limit(0u);
                host_model_run(&host, 1u);
                pn_hal_sim_set_stop_loop_closed(false);
                host_model_run(&host, press);
                pn_hal_sim_set_stop_loop_closed(true);
                if (stall > (press + 1u)) {
                    host_model_run(&host, stall - (press + 1u));
                }
                if (pn_node_stats(&g_node)->tx_frames_stale > 0u) {
                    stalls_that_discarded++;
                }
                pn_hal_sim_set_tx_limit(PN_HAL_SIM_NO_LIMIT);
                host_model_run(&host, 300u);

                cases++;
                if (!host.saw_stop && !host.lost) {
                    unseen++;
                }
                /* And the node does come back to "released". */
                PN_CHECK_EQ(pn_node_inputs(&g_node), 0u);
            }
        }
    }
    PN_CHECK_EQ(unseen, 0u);
    PN_CHECK_EQ(cases, 2100u);
    /* The scenario does exercise the freshness rule. */
    PN_CHECK(stalls_that_discarded > 500u);
}

/* ------------------------------------------------------------------------ */
/* HELLO never competes with STATUS and EVENT                                 */
/* ------------------------------------------------------------------------ */

static void test_hello_waits_for_an_idle_transmitter(void)
{
    const pn_frame_t *f;

    power_on_and_settle(); /* t = 100 */
    run_hosted(19u, (uint8_t)PN_HOST_SESSION_ACTIVE); /* t = 119 */
    ts_link_clear(&g_link);

    /* A port that takes 4 bytes per tick: the STATUS of t = 120 leaves in
     * the ticks at t = 120 .. 123. */
    pn_hal_sim_set_tx_limit(4u);
    run_silent(1u); /* t = 120 */
    PN_CHECK_EQ(g_node.tx_count, 12u);
    ts_host_hello_req(1u);
    run_silent(1u); /* t = 121: request received, answer deferred */
    PN_CHECK_EQ(g_node.hello_pending, 1u);
    PN_CHECK_EQ(g_node.tx_count, 8u);
    run_silent(2u); /* t = 123: STATUS completely sent */
    PN_CHECK_EQ(g_node.hello_pending, 1u);
    PN_CHECK_EQ(g_node.tx_count, 0u);
    PN_CHECK_EQ(g_link.log_count, 1u);
    run_silent(1u); /* t = 124: the transmitter was idle, HELLO is queued */
    PN_CHECK_EQ(g_node.hello_pending, 0u);
    PN_CHECK_EQ(g_node.tx_count, 12u);
    run_silent(3u); /* t = 127 */
    PN_CHECK_EQ(g_link.log_count, 2u);
    PN_CHECK_EQ(g_link.log[0].type, PN_FRAME_STATUS);
    PN_CHECK_EQ(g_link.log[1].type, PN_FRAME_HELLO);
    PN_CHECK_EQ(g_link.log[1].seq, (uint16_t)(g_link.log[0].seq + 1u));
    f = ts_last(&g_link, (uint8_t)PN_FRAME_HELLO);
    PN_CHECK(f != NULL);
    PN_CHECK_EQ(g_link.errors, 0u);
}

static void test_hello_req_flood_does_not_displace_state_frames(void)
{
    seq_watch_t watch;
    const pn_node_stats_t *st;
    const pn_frame_t *f;
    uint32_t rx_before;
    unsigned i;
    unsigned k;

    memset(&watch, 0, sizeof watch);
    pn_hal_sim_reset();
    /* 4 bytes per call: 4000 bytes/s, five times what STATUS needs and far
     * less than a HELLO per tick would need (16000 bytes/s). */
    pn_hal_sim_set_tx_limit(4u);
    ts_link_init(&g_link, seq_watch_frame, &watch);
    ts_boot(&g_node, &g_link);
    st = pn_node_stats(&g_node);
    run_hosted(100u, (uint8_t)PN_HOST_SESSION_ACTIVE); /* t = 100 */
    ts_link_clear(&g_link);
    rx_before = st->rx_frames;

    /* Eight HELLO_REQ per tick (all the receiver processes in one tick) for
     * one second, while the clutch is pressed and the stop loop opens. */
    for (i = 0u; i < 1000u; i++) {
        for (k = 0u; k < 8u; k++) {
            ts_host_hello_req((uint16_t)((i * 8u) + k));
        }
        if (i == 300u) {
            pn_hal_sim_set_clutch(true);
        }
        if (i == 600u) {
            pn_hal_sim_set_stop_loop_closed(false);
        }
        run_silent(1u);
    }
    /* t = 1100 */
    PN_CHECK_EQ(st->rx_frames - rx_before, 8000u);
    PN_CHECK_EQ(total_rejects(st), 0u);
    PN_CHECK_EQ(g_link.errors, 0u);
    PN_CHECK_EQ(st->tx_frames_dropped, 0u);
    PN_CHECK_EQ(st->tx_frames_stale, 0u);
    PN_CHECK_EQ(watch.gaps, 0u);

    /* Every STATUS of the second is there (t = 120 .. 1080 are 49 frames;
     * the one of t = 1100 may still be leaving). */
    PN_CHECK(ts_count(&g_link, (uint8_t)PN_FRAME_STATUS) >= 49u);
    /* At most one HELLO (16 bytes, 4 ticks) is ahead of a state frame. */
    PN_CHECK(watch.max_age_ms <= 8u);
    /* The answers were sent, but far fewer than the requests. */
    PN_CHECK(ts_count(&g_link, (uint8_t)PN_FRAME_HELLO) >= 100u);
    PN_CHECK(ts_count(&g_link, (uint8_t)PN_FRAME_HELLO) <= 250u);

    /* The safety-relevant events arrived on time. */
    f = ts_find_event(&g_link, (uint8_t)PN_EVENT_CLUTCH_DOWN);
    PN_CHECK(f != NULL);
    if (f != NULL) {
        PN_CHECK_EQ(f->payload.event.uptime_ms, 405u); /* samples 401 .. 405 */
    }
    f = ts_find_event(&g_link, (uint8_t)PN_EVENT_STOP_ASSERTED);
    PN_CHECK(f != NULL);
    if (f != NULL) {
        PN_CHECK_EQ(f->payload.event.uptime_ms, 701u); /* first open sample */
    }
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

static void test_watchdog_not_fed_when_status_is_old(void)
{
    uint32_t feeds;

    power_on();
    run_silent(1000u); /* t = 1000, STATUS just sent, the next one at t = 1020 */

    /* What the tick looks at is the age of the last STATUS. Make it 101 ms
     * old at the next tick, as if the frames of t = 920 .. 1000 had not been
     * generated: no feed until a STATUS is generated again. A watchdog fed
     * blindly on every tick would hide a node that stopped reporting. */
    g_node.last_status_ms = pn_hal_sim_time() - PN_WDT_MAX_STATUS_AGE_MS;
    feeds = pn_hal_sim_wdt_feed_count();
    run_silent(19u); /* t = 1019 */
    PN_CHECK_EQ(pn_hal_sim_wdt_feed_count() - feeds, 0u);
    run_silent(1u); /* t = 1020: STATUS */
    PN_CHECK_EQ(pn_hal_sim_wdt_feed_count() - feeds, 1u);

    /* Exactly the limit is still fed. */
    g_node.last_status_ms = pn_hal_sim_time() + 1u - PN_WDT_MAX_STATUS_AGE_MS;
    run_silent(1u); /* t = 1021: the last STATUS looks 100 ms old */
    PN_CHECK_EQ(pn_hal_sim_wdt_feed_count() - feeds, 2u);
    run_silent(1u); /* t = 1022: 101 ms */
    PN_CHECK_EQ(pn_hal_sim_wdt_feed_count() - feeds, 2u);
}

/* The schedule of STATUS repairs itself: a deadline that is not within the
 * next period (corrupted, or left behind by a clock that jumped) means that
 * STATUS is due now, once, and the cadence goes on from there. */
static void test_status_schedule_recovers_from_a_bad_deadline(void)
{
    /* Seen from the next tick (1 ms later): 21 ms ahead is the nearest
     * deadline that cannot be right; the last one is 255 ms in the past. */
    static const uint32_t offsets[] = {22u,          1000000u,    0x7FFFFFFFu, 0x80000000u,
                                       0x80000001u, 0xC0000000u, 0xFFFFFF00u};
    size_t k;

    for (k = 0u; k < (sizeof offsets / sizeof offsets[0]); k++) {
        const pn_frame_t *f;
        uint32_t feeds;
        size_t i;

        power_on();
        pn_hal_sim_wdt_set_timeout(250u);
        run_silent(1000u); /* t = 1000 */
        ts_link_clear(&g_link);
        feeds = pn_hal_sim_wdt_feed_count();

        g_node.next_status_ms = pn_hal_sim_time() + offsets[k];
        run_silent(1u); /* t = 1001 */
        PN_CHECK_EQ(ts_count(&g_link, (uint8_t)PN_FRAME_STATUS), 1u);
        run_silent(300u); /* t = 1301 */
        PN_CHECK_EQ(ts_count(&g_link, (uint8_t)PN_FRAME_STATUS), 16u);
        for (i = 0u; i < 16u; i++) {
            f = ts_nth(&g_link, (uint8_t)PN_FRAME_STATUS, i);
            PN_CHECK(f != NULL);
            if (f != NULL) {
                PN_CHECK_EQ(f->payload.status.uptime_ms, 1001u + (20u * (uint32_t)i));
            }
        }
        PN_CHECK_EQ(pn_hal_sim_wdt_feed_count() - feeds, 301u);
        PN_CHECK(!pn_hal_sim_wdt_expired());
    }
}

/* The answer to HELLO_REQ leaves after the STATUS of its tick, never before
 * it: identity does not delay state. */
static void test_hello_follows_the_status_of_its_tick(void)
{
    power_on_and_settle(); /* t = 100 */
    run_silent(19u);       /* t = 119 */
    PN_CHECK_EQ(g_link.log_count, 0u);
    ts_host_hello_req(7u);
    run_silent(1u); /* t = 120: a STATUS is due and a HELLO is owed */
    PN_CHECK_EQ(g_link.log_count, 2u);
    if (g_link.log_count == 2u) {
        PN_CHECK_EQ(g_link.log[0].type, PN_FRAME_STATUS);
        PN_CHECK_EQ(g_link.log[0].payload.status.uptime_ms, 120u);
        PN_CHECK_EQ(g_link.log[1].type, PN_FRAME_HELLO);
        PN_CHECK_EQ((uint16_t)(g_link.log[1].seq - g_link.log[0].seq), 1u);
    }
    PN_CHECK_EQ(g_link.errors, 0u);
}

/*
 * A stop that is pressed while the queue is full: its EVENT and the STATUS
 * of that moment are dropped, and the frames that are queued (none of them
 * carries the stop bit) must not count as its report when the port takes
 * them. The stop stays asserted until a later frame that carries it leaves.
 */
static void test_stop_pressed_with_a_full_queue_is_not_reported_by_older_frames(void)
{
    const pn_node_stats_t *st = pn_node_stats(&g_node);
    const pn_frame_t *f;
    size_t i;
    unsigned k;

    power_on_and_settle(); /* t = 100, stop released */
    pn_hal_sim_set_tx_limit(0u);
    /* Eight EVENT frames fill the queue to its last byte by t = 120. */
    for (k = 0u; k < 4u; k++) {
        pn_hal_sim_set_clutch((k % 2u) == 0u);
        pn_hal_sim_set_aux((k % 2u) == 0u);
        run_silent(5u); /* t = 105, 110, 115, 120 */
    }
    PN_CHECK_EQ(g_node.tx_count, PN_TX_QUEUE_SIZE);
    PN_CHECK_EQ(st->tx_frames_dropped, 1u); /* the STATUS of t = 120 */
    PN_CHECK_EQ(pn_node_inputs(&g_node), 0u);

    pn_hal_sim_set_stop_loop_closed(false);
    run_silent(1u); /* t = 121: stop asserted; its EVENT does not fit */
    pn_hal_sim_set_stop_loop_closed(true);
    PN_CHECK_EQ(pn_node_inputs(&g_node), PN_INPUT_STOP_ASSERTED);
    PN_CHECK_EQ(st->tx_frames_dropped, 2u);
    PN_CHECK(g_node.stop_unreported);
    PN_CHECK_EQ(g_node.stop_report_left, 0u);

    /* The port takes the eight queued frames in one tick and stalls again. */
    pn_hal_sim_set_tx_limit(PN_HAL_SIM_NO_LIMIT);
    run_silent(1u); /* t = 122 */
    pn_hal_sim_set_tx_limit(0u);
    PN_CHECK_EQ(g_node.tx_count, 0u);
    PN_CHECK_EQ(g_link.log_count, 8u);
    for (i = 0u; i < g_link.log_count; i++) {
        PN_CHECK_EQ(g_link.log[i].type, PN_FRAME_EVENT);
        PN_CHECK_EQ(g_link.log[i].payload.event.inputs & PN_INPUT_STOP_ASSERTED, 0u);
    }
    PN_CHECK(g_node.stop_unreported);

    /* 77 closed samples later nothing that carries the stop has left (the
     * STATUS of t = 140, 160 and 180 wait in the queue): still asserted. */
    run_silent(77u); /* t = 199 */
    PN_CHECK_EQ(pn_node_inputs(&g_node), PN_INPUT_STOP_ASSERTED);
    PN_CHECK(g_node.stop_unreported);
    PN_CHECK_EQ(g_link.log_count, 8u);
    run_silent(1u); /* t = 200: those three are stale; the STATUS of t = 200 waits */
    PN_CHECK_EQ(st->tx_frames_stale, 3u);

    pn_hal_sim_set_tx_limit(PN_HAL_SIM_NO_LIMIT);
    ts_link_clear(&g_link);
    run_silent(1u); /* t = 201: the STATUS of t = 200 leaves, with the stop bit */
    PN_CHECK(!g_node.stop_unreported);
    PN_CHECK_EQ(g_link.log_count, 1u);
    if (g_link.log_count == 1u) {
        PN_CHECK_EQ(g_link.log[0].type, PN_FRAME_STATUS);
        PN_CHECK_EQ(g_link.log[0].payload.status.uptime_ms, 200u);
        PN_CHECK_EQ(g_link.log[0].payload.status.inputs, PN_INPUT_STOP_ASSERTED);
    }
    run_silent(49u); /* t = 250 */
    PN_CHECK_EQ(pn_node_inputs(&g_node), PN_INPUT_STOP_ASSERTED);
    run_silent(1u); /* t = 251: 50th closed sample after the report */
    f = ts_find_event(&g_link, (uint8_t)PN_EVENT_STOP_RELEASED);
    PN_CHECK(f != NULL);
    if (f != NULL) {
        PN_CHECK_EQ(f->payload.event.uptime_ms, 251u);
    }
    PN_CHECK_EQ(g_link.errors, 0u);
}

/* ------------------------------------------------------------------------ */
/* Ports that misbehave                                                      */
/* ------------------------------------------------------------------------ */

/*
 * A port that reports more bytes than it was offered (write) or than it was
 * asked for (read) has a bug. The node must not turn it into bytes that were
 * never queued, into an index outside its buffers or into unbounded work.
 */
static void test_port_that_over_reports_is_not_trusted(void)
{
    const pn_node_stats_t *st = pn_node_stats(&g_node);
    uint8_t tx[64];
    uint32_t before;
    size_t n;
    unsigned i;

    /* Transmitter at start-up: the delimiter (1 byte offered) and the two
     * frames (32 offered) are each reported as taken plus 3. Exactly the 33
     * start-up bytes leave and nothing stays pending. */
    pn_hal_sim_reset();
    pn_hal_sim_set_identity(2u, 0x89ABCDEFu);
    pn_hal_sim_set_over_report(3u, 0u);
    pn_node_init(&g_node);
    n = pn_hal_sim_tx_take(tx, sizeof tx);
    PN_CHECK_EQ(n, 33u);
    if (n == 33u) {
        PN_CHECK_EQ(tx[0], PN_FRAME_DELIMITER);
        PN_CHECK_MEM_EQ(&tx[1], ref_boot_hello_wire, sizeof ref_boot_hello_wire);
        PN_CHECK_MEM_EQ(&tx[17], ref_boot_event_wire, sizeof ref_boot_event_wire);
    }
    PN_CHECK_EQ(g_node.tx_abort_left, 0u);
    PN_CHECK_EQ(g_node.tx_count, 0u);
    PN_CHECK_EQ(g_node.tx_head, 32u);
    PN_CHECK(!g_node.stop_unreported);

    /* Transmitter in normal running, across the end of the queue buffer
     * (it wraps after 8 frames): every frame arrives whole, in order. */
    ts_link_init(&g_link, NULL, NULL);
    run_silent(400u); /* t = 400: stop_released at 50, 20 STATUS */
    PN_CHECK_EQ(g_link.errors, 0u);
    PN_CHECK_EQ(ts_count(&g_link, (uint8_t)PN_FRAME_STATUS), 20u);
    PN_CHECK_EQ(ts_count_events(&g_link, (uint8_t)PN_EVENT_STOP_RELEASED), 1u);
    PN_CHECK_EQ(g_link.log_count, 21u);
    for (i = 0u; i < 21u; i++) {
        PN_CHECK_EQ(g_link.log[i].seq, 2u + i);
    }
    PN_CHECK_EQ(g_node.tx_count, 0u);
    PN_CHECK(g_node.tx_head < PN_TX_QUEUE_SIZE);
    PN_CHECK_EQ(st->tx_frames, 23u);
    PN_CHECK_EQ(st->tx_frames_dropped, 0u);
    PN_CHECK_EQ(st->tx_frames_stale, 0u);

    /* Receiver: 20 heartbeats pending; each read of 16 bytes is reported as
     * 19. One tick still takes exactly its 64 bytes (6 whole frames). */
    pn_hal_sim_set_over_report(0u, 3u);
    before = st->rx_frames;
    for (i = 0u; i < 20u; i++) {
        ts_host_heartbeat((uint16_t)i, (uint8_t)PN_HOST_IDLE);
    }
    PN_CHECK_EQ(pn_hal_sim_rx_pending(), 200u);
    run_silent(1u);
    PN_CHECK_EQ(pn_hal_sim_rx_pending(), 136u);
    PN_CHECK_EQ(st->rx_frames - before, 6u);
    run_silent(2u);
    PN_CHECK_EQ(pn_hal_sim_rx_pending(), 8u);
    PN_CHECK_EQ(st->rx_frames - before, 19u);
    PN_CHECK_EQ(total_rejects(st), 0u);

    /* Nothing pending but the port keeps saying that it copied bytes: the
     * tick ends after its 64 bytes (here: the 8 real ones, which complete
     * the last heartbeat, and filler), and the node goes on working. */
    run_silent(1u);
    PN_CHECK_EQ(pn_hal_sim_rx_pending(), 0u);
    PN_CHECK_EQ(st->rx_frames - before, 20u);
    PN_CHECK_EQ(total_rejects(st), 0u); /* the filler has no delimiter yet */
    pn_hal_sim_set_over_report(0u, 0u);
    /* The first delimiter closes the filler (one overflow reject); the
     * second heartbeat is accepted. */
    ts_host_heartbeat(100u, (uint8_t)PN_HOST_IDLE);
    ts_host_heartbeat(101u, (uint8_t)PN_HOST_IDLE);
    run_silent(1u);
    PN_CHECK_EQ(st->rx_rejects.length_errors, 1u);
    PN_CHECK_EQ(total_rejects(st), 1u);
    PN_CHECK_EQ(st->rx_frames - before, 21u);
    PN_CHECK_EQ(pn_node_flags(&g_node), 0u);
    PN_CHECK_EQ(g_link.errors, 0u);
}

/*
 * Contract 8.2 puts stop_released 50 ms after start-up. The node holds the
 * stop until the boot EVENT (or a STATUS) is with the port, so a port that
 * takes the 33 start-up bytes over several ticks delays the release by those
 * ticks, and never the other way round.
 */
static void test_boot_stop_release_follows_the_start_up_frames(void)
{
    static const struct {
        size_t bytes_per_write;
        uint32_t released_at_ms;
    } cases[] = {{PN_HAL_SIM_NO_LIMIT, 50u}, {33u, 50u}, {32u, 50u}, {16u, 51u},
                 {8u, 53u},                  {4u, 57u}};
    size_t c;

    for (c = 0u; c < (sizeof cases / sizeof cases[0]); c++) {
        const pn_frame_t *f;
        size_t i;
        bool stop_seen = false;

        pn_hal_sim_reset();
        pn_hal_sim_set_tx_limit(cases[c].bytes_per_write);
        ts_link_init(&g_link, NULL, NULL);
        ts_boot(&g_node, &g_link);
        run_silent(120u);
        f = ts_find_event(&g_link, (uint8_t)PN_EVENT_STOP_RELEASED);
        PN_CHECK(f != NULL);
        if (f != NULL) {
            PN_CHECK_EQ(f->payload.event.uptime_ms, cases[c].released_at_ms);
        }
        PN_CHECK_EQ(ts_count_events(&g_link, (uint8_t)PN_EVENT_STOP_RELEASED), 1u);
        /* The host had the stop bit before it was told of the release. */
        for (i = 0u; i < g_link.log_count; i++) {
            const pn_frame_t *g = &g_link.log[i];

            if ((g->type == PN_FRAME_EVENT) &&
                (g->payload.event.event_code == PN_EVENT_STOP_RELEASED)) {
                break;
            }
            if (((g->type == PN_FRAME_EVENT) &&
                 ((g->payload.event.inputs & PN_INPUT_STOP_ASSERTED) != 0u)) ||
                ((g->type == PN_FRAME_STATUS) &&
                 ((g->payload.status.inputs & PN_INPUT_STOP_ASSERTED) != 0u))) {
                stop_seen = true;
            }
        }
        PN_CHECK(stop_seen);
        PN_CHECK_EQ(g_link.errors, 0u);
        PN_CHECK_EQ(pn_node_stats(&g_node)->tx_frames_stale, 0u);
    }
}

int main(void)
{
    PN_RUN(test_boot_sequence_without_host);
    PN_RUN(test_boot_bytes_start_with_a_delimiter);
    PN_RUN(test_boot_hello_survives_a_frame_cut_by_the_reset);
    PN_RUN(test_boot_sequence_with_host);
    PN_RUN(test_boot_with_open_stop_loop_stays_stopped);
    PN_RUN(test_watchdog_reset_flag_comes_from_reset_cause);
    PN_RUN(test_clutch_events_on_the_fifth_sample);
    PN_RUN(test_aux_events_on_the_fifth_sample);
    PN_RUN(test_contact_bounce_produces_one_event);
    PN_RUN(test_stop_asserts_on_first_open_sample);
    PN_RUN(test_stop_releases_only_after_50_ms_closed);
    PN_RUN(test_events_in_one_tick_are_ordered_and_cumulative);
    PN_RUN(test_status_of_a_tick_follows_its_events);
    PN_RUN(test_blind_interval_returns_inputs_to_the_safe_side);
    PN_RUN(test_inputs_are_sampled_once_per_tick);
    PN_RUN(test_ticks_within_one_millisecond_are_not_samples);
    PN_RUN(test_inputs_left_untouched_by_the_port_read_as_safe);
    PN_RUN(test_hello_on_request);
    PN_RUN(test_hello_answers_owed_are_bounded);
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
    PN_RUN(test_stalled_transmitter_discards_stale_frames);
    PN_RUN(test_full_queue_drops_new_frames_whole);
    PN_RUN(test_stale_cut_frame_is_spoiled);
    PN_RUN(test_spoiling_survives_a_busy_port);
    PN_RUN(test_frames_queued_before_a_loop_stall_are_discarded);
    PN_RUN(test_queue_takes_a_frame_that_fits_exactly);
    PN_RUN(test_freshness_rule_across_the_clock_wrap);
    PN_RUN(test_stop_is_held_until_the_port_has_taken_it);
    PN_RUN(test_stop_report_needs_a_whole_frame);
    PN_RUN(test_boot_stop_is_held_until_the_port_takes_frames);
    PN_RUN(test_blind_interval_stop_is_held_until_reported);
    PN_RUN(test_no_stop_press_is_lost_to_a_transmitter_stall);
    PN_RUN(test_hello_waits_for_an_idle_transmitter);
    PN_RUN(test_hello_req_flood_does_not_displace_state_frames);
    PN_RUN(test_watchdog_policy_function);
    PN_RUN(test_watchdog_fed_once_per_progressing_tick);
    PN_RUN(test_watchdog_expires_when_the_loop_stops);
    PN_RUN(test_watchdog_not_fed_when_status_is_old);
    PN_RUN(test_status_schedule_recovers_from_a_bad_deadline);
    PN_RUN(test_hello_follows_the_status_of_its_tick);
    PN_RUN(test_stop_pressed_with_a_full_queue_is_not_reported_by_older_frames);
    PN_RUN(test_port_that_over_reports_is_not_trusted);
    PN_RUN(test_boot_stop_release_follows_the_start_up_frames);
    return pn_test_finish();
}
