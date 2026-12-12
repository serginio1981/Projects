/*
 * Skeleton of a port of the peripheral node to a real board.
 *
 * NOT IMPLEMENTED: requires a board and its toolchain. Nothing in this file
 * has been compiled for, or run on, a microcontroller. It documents what
 * each HAL function (include/pn_hal.h) must do so that somebody with the
 * hardware can write the port.
 *
 * The file refuses to compile on purpose:
 *   - the #error below stops any build that picks this file up by accident;
 *   - every function body has its own #error, so the port cannot be built
 *     until each one has been replaced by real code. There are no silent
 *     stubs.
 *
 * To write a port: copy this directory to ports/<board>/, remove the #error
 * lines one by one as you implement the functions, and add the board
 * start-up code and a main() (see main_template.c). Then repeat on the board
 * the checks listed at the end of this file; the host tests do not cover a
 * port.
 *
 * Everything said below about electrical design (pull resistors, levels,
 * timings) is a starting assumption to be validated with the real hardware,
 * not a verified design.
 */
#error "pn_hal_template.c: not implemented: requires a board and its toolchain"

#include "pn_hal.h"

/*
 * Milliseconds since reset.
 *
 * Source: a hardware timer that fires every 1 ms and increments a 32-bit
 * counter, or a free-running hardware counter scaled to milliseconds.
 *
 * Requirements:
 *   - wraps from 0xFFFFFFFF to 0 (about 49.7 days); the portable code only
 *     uses differences modulo 2^32;
 *   - keeps counting while the main loop is busy or late (it must not be
 *     incremented by the loop itself);
 *   - the read is atomic. On a core where a 32-bit load is not atomic,
 *     disable the timer interrupt around the read or read twice until two
 *     readings agree;
 *   - never goes backwards.
 *
 * The same timer normally paces the main loop (one pn_node_tick per
 * millisecond).
 */
uint32_t pn_hal_millis(void)
{
#error "pn_hal_millis: not implemented: requires a board and its toolchain"
}

/*
 * One raw reading of the three inputs. Called once per tick. No debouncing
 * here: the portable code does it.
 *
 * Stop button (normally-closed contact, fail-safe):
 *   - wire the contact so that the pin reads the "closed" level only while
 *     current actually flows through the contact, and bias the pin (pull
 *     resistor) to the opposite level. A cut cable, an unplugged connector
 *     and a pressed button must all read as "open";
 *   - set out->stop_loop_closed = true ONLY for the "closed" level. If the
 *     reading is not trustworthy (pin not yet configured, an out-of-range
 *     value on an analog loop monitor), report false;
 *   - with a single contact, a short circuit between the two wires of the
 *     loop cannot be detected: it reads as "closed" for ever. Detecting it
 *     needs a second channel or a pulsed loop, which this protocol version
 *     does not model.
 *
 * Clutch and auxiliary pedals: report true while the pedal is pressed.
 * Choose the wiring so that a broken wire reads as "released" (the clutch
 * enables gestures: its safe state is released).
 *
 * The portable code presets every field to false before the call.
 */
void pn_hal_read_inputs(pn_hal_inputs_t *out)
{
#error "pn_hal_read_inputs: not implemented: requires a board and its toolchain"
    (void)out;
}

/*
 * Shows the LED state: PN_LED_OFF (0), PN_LED_IDLE (1), PN_LED_ENGAGED (2)
 * or PN_LED_STOPPED_OR_FAULT (3); see pn_protocol.h. Called at init and
 * whenever the state changes, never periodically.
 *
 * How each state looks (colours, blinking) is a decision of the product
 * design that is not fixed anywhere yet. If a state blinks, generate the
 * blinking with a timer or PWM peripheral: this function must return at
 * once and is not called again until the state changes.
 *
 * Treat any other value as PN_LED_STOPPED_OR_FAULT.
 */
void pn_hal_set_led(uint8_t led_state)
{
#error "pn_hal_set_led: not implemented: requires a board and its toolchain"
    (void)led_state;
}

/*
 * Hands bytes to the transmitter (UART or USB-CDC IN endpoint). Returns how
 * many were accepted, 0 .. len. Never blocks, never waits for the line.
 *
 * Typical implementation: copy into a small ring buffer that the "transmit
 * register empty" interrupt drains; return the number of bytes that fitted.
 *
 * Requirements:
 *   - bytes are sent in order, none duplicated, none dropped once accepted;
 *   - keep the buffer of the port small (what the line sends in a few
 *     milliseconds, e.g. 32 bytes). The portable code discards frames that
 *     the port does not accept within PN_TX_MAX_BACKLOG_MS so that stale
 *     state is never delivered late; a big buffer here would hide the
 *     backlog from it;
 *   - USB-CDC: if the host is not reading (endpoint busy) or the device is
 *     not configured, accept nothing (return 0); do not queue without limit.
 *
 * Line parameters: the contract does not fix them. Assumption of the
 * reference design: 115200 baud, 8N1, no flow control. The node sends about
 * 800 bytes per second in steady state (one 16-byte STATUS every 20 ms).
 */
size_t pn_hal_serial_write(const uint8_t *data, size_t len)
{
#error "pn_hal_serial_write: not implemented: requires a board and its toolchain"
    (void)data;
    (void)len;
}

/*
 * Copies up to cap received bytes into buf and returns how many (0 if none
 * are pending). Never blocks.
 *
 * Typical implementation: the receive interrupt stores each byte in a ring
 * buffer; this function drains it. The portable code reads at most
 * PN_RX_MAX_BYTES_PER_TICK (64) bytes per tick, so a 64-byte ring buffer is
 * enough for a host that behaves (it sends 10 bytes every 100 ms).
 *
 * If the ring buffer overflows, drop the new bytes; the protocol
 * resynchronizes at the next 0x00 delimiter and the damaged frame is
 * rejected by its CRC. Bytes received with a framing or parity error should
 * be dropped as well.
 */
size_t pn_hal_serial_read(uint8_t *buf, size_t cap)
{
#error "pn_hal_serial_read: not implemented: requires a board and its toolchain"
    (void)buf;
    (void)cap;
}

/*
 * Restarts the hardware watchdog.
 *
 * The board start-up code must enable an independent hardware watchdog
 * (clocked separately from the main clock if the microcontroller has one)
 * before calling pn_node_init. Timeout: longer than the worst-case start-up
 * time plus PN_WDT_MAX_STATUS_AGE_MS (100 ms), short enough for the product;
 * the simulator uses 1000 ms and the host tests 250 ms, neither of which is
 * a validated value.
 *
 * This is the ONLY place where the watchdog is fed, and the portable code
 * calls it only when the loop has made progress (see pn_node_loop_progressed
 * in pn_node.h). Do not feed it from an interrupt, from start-up loops that
 * could hang, or from any other function.
 */
void pn_hal_watchdog_feed(void)
{
#error "pn_hal_watchdog_feed: not implemented: requires a board and its toolchain"
}

/*
 * Cause of the last reset. Read once, by pn_node_init.
 *
 * Read the reset status register of the microcontroller EARLY in the
 * start-up code, keep the value in RAM and clear the register (on most
 * parts the flags accumulate across resets otherwise, and a later power-on
 * would still look like a watchdog reset).
 *
 * Return PN_RESET_WATCHDOG only if the watchdog flag is set;
 * PN_RESET_POWER_ON for power-on, brown-out and the external reset pin;
 * PN_RESET_OTHER for anything else. The value feeds the `watchdog_reset`
 * flag of every STATUS and EVENT frame until the next reset.
 */
pn_reset_cause_t pn_hal_reset_cause(void)
{
#error "pn_hal_reset_cause: not implemented: requires a board and its toolchain"
}

/*
 * Identity reported in the HELLO frame.
 *
 *   - hw_rev: hardware revision, e.g. from strap pins or a constant of the
 *     board support code;
 *   - device_serial: a 32-bit serial number, e.g. programmed at manufacture
 *     or derived from the unique ID of the microcontroller. How serial
 *     numbers are assigned is not defined yet.
 */
void pn_hal_get_identity(pn_hal_identity_t *out)
{
#error "pn_hal_get_identity: not implemented: requires a board and its toolchain"
    (void)out;
}

/*
 * Checks to repeat on the real board (none of them has been done):
 *
 *   1. pn_hal_millis against a reference clock, including the atomicity of
 *      the read under interrupt load.
 *   2. Stop loop: button pressed, cable cut and connector unplugged all
 *      produce stop_asserted within one tick; measure the contact bounce and
 *      confirm that the 50 ms release filter covers it.
 *   3. Pedals: measure the bounce of the real switches against the 5-sample
 *      filter.
 *   4. Serial line: byte order and integrity at the chosen speed with the
 *      host reading slowly, not reading at all, and disconnecting.
 *   5. Watchdog: block the loop and confirm the reset, the reported reset
 *      cause and the `watchdog_reset` flag; confirm that a power cycle
 *      clears it.
 *   6. Worst-case execution time of pn_node_tick, which must stay well
 *      below 1 ms.
 *   7. The host-side integration tests against the real node instead of
 *      pedal-node-sim.
 */
