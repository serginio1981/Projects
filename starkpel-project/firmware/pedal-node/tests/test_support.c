#include "test_support.h"

#include <string.h>

#include "pn_hal_sim.h"
#include "pn_test.h"

void ts_link_init(ts_link_t *link, ts_frame_fn on_frame, void *ctx)
{
    memset(link, 0, sizeof *link);
    pn_rx_init(&link->rx, PN_RECEIVER_HOST);
    link->on_frame = on_frame;
    link->ctx = ctx;
}

void ts_link_clear(ts_link_t *link)
{
    link->log_count = 0u;
}

void ts_link_drain(ts_link_t *link)
{
    uint8_t buf[256];
    size_t n;

    while ((n = pn_hal_sim_tx_take(buf, sizeof buf)) > 0u) {
        size_t i;

        for (i = 0u; i < n; i++) {
            pn_frame_t frame;
            pn_reject_t reason = PN_REJECT_NONE;
            const pn_rx_result_t r = pn_rx_push(&link->rx, buf[i], &frame, &reason);

            if (r == PN_RX_FRAME) {
                link->frames++;
                if (link->log_count < TS_LOG_CAPACITY) {
                    link->log[link->log_count] = frame;
                    link->log_count++;
                }
                if (link->on_frame != NULL) {
                    link->on_frame(&frame, link->ctx);
                }
            } else if (r != PN_RX_NONE) {
                link->errors++;
            }
        }
    }
}

void ts_boot(pn_node_t *node, ts_link_t *link)
{
    pn_node_init(node);
    ts_link_drain(link);
}

void ts_run(pn_node_t *node, ts_link_t *link, uint32_t ticks)
{
    uint32_t i;

    for (i = 0u; i < ticks; i++) {
        pn_hal_sim_advance(1u);
        pn_node_tick(node);
        ts_link_drain(link);
    }
}

void ts_run_with_host(pn_node_t *node, ts_link_t *link, uint32_t ticks, uint8_t host_state)
{
    uint32_t i;

    for (i = 0u; i < ticks; i++) {
        const uint32_t t = pn_hal_sim_time();

        if ((t % 100u) == 0u) {
            ts_host_heartbeat((uint16_t)(t / 100u), host_state);
        }
        pn_hal_sim_advance(1u);
        pn_node_tick(node);
        ts_link_drain(link);
    }
}

size_t ts_count(const ts_link_t *link, uint8_t frame_type)
{
    size_t i;
    size_t n = 0u;

    for (i = 0u; i < link->log_count; i++) {
        if (link->log[i].type == frame_type) {
            n++;
        }
    }
    return n;
}

const pn_frame_t *ts_nth(const ts_link_t *link, uint8_t frame_type, size_t nth)
{
    size_t i;
    size_t n = 0u;

    for (i = 0u; i < link->log_count; i++) {
        if (link->log[i].type == frame_type) {
            if (n == nth) {
                return &link->log[i];
            }
            n++;
        }
    }
    return NULL;
}

const pn_frame_t *ts_last(const ts_link_t *link, uint8_t frame_type)
{
    size_t i = link->log_count;

    while (i > 0u) {
        i--;
        if (link->log[i].type == frame_type) {
            return &link->log[i];
        }
    }
    return NULL;
}

size_t ts_count_events(const ts_link_t *link, uint8_t event_code)
{
    size_t i;
    size_t n = 0u;

    for (i = 0u; i < link->log_count; i++) {
        if ((link->log[i].type == PN_FRAME_EVENT) &&
            (link->log[i].payload.event.event_code == event_code)) {
            n++;
        }
    }
    return n;
}

const pn_frame_t *ts_find_event(const ts_link_t *link, uint8_t event_code)
{
    size_t i;

    for (i = 0u; i < link->log_count; i++) {
        if ((link->log[i].type == PN_FRAME_EVENT) &&
            (link->log[i].payload.event.event_code == event_code)) {
            return &link->log[i];
        }
    }
    return NULL;
}

void ts_host_send_bytes(const uint8_t *data, size_t len)
{
    /* A test that overflows the simulated receiver is a broken test. */
    PN_CHECK_EQ(pn_hal_sim_rx_inject(data, len), len);
}

void ts_host_send(const pn_frame_t *frame)
{
    uint8_t wire[PN_MAX_WIRE_FRAME_SIZE];
    const size_t n = pn_frame_encode_wire(frame, wire, sizeof wire);

    PN_CHECK(n > 0u);
    ts_host_send_bytes(wire, n);
}

void ts_host_heartbeat(uint16_t seq, uint8_t host_state)
{
    pn_frame_t f;

    memset(&f, 0, sizeof f);
    f.type = (uint8_t)PN_FRAME_HOST_HEARTBEAT;
    f.seq = seq;
    f.payload.host_heartbeat.host_state = host_state;
    ts_host_send(&f);
}

void ts_host_hello_req(uint16_t seq)
{
    pn_frame_t f;

    memset(&f, 0, sizeof f);
    f.type = (uint8_t)PN_FRAME_HELLO_REQ;
    f.seq = seq;
    ts_host_send(&f);
}

void ts_rng_seed(ts_rng_t *rng, uint32_t seed)
{
    rng->state = (seed != 0u) ? seed : 0x9E3779B9u;
}

uint32_t ts_rng_next(ts_rng_t *rng)
{
    uint32_t x = rng->state;

    x ^= x << 13;
    x ^= x >> 17;
    x ^= x << 5;
    rng->state = x;
    return x;
}

uint32_t ts_rng_below(ts_rng_t *rng, uint32_t bound)
{
    return ts_rng_next(rng) % bound;
}
