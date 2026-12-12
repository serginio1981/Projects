#ifndef PN_HAL_H
#define PN_HAL_H

/*
 * Hardware abstraction layer of the peripheral node.
 *
 * The portable code (src/) calls these functions and nothing else from the
 * platform. Each port (ports/host, ports/template, a real board) provides one
 * definition of every function; the binding is done at link time.
 *
 * All functions are called from the single cooperative loop (the context
 * that calls pn_node_init and pn_node_tick). None of them may block.
 */

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

typedef enum {
    PN_RESET_POWER_ON = 0, /* power-on, brown-out or external reset pin */
    PN_RESET_WATCHDOG = 1, /* the hardware watchdog expired */
    PN_RESET_OTHER = 2     /* software reset, debugger, unknown */
} pn_reset_cause_t;

/*
 * One instantaneous, non-debounced reading of the inputs.
 *
 * The port translates electrical levels into these logical values. The stop
 * button is a normally-closed contact: stop_loop_closed must be true ONLY
 * while the port positively detects continuity through the contact. Anything
 * else (button pressed, cable cut, connector unplugged, a reading the port
 * cannot trust) must be reported as false; the portable code treats an open
 * loop as "stop asserted". The portable code presets every field to the safe
 * value (false) before the call.
 */
typedef struct {
    bool clutch_pressed;
    bool aux_pressed;
    bool stop_loop_closed;
} pn_hal_inputs_t;

/* Identity reported in the HELLO frame. */
typedef struct {
    uint8_t hw_rev;
    uint32_t device_serial;
} pn_hal_identity_t;

/*
 * Milliseconds since reset, from a free-running counter that wraps from
 * 0xFFFFFFFF to 0. Must keep counting even if the loop is late. It is the
 * source of `uptime_ms`, of every timeout and of the sampling of the inputs
 * (one sample per millisecond of this counter, however often pn_node_tick is
 * called).
 *
 * The read must be atomic and the value must not go backwards. If it does
 * misbehave (a torn read, a step), the portable code does not hang on it:
 * STATUS keeps being sent, and the inputs go back to their safe side as
 * after a blind interval (PN_MAX_SAMPLE_GAP_MS), which costs a stop of about
 * 50 ms each time.
 */
uint32_t pn_hal_millis(void);

/* Reads the three inputs once. Called once per tick (every 1 ms). */
void pn_hal_read_inputs(pn_hal_inputs_t *out);

/* Shows one of PN_LED_OFF, PN_LED_IDLE, PN_LED_ENGAGED,
 * PN_LED_STOPPED_OR_FAULT. Called at init and whenever the state changes. */
void pn_hal_set_led(uint8_t led_state);

/*
 * Queues up to len bytes for transmission and returns how many were accepted
 * (0 .. len). Must not block: if the transmitter cannot take more data now,
 * it accepts fewer bytes (or none) and the caller retries on a later tick.
 *
 * Accepted bytes must leave promptly. The portable code discards frames that
 * the port has not accepted within PN_TX_MAX_BACKLOG_MS (pn_node.h) so that
 * no stale state is delivered late; a port that accepts bytes into a large
 * buffer of its own and holds them there defeats that rule. Keep the buffer
 * of the port to what the line sends in a few milliseconds.
 *
 * "Accepted" is also what the portable code takes as "reported": the stop is
 * not released until a frame that carries the stop bit has been accepted up
 * to its delimiter. A port must therefore not accept bytes that it is going
 * to throw away (for instance while a USB device is not configured: return 0
 * instead).
 *
 * The start-up frames get no exemption from the freshness rule: if the port
 * takes nothing for PN_TX_MAX_BACKLOG_MS after pn_node_init (a USB device
 * that the host has not configured or opened yet), the HELLO and the boot
 * EVENT are discarded with the rest of the queue. The host then learns the
 * identity with HELLO_REQ (contract, section 9.1); the boot EVENT is not
 * sent again, and the restart only shows as `seq` starting from a low value.
 */
size_t pn_hal_serial_write(const uint8_t *data, size_t len);

/*
 * Copies up to cap received bytes into buf and returns how many were copied
 * (0 if none are pending). Must not block.
 */
size_t pn_hal_serial_read(uint8_t *buf, size_t cap);

/*
 * Restarts the hardware watchdog timer. The portable code calls it only from
 * pn_node_tick and only when the loop has made progress (see pn_node.h); a
 * port must not feed the watchdog from anywhere else (in particular not from
 * a timer interrupt).
 */
void pn_hal_watchdog_feed(void);

/* Cause of the last reset. Read once, at init. */
pn_reset_cause_t pn_hal_reset_cause(void);

/* Fills in the hardware revision and the device serial number. */
void pn_hal_get_identity(pn_hal_identity_t *out);

#endif /* PN_HAL_H */
