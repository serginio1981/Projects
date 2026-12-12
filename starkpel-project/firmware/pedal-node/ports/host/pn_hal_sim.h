#ifndef PN_HAL_SIM_H
#define PN_HAL_SIM_H

/*
 * Simulated HAL for host tests: simulated time, injectable inputs, capture of
 * transmitted bytes, injectable received bytes, LED and watchdog models.
 *
 * It keeps one global simulated board (the HAL is bound at link time), so a
 * test process simulates one node at a time. Nothing here is thread-safe.
 */

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#include "pn_hal.h"

#define PN_HAL_SIM_TX_CAPACITY 4096u
#define PN_HAL_SIM_RX_CAPACITY 4096u
#define PN_HAL_SIM_NO_LIMIT ((size_t)-1)

/*
 * Board in its power-on state: time 0, clutch and aux released, stop loop
 * closed (healthy wiring, button not pressed), reset cause power-on, empty
 * serial buffers, LED off, watchdog model disabled, hw_rev 1, serial 0.
 */
void pn_hal_sim_reset(void);

/*
 * Simulated reset of the microcontroller with the given cause: time restarts
 * at 0, the watchdog timer restarts, pending received bytes are lost and the
 * LED goes off. Inputs, identity, the watchdog timeout and the bytes already
 * captured from the transmitter are kept.
 */
void pn_hal_sim_reboot(pn_reset_cause_t cause);

/* Time. */
void pn_hal_sim_set_time(uint32_t ms);
void pn_hal_sim_advance(uint32_t ms);
uint32_t pn_hal_sim_time(void);

/* Inputs (raw, not debounced). */
void pn_hal_sim_set_clutch(bool pressed);
void pn_hal_sim_set_aux(bool pressed);
void pn_hal_sim_set_stop_loop_closed(bool closed);
/* While set, pn_hal_read_inputs returns without writing anything, like a
 * port that could not read its pins: the node must take that as the safe
 * side (stop loop open, pedals released). Cleared by pn_hal_sim_reset. */
void pn_hal_sim_set_inputs_untouched(bool untouched);
uint32_t pn_hal_sim_input_read_count(void);

void pn_hal_sim_set_reset_cause(pn_reset_cause_t cause);
void pn_hal_sim_set_identity(uint8_t hw_rev, uint32_t device_serial);

/* Transmitter: bytes written by the node are captured in a FIFO. */
size_t pn_hal_sim_tx_take(uint8_t *out, size_t cap);
size_t pn_hal_sim_tx_pending(void);
/* Maximum number of bytes accepted per pn_hal_serial_write call
 * (PN_HAL_SIM_NO_LIMIT by default; 0 simulates a stalled transmitter). */
void pn_hal_sim_set_tx_limit(size_t max_bytes_per_write);
uint32_t pn_hal_sim_tx_write_count(void);

/*
 * A port that misreports its counts (a port bug that the node must survive).
 * While tx_extra is not 0, pn_hal_serial_write returns tx_extra more than the
 * bytes it took. While rx_extra is not 0, pn_hal_serial_read fills the whole
 * buffer of the caller (pending bytes first, then 0xEE) and returns its
 * capacity plus rx_extra. The node must never use a count larger than what
 * it offered or asked for. Both are cleared by pn_hal_sim_reset.
 */
void pn_hal_sim_set_over_report(size_t tx_extra, size_t rx_extra);

/* Receiver: bytes injected here are returned by pn_hal_serial_read.
 * Returns how many bytes fitted in the FIFO. */
size_t pn_hal_sim_rx_inject(const uint8_t *data, size_t len);
size_t pn_hal_sim_rx_pending(void);

/* LED. */
uint8_t pn_hal_sim_led(void);
uint32_t pn_hal_sim_led_write_count(void);

/*
 * Watchdog model. With a timeout other than 0, the watchdog "expires" when
 * the simulated time advances timeout_ms or more past the last feed (or past
 * the last reset if it was never fed). Expiry is latched until the next
 * pn_hal_sim_reset or pn_hal_sim_reboot; the test decides what to do with it
 * (normally pn_hal_sim_reboot(PN_RESET_WATCHDOG) and pn_node_init).
 */
void pn_hal_sim_wdt_set_timeout(uint32_t timeout_ms);
bool pn_hal_sim_wdt_expired(void);
uint32_t pn_hal_sim_wdt_feed_count(void);

#endif /* PN_HAL_SIM_H */
