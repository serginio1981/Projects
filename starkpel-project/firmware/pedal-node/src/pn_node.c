#include "pn_node.h"

#include <string.h>

/* Compile-time checks (C99 has no static assertion). */
typedef char pn_assert_tx_queue_holds_worst_case[(PN_TX_QUEUE_SIZE >=
                                                  (7u * PN_MAX_WIRE_FRAME_SIZE))
                                                     ? 1
                                                     : -1];
typedef char pn_assert_tx_index_fits_u16[(PN_TX_QUEUE_SIZE <= 65535u) ? 1 : -1];
/* The freshness limit must leave a port at least one STATUS period to take a
 * frame, and must stay below the 100 ms after which the host declares the
 * peripheral lost (contracts/specs/pedal-protocol.md, section 9.2). */
typedef char pn_assert_backlog_limit_is_sane[((PN_TX_MAX_BACKLOG_MS >= PN_STATUS_PERIOD_MS) &&
                                              (PN_TX_MAX_BACKLOG_MS < 100u))
                                                 ? 1
                                                 : -1];

typedef char pn_assert_hello_pending_fits_u8[(PN_HELLO_MAX_PENDING <= 255u) ? 1 : -1];

#define PN_RX_CHUNK_SIZE 16u

/* Appended to a frame that is complete on the wire except for its delimiter
 * when that frame must not be accepted any more (see node_tx_expire). */
#define PN_TX_SPOIL_BYTE 0xFFu

static void sat_add(uint32_t *counter, uint32_t n)
{
    if (n > (UINT32_MAX - *counter)) {
        *counter = UINT32_MAX;
    } else {
        *counter += n;
    }
}

/* ------------------------------------------------------------------------ */
/* Transmit queue                                                            */
/* ------------------------------------------------------------------------ */

static bool node_tx_idle(const pn_node_t *node)
{
    return (node->tx_count == 0u) && (node->tx_abort_left == 0u);
}

/*
 * Freshness rule (PN_TX_MAX_BACKLOG_MS): called at the start of a tick,
 * before anything is queued or handed to the port. If the queue has not been
 * empty for the limit, everything in it is discarded.
 *
 * A frame that is already partly on the wire cannot be taken back, so it is
 * spoiled instead:
 *   - if at least one of its encoded bytes is still unsent, a lone delimiter
 *     closes it early. What the receiver gets is a strict prefix of a valid
 *     frame: shorter than the size its frame type requires, so it is
 *     rejected whatever its CRC;
 *   - if only its delimiter is unsent, a 0xFF goes first. As a COBS code
 *     byte it announces 254 bytes that are not there, so the receiver
 *     rejects the frame as malformed COBS.
 */
static void node_tx_expire(pn_node_t *node, uint32_t now_ms)
{
    uint32_t frames = 0u;
    size_t i;

    if ((node->tx_count == 0u) ||
        ((uint32_t)(now_ms - node->tx_backlog_since_ms) < PN_TX_MAX_BACKLOG_MS)) {
        return;
    }

    if (node->tx_mid_frame && (node->tx_abort_left == 0u)) {
        /* The head of the queue is the unsent rest of the cut frame. */
        node->tx_abort_left =
            (node->tx_buf[node->tx_head] == PN_FRAME_DELIMITER) ? (uint8_t)2u : (uint8_t)1u;
    }
    /* Every queued frame, started or not, still has its delimiter here. */
    for (i = 0u; i < (size_t)node->tx_count; i++) {
        if (node->tx_buf[((size_t)node->tx_head + i) % PN_TX_QUEUE_SIZE] == PN_FRAME_DELIMITER) {
            frames++;
        }
    }
    sat_add(&node->stats.tx_frames_stale, frames);
    node->tx_head = 0u;
    node->tx_count = 0u;
    /* The frame that was going to report the stop, if any, went with them:
     * the stop stays unreported until a later frame is taken. */
    node->stop_report_left = 0u;
}

static void node_tx_flush(pn_node_t *node)
{
    static const uint8_t spoil_seq[2] = {PN_TX_SPOIL_BYTE, PN_FRAME_DELIMITER};
    unsigned pass;

    /* The rest of a spoiled frame goes before anything else. */
    if (node->tx_abort_left > 0u) {
        const size_t left = (node->tx_abort_left > 2u) ? 2u : (size_t)node->tx_abort_left;
        size_t accepted = pn_hal_serial_write(&spoil_seq[2u - left], left);

        if (accepted > left) {
            accepted = left; /* guard against a port that over-reports */
        }
        node->tx_abort_left = (uint8_t)(left - accepted);
        if (node->tx_abort_left > 0u) {
            return; /* transmitter busy: retry on the next tick */
        }
        node->tx_mid_frame = false;
    }

    /* At most two contiguous runs: up to the end of the buffer, then from
     * its start. */
    for (pass = 0u; (pass < 2u) && (node->tx_count > 0u); pass++) {
        size_t run = (size_t)PN_TX_QUEUE_SIZE - (size_t)node->tx_head;
        size_t accepted;

        if (run > (size_t)node->tx_count) {
            run = (size_t)node->tx_count;
        }
        accepted = pn_hal_serial_write(&node->tx_buf[node->tx_head], run);
        if (accepted > run) {
            accepted = run; /* guard against a port that over-reports */
        }
        if (accepted > 0u) {
            /* COBS guarantees that 0x00 only appears as the delimiter. */
            node->tx_mid_frame =
                node->tx_buf[(size_t)node->tx_head + accepted - 1u] != PN_FRAME_DELIMITER;
        }
        node->tx_head = (uint16_t)(((size_t)node->tx_head + accepted) % PN_TX_QUEUE_SIZE);
        node->tx_count = (uint16_t)((size_t)node->tx_count - accepted);
        if (node->stop_report_left > 0u) {
            if (accepted >= (size_t)node->stop_report_left) {
                /* A frame that carries the stop bit is with the port, whole. */
                node->stop_report_left = 0u;
                node->stop_unreported = false;
            } else {
                node->stop_report_left = (uint16_t)((size_t)node->stop_report_left - accepted);
            }
        }
        if (accepted < run) {
            break; /* transmitter busy: retry on the next tick */
        }
    }
}

/* Assigns the next seq, encodes the frame and queues it whole or not at all.
 * Returns true if it was queued. */
static bool node_emit(pn_node_t *node, pn_frame_t *frame, uint32_t now_ms)
{
    uint8_t wire[PN_MAX_WIRE_FRAME_SIZE];
    size_t wire_len;
    size_t free_bytes;
    size_t tail;
    size_t first;

    frame->seq = node->tx_seq;
    node->tx_seq = (uint16_t)(node->tx_seq + 1u);

    wire_len = pn_frame_encode_wire(frame, wire, sizeof wire);
    free_bytes = (size_t)PN_TX_QUEUE_SIZE - (size_t)node->tx_count;
    if ((wire_len == 0u) || (wire_len > free_bytes)) {
        /* The seq is consumed anyway, so the host sees the gap. */
        sat_add(&node->stats.tx_frames_dropped, 1u);
        return false;
    }

    if (node->tx_count == 0u) {
        node->tx_backlog_since_ms = now_ms;
    }
    tail = ((size_t)node->tx_head + (size_t)node->tx_count) % PN_TX_QUEUE_SIZE;
    first = (size_t)PN_TX_QUEUE_SIZE - tail;
    if (first > wire_len) {
        first = wire_len;
    }
    memcpy(&node->tx_buf[tail], wire, first);
    if (first < wire_len) {
        memcpy(&node->tx_buf[0], &wire[first], wire_len - first);
    }
    node->tx_count = (uint16_t)((size_t)node->tx_count + wire_len);
    sat_add(&node->stats.tx_frames, 1u);
    return true;
}

/* Called after a frame whose `inputs` field is the current one was queued:
 * if the stop is waiting to be reported and no queued frame is doing it yet,
 * this one will, once the port has taken it up to its delimiter. */
static void node_note_stop_carrier(pn_node_t *node)
{
    if (node->stop_unreported && (node->stop_report_left == 0u) &&
        ((node->inputs & PN_INPUT_STOP_ASSERTED) != 0u)) {
        node->stop_report_left = node->tx_count;
    }
}

static void node_emit_hello(pn_node_t *node, uint32_t now_ms)
{
    pn_frame_t f;

    memset(&f, 0, sizeof f);
    f.type = (uint8_t)PN_FRAME_HELLO;
    f.payload.hello.fw_major = (uint8_t)PN_FW_VERSION_MAJOR;
    f.payload.hello.fw_minor = (uint8_t)PN_FW_VERSION_MINOR;
    f.payload.hello.fw_patch = (uint8_t)PN_FW_VERSION_PATCH;
    f.payload.hello.hw_rev = node->identity.hw_rev;
    f.payload.hello.device_serial = node->identity.device_serial;
    (void)node_emit(node, &f, now_ms);
}

static void node_emit_event(pn_node_t *node, uint32_t now_ms, uint8_t event_code)
{
    pn_frame_t f;

    memset(&f, 0, sizeof f);
    f.type = (uint8_t)PN_FRAME_EVENT;
    f.payload.event.uptime_ms = now_ms;
    f.payload.event.event_code = event_code;
    f.payload.event.inputs = node->inputs;
    f.payload.event.flags = node->flags;
    if (node_emit(node, &f, now_ms)) {
        node_note_stop_carrier(node);
    }
}

static void node_emit_status(pn_node_t *node, uint32_t now_ms)
{
    pn_frame_t f;

    memset(&f, 0, sizeof f);
    f.type = (uint8_t)PN_FRAME_STATUS;
    f.payload.status.uptime_ms = now_ms;
    f.payload.status.inputs = node->inputs;
    f.payload.status.flags = node->flags;
    f.payload.status.led_state = node->led_state;
    if (node_emit(node, &f, now_ms)) {
        node_note_stop_carrier(node);
    }
}

/* ------------------------------------------------------------------------ */
/* Inputs                                                                    */
/* ------------------------------------------------------------------------ */

static void node_set_input(pn_node_t *node, uint8_t mask, bool on)
{
    if (on) {
        node->inputs = (uint8_t)(node->inputs | mask);
    } else {
        node->inputs = (uint8_t)(node->inputs & (uint8_t)~mask);
    }
}

/* The stop goes from released to asserted: from now on it cannot be released
 * until a frame that says so has been taken by the port. */
static void node_assert_stop(pn_node_t *node)
{
    node_set_input(node, (uint8_t)PN_INPUT_STOP_ASSERTED, true);
    node->stop_unreported = true;
    node->stop_report_left = 0u;
}

static void node_init_debouncers(pn_node_t *node)
{
    /* Every input starts on its safe side and must earn its way out. */
    pn_debounce_init(&node->stop, true, (uint16_t)PN_STOP_ASSERT_SAMPLES,
                     (uint16_t)PN_STOP_RELEASE_SAMPLES);
    pn_debounce_init(&node->clutch, false, (uint16_t)PN_SWITCH_DEBOUNCE_SAMPLES,
                     (uint16_t)PN_SWITCH_DEBOUNCE_SAMPLES);
    pn_debounce_init(&node->aux, false, (uint16_t)PN_SWITCH_DEBOUNCE_SAMPLES,
                     (uint16_t)PN_SWITCH_DEBOUNCE_SAMPLES);
}

/*
 * The loop was blind for longer than PN_MAX_SAMPLE_GAP_MS: what the node
 * knew about the inputs is no longer current, and it is not reported as if
 * it were. Same state as after a reset, with an EVENT for each input that
 * changes (stop first).
 */
static void node_distrust_inputs(pn_node_t *node, uint32_t now_ms)
{
    sat_add(&node->stats.sample_gaps, 1u);
    node_init_debouncers(node);

    if ((node->inputs & PN_INPUT_STOP_ASSERTED) == 0u) {
        node_assert_stop(node);
        node_emit_event(node, now_ms, (uint8_t)PN_EVENT_STOP_ASSERTED);
    }
    if ((node->inputs & PN_INPUT_CLUTCH_PRESSED) != 0u) {
        node_set_input(node, (uint8_t)PN_INPUT_CLUTCH_PRESSED, false);
        node_emit_event(node, now_ms, (uint8_t)PN_EVENT_CLUTCH_UP);
    }
    if ((node->inputs & PN_INPUT_AUX_PRESSED) != 0u) {
        node_set_input(node, (uint8_t)PN_INPUT_AUX_PRESSED, false);
        node_emit_event(node, now_ms, (uint8_t)PN_EVENT_AUX_UP);
    }
}

static void node_sample_inputs(pn_node_t *node, uint32_t now_ms)
{
    const uint32_t since_last_ms = (uint32_t)(now_ms - node->last_tick_ms);
    /* The filters count milliseconds of the clock: a tick in the same
     * millisecond as the previous one is not a new sample, so a loop that
     * runs faster than the clock cannot shorten them. */
    const bool new_sample = (since_last_ms != 0u);
    pn_hal_inputs_t in;
    bool stop_open;

    /* Safe values in case the port leaves a field untouched. */
    in.clutch_pressed = false;
    in.aux_pressed = false;
    in.stop_loop_closed = false;
    pn_hal_read_inputs(&in);

    if (since_last_ms > PN_MAX_SAMPLE_GAP_MS) {
        node_distrust_inputs(node, now_ms);
    }
    node->last_tick_ms = now_ms;

    /* Fail-safe: an open stop loop means "stop asserted". While the stop has
     * not been reported, a closed loop does not count towards its release
     * either: the sample is taken as open. */
    stop_open = !in.stop_loop_closed || node->stop_unreported;

    /* The stop input is handled first so that its EVENT leaves before any
     * other. An open sample is taken at once even without a new millisecond
     * (it can only assert the stop or restart the count of its release). */
    if ((new_sample || stop_open) && pn_debounce_sample(&node->stop, stop_open)) {
        const bool asserted = pn_debounce_state(&node->stop);

        if (asserted) {
            node_assert_stop(node);
        } else {
            node_set_input(node, (uint8_t)PN_INPUT_STOP_ASSERTED, false);
        }
        node_emit_event(node, now_ms,
                        asserted ? (uint8_t)PN_EVENT_STOP_ASSERTED
                                 : (uint8_t)PN_EVENT_STOP_RELEASED);
    }
    if (!new_sample) {
        return;
    }
    if (pn_debounce_sample(&node->clutch, in.clutch_pressed)) {
        const bool pressed = pn_debounce_state(&node->clutch);

        node_set_input(node, (uint8_t)PN_INPUT_CLUTCH_PRESSED, pressed);
        node_emit_event(node, now_ms,
                        pressed ? (uint8_t)PN_EVENT_CLUTCH_DOWN : (uint8_t)PN_EVENT_CLUTCH_UP);
    }
    if (pn_debounce_sample(&node->aux, in.aux_pressed)) {
        const bool pressed = pn_debounce_state(&node->aux);

        node_set_input(node, (uint8_t)PN_INPUT_AUX_PRESSED, pressed);
        node_emit_event(node, now_ms,
                        pressed ? (uint8_t)PN_EVENT_AUX_DOWN : (uint8_t)PN_EVENT_AUX_UP);
    }
}

/* ------------------------------------------------------------------------ */
/* Reception                                                                 */
/* ------------------------------------------------------------------------ */

static void node_handle_frame(pn_node_t *node, const pn_frame_t *frame, uint32_t now_ms)
{
    /* The receiver only lets through the two host -> node frame types, with
     * every field already validated. */
    sat_add(&node->stats.rx_frames, 1u);
    if (frame->type == PN_FRAME_HOST_HEARTBEAT) {
        node->host_ref_ms = now_ms;
        node->flags = (uint8_t)(node->flags & (uint8_t)~PN_FLAG_HOST_TIMEOUT);
        node->host_state = frame->payload.host_heartbeat.host_state;
    } else { /* PN_FRAME_HELLO_REQ */
        /* One HELLO per valid request; beyond the bound, the answers that
         * are already owed cover the request. */
        if (node->hello_pending < PN_HELLO_MAX_PENDING) {
            node->hello_pending++;
        }
    }
}

static void node_rx_byte_at(pn_node_t *node, uint8_t byte, uint32_t now_ms)
{
    pn_frame_t frame;
    pn_reject_t reason = PN_REJECT_NONE;

    switch (pn_rx_push(&node->rx, byte, &frame, &reason)) {
    case PN_RX_FRAME:
        node_handle_frame(node, &frame, now_ms);
        break;
    case PN_RX_REJECT:
        pn_reject_count(&node->stats.rx_rejects, reason);
        break;
    default: /* PN_RX_NONE */
        break;
    }
}

static void node_poll_rx(pn_node_t *node, uint32_t now_ms)
{
    uint8_t chunk[PN_RX_CHUNK_SIZE];
    size_t budget = PN_RX_MAX_BYTES_PER_TICK;

    while (budget > 0u) {
        size_t want = (budget < sizeof chunk) ? budget : sizeof chunk;
        size_t got = pn_hal_serial_read(chunk, want);
        size_t i;

        if (got > want) {
            got = want; /* guard against a port that over-reports */
        }
        for (i = 0u; i < got; i++) {
            node_rx_byte_at(node, chunk[i], now_ms);
        }
        budget -= got;
        if (got < want) {
            break; /* nothing else pending */
        }
    }
}

/* ------------------------------------------------------------------------ */
/* Link supervision and LED                                                  */
/* ------------------------------------------------------------------------ */

static void node_update_host_timeout(pn_node_t *node, uint32_t now_ms)
{
    /* The difference is the real elapsed time modulo 2^32, whatever the
     * values of the counter. And host_timeout is latched: once set, only a
     * valid heartbeat clears it, so a silence longer than a whole turn of
     * the counter cannot clear it by accident. */
    if (((node->flags & PN_FLAG_HOST_TIMEOUT) == 0u) &&
        ((uint32_t)(now_ms - node->host_ref_ms) >= PN_HOST_TIMEOUT_MS)) {
        node->flags = (uint8_t)(node->flags | PN_FLAG_HOST_TIMEOUT);
        node->host_state = (uint8_t)PN_HOST_IDLE; /* the last report is stale */
    }
}

static uint8_t node_compute_led(const pn_node_t *node)
{
    if (((node->inputs & PN_INPUT_STOP_ASSERTED) != 0u) ||
        ((node->flags & PN_FLAG_HOST_TIMEOUT) != 0u) || (node->host_state == PN_HOST_FAULT)) {
        return (uint8_t)PN_LED_STOPPED_OR_FAULT;
    }
    if (node->host_state == PN_HOST_IDLE) {
        return (uint8_t)PN_LED_OFF; /* no session */
    }
    if (((node->inputs & PN_INPUT_CLUTCH_PRESSED) != 0u) &&
        (node->host_state == PN_HOST_SESSION_ACTIVE)) {
        return (uint8_t)PN_LED_ENGAGED;
    }
    return (uint8_t)PN_LED_IDLE;
}

static void node_update_led(pn_node_t *node)
{
    const uint8_t led = node_compute_led(node);

    if (led != node->led_state) {
        node->led_state = led;
        pn_hal_set_led(led);
    }
}

/* ------------------------------------------------------------------------ */
/* Periodic frames                                                           */
/* ------------------------------------------------------------------------ */

/* True while the scheduled instant lies ahead of `now`, at most one period
 * away. Everything else (the instant itself, any time after it, or a clock
 * that jumped so that the instant is further than one period ahead, modulo
 * 2^32) means that STATUS is due. */
static bool status_not_due_yet(uint32_t now_ms, uint32_t next_status_ms)
{
    const uint32_t wait_ms = (uint32_t)(next_status_ms - now_ms);

    return (wait_ms >= 1u) && (wait_ms <= PN_STATUS_PERIOD_MS);
}

static void node_emit_periodic(pn_node_t *node, uint32_t now_ms, bool tx_was_idle)
{
    if (!status_not_due_yet(now_ms, node->next_status_ms)) {
        node_emit_status(node, now_ms);
        node->last_status_ms = now_ms;
        /* Keep the cadence (no drift when a tick is late by less than a
         * period); if that does not give an instant within the next period,
         * a whole period or more was missed or the clock jumped: start again
         * from now instead of sending a burst or waiting for a far instant. */
        node->next_status_ms += PN_STATUS_PERIOD_MS;
        if (!status_not_due_yet(now_ms, node->next_status_ms)) {
            node->next_status_ms = now_ms + PN_STATUS_PERIOD_MS;
        }
    }

    /* After STATUS, one per tick, and only when the port had taken everything
     * of earlier ticks: identity never competes with state for the line. */
    if ((node->hello_pending > 0u) && tx_was_idle) {
        node->hello_pending--;
        node_emit_hello(node, now_ms);
    }
}

/* ------------------------------------------------------------------------ */
/* Public API                                                                */
/* ------------------------------------------------------------------------ */

bool pn_node_loop_progressed(uint8_t stages_done, bool fed_before, uint32_t now_ms,
                             uint32_t last_feed_ms, uint32_t last_status_ms)
{
    if (stages_done != PN_NODE_STAGE_ALL) {
        return false;
    }
    if (fed_before && (now_ms == last_feed_ms)) {
        return false;
    }
    if ((uint32_t)(now_ms - last_status_ms) > PN_WDT_MAX_STATUS_AGE_MS) {
        return false;
    }
    return true;
}

void pn_node_init(pn_node_t *node)
{
    uint32_t now_ms;

    memset(node, 0, sizeof *node);
    now_ms = pn_hal_millis();

    pn_hal_get_identity(&node->identity);
    /* No host has been heard yet: host_timeout until the first heartbeat. */
    node->flags = (uint8_t)PN_FLAG_HOST_TIMEOUT;
    if (pn_hal_reset_cause() == PN_RESET_WATCHDOG) {
        node->flags = (uint8_t)(node->flags | PN_FLAG_WATCHDOG_RESET);
    }

    node_init_debouncers(node);
    node->inputs = (uint8_t)PN_INPUT_STOP_ASSERTED;
    node->stop_unreported = true; /* until the port takes the boot EVENT or a STATUS */
    node->last_tick_ms = now_ms;

    node->host_state = (uint8_t)PN_HOST_IDLE;
    node->host_ref_ms = now_ms;
    node->next_status_ms = now_ms + PN_STATUS_PERIOD_MS;
    node->last_status_ms = now_ms;

    pn_rx_init(&node->rx, PN_RECEIVER_NODE);

    node->led_state = node_compute_led(node);
    pn_hal_set_led(node->led_state);

    /* A reset may have cut a frame in the middle. One delimiter goes out
     * before anything else (same path as the end of a spoiled frame), so
     * that HELLO is never glued to what was left on the wire; a receiver
     * that had nothing pending ignores it as an empty frame. */
    node->tx_abort_left = 1u;

    node_emit_hello(node, now_ms);
    node_emit_event(node, now_ms, (uint8_t)PN_EVENT_BOOT);
    node_tx_flush(node);
}

void pn_node_rx_byte(pn_node_t *node, uint8_t byte)
{
    node_rx_byte_at(node, byte, pn_hal_millis());
}

void pn_node_tick(pn_node_t *node)
{
    /* The clock is read once: every decision of this tick uses the same
     * instant, even if the millisecond counter advances meanwhile. */
    const uint32_t now_ms = pn_hal_millis();
    uint8_t stages = 0u;
    bool tx_was_idle;

    /* Stale frames go before anything of this tick is queued behind them. */
    node_tx_expire(node, now_ms);
    tx_was_idle = node_tx_idle(node);

    /* State first (host frames, host_timeout, inputs, LED), frames after, so
     * that every frame of this tick describes the same instant. */
    node_poll_rx(node, now_ms);
    stages = (uint8_t)(stages | PN_NODE_STAGE_RX);

    node_update_host_timeout(node, now_ms);
    node_sample_inputs(node, now_ms);
    stages = (uint8_t)(stages | PN_NODE_STAGE_INPUTS);

    node_update_led(node);
    stages = (uint8_t)(stages | PN_NODE_STAGE_LINK);

    node_emit_periodic(node, now_ms, tx_was_idle);
    node_tx_flush(node);
    stages = (uint8_t)(stages | PN_NODE_STAGE_TX);

    if (pn_node_loop_progressed(stages, node->wdt_fed_once, now_ms, node->wdt_last_feed_ms,
                                node->last_status_ms)) {
        pn_hal_watchdog_feed();
        node->wdt_fed_once = true;
        node->wdt_last_feed_ms = now_ms;
    }
}

uint8_t pn_node_inputs(const pn_node_t *node)
{
    return node->inputs;
}

uint8_t pn_node_flags(const pn_node_t *node)
{
    return node->flags;
}

uint8_t pn_node_led_state(const pn_node_t *node)
{
    return node->led_state;
}

const pn_node_stats_t *pn_node_stats(const pn_node_t *node)
{
    return &node->stats;
}
