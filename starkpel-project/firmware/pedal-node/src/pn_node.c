#include "pn_node.h"

#include <string.h>

/* Compile-time checks (C99 has no static assertion). */
typedef char pn_assert_tx_queue_holds_worst_case[(PN_TX_QUEUE_SIZE >=
                                                  (7u * PN_MAX_WIRE_FRAME_SIZE))
                                                     ? 1
                                                     : -1];
typedef char pn_assert_tx_index_fits_u16[(PN_TX_QUEUE_SIZE <= 65535u) ? 1 : -1];

/* Unsigned time differences below this value mean "now is at or after t". */
#define PN_TIME_HALF_RANGE 0x80000000u

#define PN_RX_CHUNK_SIZE 16u

static void sat_inc(uint32_t *counter)
{
    if (*counter != UINT32_MAX) {
        (*counter)++;
    }
}

static bool time_reached(uint32_t now_ms, uint32_t deadline_ms)
{
    return (uint32_t)(now_ms - deadline_ms) < PN_TIME_HALF_RANGE;
}

/* ------------------------------------------------------------------------ */
/* Transmit queue                                                            */
/* ------------------------------------------------------------------------ */

static void node_tx_flush(pn_node_t *node)
{
    unsigned pass;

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
        node->tx_head = (uint16_t)(((size_t)node->tx_head + accepted) % PN_TX_QUEUE_SIZE);
        node->tx_count = (uint16_t)((size_t)node->tx_count - accepted);
        if (accepted < run) {
            break; /* transmitter busy: retry on the next tick */
        }
    }
}

/* Assigns the next seq, encodes the frame and queues it whole or not at all. */
static void node_emit(pn_node_t *node, pn_frame_t *frame)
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
        sat_inc(&node->stats.tx_frames_dropped);
        return;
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
    sat_inc(&node->stats.tx_frames);
}

static void node_emit_hello(pn_node_t *node)
{
    pn_frame_t f;

    memset(&f, 0, sizeof f);
    f.type = (uint8_t)PN_FRAME_HELLO;
    f.payload.hello.fw_major = (uint8_t)PN_FW_VERSION_MAJOR;
    f.payload.hello.fw_minor = (uint8_t)PN_FW_VERSION_MINOR;
    f.payload.hello.fw_patch = (uint8_t)PN_FW_VERSION_PATCH;
    f.payload.hello.hw_rev = node->identity.hw_rev;
    f.payload.hello.device_serial = node->identity.device_serial;
    node_emit(node, &f);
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
    node_emit(node, &f);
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
    node_emit(node, &f);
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

static void node_sample_inputs(pn_node_t *node, uint32_t now_ms)
{
    pn_hal_inputs_t in;

    /* Safe values in case the port leaves a field untouched. */
    in.clutch_pressed = false;
    in.aux_pressed = false;
    in.stop_loop_closed = false;
    pn_hal_read_inputs(&in);

    /* Fail-safe: an open stop loop means "stop asserted". The stop input is
     * handled first so that its EVENT leaves before any other. */
    if (pn_debounce_sample(&node->stop, !in.stop_loop_closed)) {
        const bool asserted = pn_debounce_state(&node->stop);

        node_set_input(node, (uint8_t)PN_INPUT_STOP_ASSERTED, asserted);
        node_emit_event(node, now_ms,
                        asserted ? (uint8_t)PN_EVENT_STOP_ASSERTED
                                 : (uint8_t)PN_EVENT_STOP_RELEASED);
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
    switch (frame->type) {
    case PN_FRAME_HOST_HEARTBEAT:
        sat_inc(&node->stats.rx_frames_ok);
        node->host_ref_ms = now_ms;
        node->flags = (uint8_t)(node->flags & (uint8_t)~PN_FLAG_HOST_TIMEOUT);
        node->host_state = frame->payload.host_heartbeat.host_state;
        if (node->host_state > PN_HOST_FAULT) {
            sat_inc(&node->stats.rx_host_state_unknown);
        }
        break;
    case PN_FRAME_HELLO_REQ:
        sat_inc(&node->stats.rx_frames_ok);
        node->hello_pending = true;
        break;
    default:
        /* A well-formed node -> host frame: not addressed to the node. */
        sat_inc(&node->stats.rx_err_type);
        break;
    }
}

static void node_rx_byte_at(pn_node_t *node, uint8_t byte, uint32_t now_ms)
{
    pn_frame_t frame;

    switch (pn_rx_push(&node->rx, byte, &frame)) {
    case PN_RX_NONE:
        break;
    case PN_RX_FRAME:
        node_handle_frame(node, &frame, now_ms);
        break;
    case PN_RX_ERR_COBS:
        sat_inc(&node->stats.rx_err_cobs);
        break;
    case PN_RX_ERR_CRC:
        sat_inc(&node->stats.rx_err_crc);
        break;
    case PN_RX_ERR_VERSION:
        sat_inc(&node->stats.rx_err_version);
        break;
    case PN_RX_ERR_TYPE:
        sat_inc(&node->stats.rx_err_type);
        break;
    default: /* PN_RX_ERR_SIZE */
        sat_inc(&node->stats.rx_err_size);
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

static uint8_t node_compute_led(const pn_node_t *node)
{
    if (((node->inputs & PN_INPUT_STOP_ASSERTED) != 0u) ||
        ((node->flags & PN_FLAG_HOST_TIMEOUT) != 0u) || (node->host_state == PN_HOST_FAULT)) {
        return (uint8_t)PN_LED_STOPPED_OR_FAULT;
    }
    if (((node->inputs & PN_INPUT_CLUTCH_PRESSED) != 0u) &&
        (node->host_state == PN_HOST_SESSION_ACTIVE)) {
        return (uint8_t)PN_LED_ENGAGED;
    }
    return (uint8_t)PN_LED_IDLE;
}

static void node_update_link(pn_node_t *node, uint32_t now_ms)
{
    uint8_t led;

    /* host_timeout is latched: once set, only a valid heartbeat clears it.
     * It is therefore immune to the wrap of the millisecond counter. */
    if (((node->flags & PN_FLAG_HOST_TIMEOUT) == 0u) &&
        time_reached(now_ms, node->host_ref_ms + PN_HOST_TIMEOUT_MS)) {
        node->flags = (uint8_t)(node->flags | PN_FLAG_HOST_TIMEOUT);
        node->host_state = (uint8_t)PN_HOST_IDLE; /* the last report is stale */
    }

    led = node_compute_led(node);
    if (led != node->led_state) {
        node->led_state = led;
        pn_hal_set_led(led);
    }
}

/* ------------------------------------------------------------------------ */
/* Periodic frames                                                           */
/* ------------------------------------------------------------------------ */

static void node_emit_periodic(pn_node_t *node, uint32_t now_ms)
{
    if (node->hello_pending) {
        node->hello_pending = false;
        node_emit_hello(node);
    }

    if (time_reached(now_ms, node->next_status_ms)) {
        node_emit_status(node, now_ms);
        node->last_status_ms = now_ms;
        node->next_status_ms += PN_STATUS_PERIOD_MS;
        if (time_reached(now_ms, node->next_status_ms)) {
            /* A whole period or more behind: skip the missed frames instead
             * of sending a burst. */
            node->next_status_ms = now_ms + PN_STATUS_PERIOD_MS;
        }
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
    if (pn_hal_reset_cause() == PN_RESET_WATCHDOG) {
        node->flags = (uint8_t)PN_FLAG_WATCHDOG_RESET;
    }

    /* Every input starts on its safe side and must earn its way out. */
    pn_debounce_init(&node->stop, true, (uint16_t)PN_STOP_ASSERT_HOLD_TICKS,
                     (uint16_t)PN_STOP_RELEASE_HOLD_TICKS);
    pn_debounce_init(&node->clutch, false, (uint16_t)PN_SWITCH_HOLD_TICKS,
                     (uint16_t)PN_SWITCH_HOLD_TICKS);
    pn_debounce_init(&node->aux, false, (uint16_t)PN_SWITCH_HOLD_TICKS,
                     (uint16_t)PN_SWITCH_HOLD_TICKS);
    node->inputs = (uint8_t)PN_INPUT_STOP_ASSERTED;

    node->host_state = (uint8_t)PN_HOST_IDLE;
    node->host_ref_ms = now_ms;
    node->next_status_ms = now_ms + PN_STATUS_PERIOD_MS;
    node->last_status_ms = now_ms;

    pn_rx_init(&node->rx);

    node->led_state = node_compute_led(node);
    pn_hal_set_led(node->led_state);

    node_emit_hello(node);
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

    node_sample_inputs(node, now_ms);
    stages = (uint8_t)(stages | PN_NODE_STAGE_INPUTS);

    node_poll_rx(node, now_ms);
    stages = (uint8_t)(stages | PN_NODE_STAGE_RX);

    node_update_link(node, now_ms);
    stages = (uint8_t)(stages | PN_NODE_STAGE_LINK);

    node_emit_periodic(node, now_ms);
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
