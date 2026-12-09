#ifndef PN_NODE_H
#define PN_NODE_H

/*
 * Peripheral node: clutch pedal, normally-closed stop button, auxiliary
 * pedal and status LED.
 *
 * Usage (single cooperative loop, no interrupts required by this module):
 *
 *     static pn_node_t node;
 *     pn_node_init(&node);            // once, after the port set up the board
 *     for (;;) {
 *         wait_until_next_millisecond();
 *         pn_node_tick(&node);        // every 1 ms
 *     }
 *
 * The module owns no global state; everything lives in pn_node_t, which the
 * caller allocates (statically, on a real board). No dynamic memory, no
 * recursion, no floating point.
 */

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#include "pn_debounce.h"
#include "pn_hal.h"
#include "pn_protocol.h"

/* Firmware version reported in HELLO. */
#define PN_FW_VERSION_MAJOR 0u
#define PN_FW_VERSION_MINOR 1u
#define PN_FW_VERSION_PATCH 0u

/* pn_node_tick must be called with this period. */
#define PN_TICK_PERIOD_MS 1u

/* Debounce holds, in ticks (see pn_debounce.h for the exact definition). */
#define PN_SWITCH_HOLD_TICKS 5u        /* clutch and aux, both directions */
#define PN_STOP_ASSERT_HOLD_TICKS 0u   /* stop asserts on the first open sample */
#define PN_STOP_RELEASE_HOLD_TICKS 50u /* stop releases after 50 ms closed */

/*
 * Transmit queue, in bytes. Worst case queued in one tick: three EVENT
 * frames, one HELLO and one STATUS, plus the HELLO and the boot EVENT of
 * pn_node_init if the port has not drained them yet.
 */
#define PN_TX_QUEUE_SIZE 128u

/* Upper bound of received bytes processed per tick (bounds the tick time). */
#define PN_RX_MAX_BYTES_PER_TICK 64u

/*
 * The watchdog is not fed if the last STATUS frame was generated longer ago
 * than this (five STATUS periods).
 */
#define PN_WDT_MAX_STATUS_AGE_MS 100u

/* Stages of one tick; all of them must complete before the watchdog is fed. */
#define PN_NODE_STAGE_INPUTS 0x01u
#define PN_NODE_STAGE_RX 0x02u
#define PN_NODE_STAGE_LINK 0x04u
#define PN_NODE_STAGE_TX 0x08u
#define PN_NODE_STAGE_ALL 0x0Fu

/*
 * Counters. They saturate at UINT32_MAX. Protocol v1 has no frame that
 * carries them; they are available to the port (debug output) and to tests.
 */
typedef struct {
    uint32_t rx_frames;              /* accepted HOST_HEARTBEAT and HELLO_REQ frames */
    pn_reject_counters_t rx_rejects; /* discarded frames, by cause */
    uint32_t tx_frames;              /* frames placed in the transmit queue */
    uint32_t tx_frames_dropped;      /* frames dropped because the queue was full */
} pn_node_stats_t;

typedef struct {
    /* Inputs. */
    pn_debounce_t stop;
    pn_debounce_t clutch;
    pn_debounce_t aux;
    uint8_t inputs; /* PN_INPUT_* bits, debounced */

    /* Link state. */
    uint8_t flags;      /* PN_FLAG_* bits */
    uint8_t led_state;  /* PN_LED_* */
    uint8_t host_state; /* last host_state received; PN_HOST_IDLE while host_timeout */
    bool hello_pending;
    uint32_t host_ref_ms; /* time of the last valid heartbeat */

    /* Schedule. */
    uint32_t next_status_ms;
    uint32_t last_status_ms;

    /* Watchdog supervision. */
    bool wdt_fed_once;
    uint32_t wdt_last_feed_ms;

    /* Serial. */
    pn_rx_t rx;
    uint16_t tx_seq;
    uint16_t tx_head;  /* index of the oldest queued byte */
    uint16_t tx_count; /* queued bytes */
    uint8_t tx_buf[PN_TX_QUEUE_SIZE];

    pn_hal_identity_t identity;
    pn_node_stats_t stats;
} pn_node_t;

/*
 * Initializes the node and sends HELLO followed by the boot EVENT.
 *
 * Initial state (safe side):
 *   - stop asserted, clutch released, aux released. With a healthy closed
 *     stop loop the node therefore reports stop_asserted for the first
 *     PN_STOP_RELEASE_HOLD_TICKS ms after reset and then sends a
 *     stop_released EVENT;
 *   - host_timeout set, until the first valid HOST_HEARTBEAT arrives;
 *   - LED in PN_LED_STOPPED_OR_FAULT.
 *
 * Does not feed the watchdog.
 */
void pn_node_init(pn_node_t *node);

/*
 * One iteration of the cooperative loop. Call every PN_TICK_PERIOD_MS.
 *
 * In order: samples and debounces the inputs (sending an EVENT for each
 * change, in the order stop, clutch, aux); processes up to
 * PN_RX_MAX_BYTES_PER_TICK received bytes from pn_hal_serial_read; updates
 * host_timeout and the LED; sends HELLO if requested and STATUS if due;
 * hands queued bytes to pn_hal_serial_write; feeds the watchdog if
 * pn_node_loop_progressed() says so.
 *
 * LED: PN_LED_STOPPED_OR_FAULT while the stop is asserted, host_timeout is
 * set or the host reports a fault; otherwise PN_LED_OFF while the host
 * reports idle (no session), PN_LED_ENGAGED while the clutch is pressed and
 * the host reports an active session, and PN_LED_IDLE in any other case.
 *
 * Execution time is bounded: every loop inside has a fixed upper bound.
 */
void pn_node_tick(pn_node_t *node);

/*
 * Feeds one received byte directly. For ports whose serial driver pushes
 * bytes instead of being polled through pn_hal_serial_read. Must be called
 * from the same context as pn_node_tick (not from an interrupt handler).
 * Does not feed the watchdog.
 */
void pn_node_rx_byte(pn_node_t *node, uint8_t byte);

uint8_t pn_node_inputs(const pn_node_t *node);
uint8_t pn_node_flags(const pn_node_t *node);
uint8_t pn_node_led_state(const pn_node_t *node);
const pn_node_stats_t *pn_node_stats(const pn_node_t *node);

/*
 * Watchdog policy, exposed as a pure function so that it can be tested in
 * isolation. The watchdog is fed at the end of a tick only if:
 *   - every stage of the tick completed (stages_done == PN_NODE_STAGE_ALL);
 *   - the millisecond clock advanced since the previous feed (a stopped time
 *     base must end in a watchdog reset, not in a node that looks alive);
 *   - a STATUS frame was generated within the last PN_WDT_MAX_STATUS_AGE_MS
 *     (the periodic function of the node is actually running).
 */
bool pn_node_loop_progressed(uint8_t stages_done, bool fed_before, uint32_t now_ms,
                             uint32_t last_feed_ms, uint32_t last_status_ms);

#endif /* PN_NODE_H */
