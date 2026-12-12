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

/*
 * Debounce, in consecutive samples (see pn_debounce.h for the exact
 * definition). Values of contracts/specs/pedal-protocol.md, section 8.1;
 * provisional design targets.
 *
 * One sample per millisecond of the clock, not per call: a tick that finds
 * the same millisecond as the previous one (a pacing loop that returns at
 * once, a time base that stopped) does not count as a sample, so the filters
 * can last longer than their nominal time but never less. The only thing
 * such a tick does with the inputs is the fail-safe direction: an open stop
 * loop asserts the stop at once.
 */
#define PN_SWITCH_DEBOUNCE_SAMPLES 5u /* clutch and aux, both directions */
#define PN_STOP_ASSERT_SAMPLES 1u     /* stop asserts on the first open sample */
#define PN_STOP_RELEASE_SAMPLES 50u   /* stop releases on the 50th closed sample */

/*
 * Longest interval between two ticks after which the node still vouches for
 * what it knew about the inputs. A loop that did not run for longer than
 * this (a blocked port call, a time base that jumped) was blind: a stop
 * press may have come and gone, and a pedal reported as pressed may have
 * been released. At the first tick after such an interval every input goes
 * back to its safe side, exactly as after a reset: stop asserted, clutch and
 * aux released (with an EVENT for each one that changes), and each input has
 * to complete its debounce again. One STATUS period: a longer interval means
 * that a STATUS was missed.
 */
#define PN_MAX_SAMPLE_GAP_MS 20u

/*
 * Transmit queue, in bytes. Worst case queued in one tick: three EVENT
 * frames, one STATUS and one HELLO, plus the HELLO and the boot EVENT of
 * pn_node_init if the port has not drained them yet.
 */
#define PN_TX_QUEUE_SIZE 128u

/*
 * Freshness of the transmit queue. The frames report the state of a stop
 * button: delivering them late, as if they were current, is worse than not
 * delivering them. If the port has not taken everything that is queued this
 * long after the queue stopped being empty, the queued frames are discarded
 * (a frame that is already partly on the wire is spoiled, so that the
 * receiver rejects it). The receiver then sees a gap in `seq` and, if the
 * silence lasts, a lost peripheral, which is its safe state; the next
 * periodic STATUS carries the current levels. Three STATUS periods, below
 * the 100 ms after which the host declares the peripheral lost.
 *
 * The rule has no exceptions: the HELLO and the boot EVENT queued by
 * pn_node_init are discarded as well when the port takes nothing in time
 * (pn_hal.h), and the frames discarded are counted in tx_frames_stale.
 */
#define PN_TX_MAX_BACKLOG_MS 60u

/* Upper bound of received bytes processed per tick (bounds the tick time). */
#define PN_RX_MAX_BYTES_PER_TICK 64u

/*
 * Answers to HELLO_REQ that can be owed at the same time. Every valid
 * request is answered with its own HELLO (one per tick at most, see
 * pn_node_tick) as long as no more than this many answers are pending; a
 * request that arrives beyond that is covered by the answers already owed.
 * The value is the number of HELLO_REQ frames that fit in the bytes handled
 * in one tick (64 / 8).
 */
#define PN_HELLO_MAX_PENDING 8u

/*
 * The watchdog is not fed if the last STATUS frame was generated longer ago
 * than this (five STATUS periods).
 */
#define PN_WDT_MAX_STATUS_AGE_MS 100u

/* Stages of one tick; all of them must complete before the watchdog is fed. */
#define PN_NODE_STAGE_RX 0x01u
#define PN_NODE_STAGE_INPUTS 0x02u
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
    uint32_t tx_frames_dropped;      /* frames not queued because the queue was full */
    uint32_t tx_frames_stale;        /* queued frames discarded later as stale
                                        (PN_TX_MAX_BACKLOG_MS); also in tx_frames */
    uint32_t sample_gaps;            /* ticks that came more than PN_MAX_SAMPLE_GAP_MS
                                        after the previous one */
} pn_node_stats_t;

typedef struct {
    /* Inputs. */
    pn_debounce_t stop;
    pn_debounce_t clutch;
    pn_debounce_t aux;
    uint8_t inputs;        /* PN_INPUT_* bits, debounced */
    uint32_t last_tick_ms; /* time of the previous tick (of pn_node_init before the first) */
    /* The stop is asserted and no frame that says so has been taken whole by
     * the port yet: it cannot be released (see pn_node_tick). */
    bool stop_unreported;
    /* Queued bytes, counted from the head of the transmit queue, up to the
     * end of the first queued frame that carries the stop bit; 0 if none. */
    uint16_t stop_report_left;

    /* Link state. */
    uint8_t flags;      /* PN_FLAG_* bits */
    uint8_t led_state;  /* PN_LED_* */
    uint8_t host_state; /* last host_state received; PN_HOST_IDLE while host_timeout */
    uint8_t hello_pending; /* HELLO frames owed, 0 .. PN_HELLO_MAX_PENDING */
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
    uint16_t tx_head;             /* index of the oldest queued byte */
    uint16_t tx_count;            /* queued bytes */
    uint32_t tx_backlog_since_ms; /* when the queue last stopped being empty */
    bool tx_mid_frame;            /* the last byte taken by the port was not a delimiter */
    uint8_t tx_abort_left;        /* bytes left of the sequence that spoils a cut frame */
    uint8_t tx_buf[PN_TX_QUEUE_SIZE];

    pn_hal_identity_t identity;
    pn_node_stats_t stats;
} pn_node_t;

/*
 * Initializes the node and sends one frame delimiter, HELLO and the boot
 * EVENT. The delimiter closes whatever a reset may have left unfinished on
 * the wire (the node cannot know whether it was cut in the middle of a
 * frame), so that HELLO is not glued to it; a receiver ignores it otherwise
 * (an empty frame is not an error).
 *
 * Initial state (safe side):
 *   - stop asserted, clutch released, aux released. With a healthy closed
 *     stop loop the node therefore reports stop_asserted until the
 *     PN_STOP_RELEASE_SAMPLES-th tick after reset and then sends a
 *     stop_released EVENT;
 *   - host_timeout set, until the first valid HOST_HEARTBEAT arrives;
 *   - LED in PN_LED_STOPPED_OR_FAULT.
 *
 * Does not sample the inputs and does not feed the watchdog.
 */
void pn_node_init(pn_node_t *node);

/*
 * One iteration of the cooperative loop. Call every PN_TICK_PERIOD_MS.
 *
 * In order: processes up to PN_RX_MAX_BYTES_PER_TICK received bytes from
 * pn_hal_serial_read; updates host_timeout; puts the inputs back on their
 * safe side if the previous tick was more than PN_MAX_SAMPLE_GAP_MS ago;
 * samples and debounces the inputs (sending an EVENT for each change, in the
 * order stop, clutch, aux);
 * updates the LED; sends STATUS if due and HELLO if requested; hands queued
 * bytes to pn_hal_serial_write; feeds the watchdog if
 * pn_node_loop_progressed() says so.
 *
 * The stop is never released before it has been reported: while the stop is
 * asserted and no frame carrying the stop bit (EVENT or STATUS) has been
 * taken whole by the port since it was asserted, the samples of a closed
 * stop loop do not count towards the release. With a port that takes the
 * frames as they are produced this changes nothing (the EVENT leaves in the
 * tick of the change). With a port that takes nothing for a while, during
 * which the node discards its stale frames (PN_TX_MAX_BACKLOG_MS), a short
 * press is still asserted, and reported, when the port comes back.
 *
 * STATUS is due whenever the clock is not inside the period that precedes
 * the scheduled instant: at that instant, after it, and also if the clock
 * jumped so that the instant lies more than one period ahead (a clock that
 * stepped back, or a wrong reading that pushed the schedule far away). The
 * node cannot stay silent because of a clock discontinuity.
 *
 * HELLO is not urgent: an answer to HELLO_REQ waits until the port has
 * taken every byte of earlier ticks, and at most one HELLO is sent per tick,
 * so that a burst of requests cannot delay or displace STATUS and EVENT
 * frames by more than one frame. Every valid request gets its own HELLO
 * while no more than PN_HELLO_MAX_PENDING answers are owed.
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
