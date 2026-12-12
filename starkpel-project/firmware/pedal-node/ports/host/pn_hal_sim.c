#include "pn_hal_sim.h"

#include <string.h>

#include "pn_protocol.h"

typedef struct {
    uint8_t data[PN_HAL_SIM_TX_CAPACITY];
    size_t head;
    size_t count;
} sim_fifo_t;

typedef char pn_assert_same_fifo_capacity[(PN_HAL_SIM_TX_CAPACITY == PN_HAL_SIM_RX_CAPACITY)
                                              ? 1
                                              : -1];

typedef struct {
    uint32_t now_ms;

    bool clutch_pressed;
    bool aux_pressed;
    bool stop_loop_closed;
    bool inputs_untouched;
    uint32_t input_reads;

    pn_reset_cause_t reset_cause;
    pn_hal_identity_t identity;

    sim_fifo_t tx;
    size_t tx_limit;
    size_t tx_over_report;
    size_t rx_over_report;
    uint32_t tx_writes;
    sim_fifo_t rx;

    uint8_t led;
    uint32_t led_writes;

    uint32_t wdt_timeout_ms;
    uint32_t wdt_last_feed_ms;
    uint32_t wdt_feeds;
    bool wdt_expired;
} sim_board_t;

static sim_board_t g_sim;

static size_t fifo_put(sim_fifo_t *f, const uint8_t *data, size_t len)
{
    size_t room = sizeof f->data - f->count;
    size_t i;

    if (len > room) {
        len = room;
    }
    for (i = 0u; i < len; i++) {
        f->data[(f->head + f->count + i) % sizeof f->data] = data[i];
    }
    f->count += len;
    return len;
}

static size_t fifo_take(sim_fifo_t *f, uint8_t *out, size_t cap)
{
    size_t n = (cap < f->count) ? cap : f->count;
    size_t i;

    for (i = 0u; i < n; i++) {
        out[i] = f->data[(f->head + i) % sizeof f->data];
    }
    f->head = (f->head + n) % sizeof f->data;
    f->count -= n;
    return n;
}

static void wdt_check(void)
{
    if ((g_sim.wdt_timeout_ms != 0u) &&
        ((uint32_t)(g_sim.now_ms - g_sim.wdt_last_feed_ms) >= g_sim.wdt_timeout_ms)) {
        g_sim.wdt_expired = true;
    }
}

/* ------------------------------------------------------------------------ */
/* Test controls                                                             */
/* ------------------------------------------------------------------------ */

void pn_hal_sim_reset(void)
{
    memset(&g_sim, 0, sizeof g_sim);
    g_sim.stop_loop_closed = true;
    g_sim.reset_cause = PN_RESET_POWER_ON;
    g_sim.identity.hw_rev = 1u;
    g_sim.identity.device_serial = 0u;
    g_sim.tx_limit = PN_HAL_SIM_NO_LIMIT;
    g_sim.led = (uint8_t)PN_LED_OFF;
}

void pn_hal_sim_reboot(pn_reset_cause_t cause)
{
    g_sim.now_ms = 0u;
    g_sim.reset_cause = cause;
    g_sim.rx.head = 0u;
    g_sim.rx.count = 0u;
    g_sim.led = (uint8_t)PN_LED_OFF;
    g_sim.wdt_last_feed_ms = 0u;
    g_sim.wdt_expired = false;
}

void pn_hal_sim_set_time(uint32_t ms)
{
    g_sim.now_ms = ms;
    wdt_check();
}

void pn_hal_sim_advance(uint32_t ms)
{
    g_sim.now_ms += ms;
    wdt_check();
}

uint32_t pn_hal_sim_time(void)
{
    return g_sim.now_ms;
}

void pn_hal_sim_set_clutch(bool pressed)
{
    g_sim.clutch_pressed = pressed;
}

void pn_hal_sim_set_aux(bool pressed)
{
    g_sim.aux_pressed = pressed;
}

void pn_hal_sim_set_stop_loop_closed(bool closed)
{
    g_sim.stop_loop_closed = closed;
}

void pn_hal_sim_set_inputs_untouched(bool untouched)
{
    g_sim.inputs_untouched = untouched;
}

uint32_t pn_hal_sim_input_read_count(void)
{
    return g_sim.input_reads;
}

void pn_hal_sim_set_reset_cause(pn_reset_cause_t cause)
{
    g_sim.reset_cause = cause;
}

void pn_hal_sim_set_identity(uint8_t hw_rev, uint32_t device_serial)
{
    g_sim.identity.hw_rev = hw_rev;
    g_sim.identity.device_serial = device_serial;
}

size_t pn_hal_sim_tx_take(uint8_t *out, size_t cap)
{
    return fifo_take(&g_sim.tx, out, cap);
}

size_t pn_hal_sim_tx_pending(void)
{
    return g_sim.tx.count;
}

void pn_hal_sim_set_tx_limit(size_t max_bytes_per_write)
{
    g_sim.tx_limit = max_bytes_per_write;
}

void pn_hal_sim_set_over_report(size_t tx_extra, size_t rx_extra)
{
    g_sim.tx_over_report = tx_extra;
    g_sim.rx_over_report = rx_extra;
}

uint32_t pn_hal_sim_tx_write_count(void)
{
    return g_sim.tx_writes;
}

size_t pn_hal_sim_rx_inject(const uint8_t *data, size_t len)
{
    return fifo_put(&g_sim.rx, data, len);
}

size_t pn_hal_sim_rx_pending(void)
{
    return g_sim.rx.count;
}

uint8_t pn_hal_sim_led(void)
{
    return g_sim.led;
}

uint32_t pn_hal_sim_led_write_count(void)
{
    return g_sim.led_writes;
}

void pn_hal_sim_wdt_set_timeout(uint32_t timeout_ms)
{
    g_sim.wdt_timeout_ms = timeout_ms;
    g_sim.wdt_last_feed_ms = g_sim.now_ms;
}

bool pn_hal_sim_wdt_expired(void)
{
    return g_sim.wdt_expired;
}

uint32_t pn_hal_sim_wdt_feed_count(void)
{
    return g_sim.wdt_feeds;
}

/* ------------------------------------------------------------------------ */
/* HAL implementation                                                        */
/* ------------------------------------------------------------------------ */

uint32_t pn_hal_millis(void)
{
    return g_sim.now_ms;
}

void pn_hal_read_inputs(pn_hal_inputs_t *out)
{
    g_sim.input_reads++;
    if (g_sim.inputs_untouched) {
        return; /* a port that could not read: the caller's values stand */
    }
    out->clutch_pressed = g_sim.clutch_pressed;
    out->aux_pressed = g_sim.aux_pressed;
    out->stop_loop_closed = g_sim.stop_loop_closed;
}

void pn_hal_set_led(uint8_t led_state)
{
    g_sim.led = led_state;
    g_sim.led_writes++;
}

size_t pn_hal_serial_write(const uint8_t *data, size_t len)
{
    g_sim.tx_writes++;
    if (len > g_sim.tx_limit) {
        len = g_sim.tx_limit;
    }
    return fifo_put(&g_sim.tx, data, len) + g_sim.tx_over_report;
}

size_t pn_hal_serial_read(uint8_t *buf, size_t cap)
{
    const size_t n = fifo_take(&g_sim.rx, buf, cap);

    if (g_sim.rx_over_report == 0u) {
        return n;
    }
    if (n < cap) {
        memset(&buf[n], 0xEE, cap - n);
    }
    return cap + g_sim.rx_over_report;
}

void pn_hal_watchdog_feed(void)
{
    g_sim.wdt_feeds++;
    g_sim.wdt_last_feed_ms = g_sim.now_ms;
}

pn_reset_cause_t pn_hal_reset_cause(void)
{
    return g_sim.reset_cause;
}

void pn_hal_get_identity(pn_hal_identity_t *out)
{
    *out = g_sim.identity;
}
