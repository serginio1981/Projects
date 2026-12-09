#ifndef TEST_SUPPORT_H
#define TEST_SUPPORT_H

/*
 * Helpers shared by the node tests: the "host end" of the simulated serial
 * link (decodes what the node transmits, encodes what the host sends) and a
 * small deterministic pseudo-random generator.
 */

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#include "pn_node.h"
#include "pn_protocol.h"

#define TS_LOG_CAPACITY 512u

typedef void (*ts_frame_fn)(const pn_frame_t *frame, void *ctx);

typedef struct {
    pn_rx_t rx;
    ts_frame_fn on_frame; /* optional: called for every valid frame */
    void *ctx;
    uint32_t frames; /* valid frames decoded since ts_link_init */
    uint32_t errors; /* frames rejected by the host-side receiver */
    /* The first TS_LOG_CAPACITY frames since the last ts_link_clear. */
    pn_frame_t log[TS_LOG_CAPACITY];
    size_t log_count;
} ts_link_t;

void ts_link_init(ts_link_t *link, ts_frame_fn on_frame, void *ctx);
/* Forgets the logged frames (the counters are kept). */
void ts_link_clear(ts_link_t *link);
/* Decodes everything the node has transmitted so far. */
void ts_link_drain(ts_link_t *link);

/* pn_node_init followed by a drain. */
void ts_boot(pn_node_t *node, ts_link_t *link);
/* `ticks` times: advance the simulated time by 1 ms, tick, drain. */
void ts_run(pn_node_t *node, ts_link_t *link, uint32_t ticks);
/*
 * Like ts_run, with a host that sends HOST_HEARTBEAT(host_state) at 10 Hz:
 * one frame whenever the simulated time before a tick is a multiple of
 * 100 ms (so it is processed by the ticks at t = 1, 101, 201, ...).
 */
void ts_run_with_host(pn_node_t *node, ts_link_t *link, uint32_t ticks, uint8_t host_state);

/* Queries over the log. */
size_t ts_count(const ts_link_t *link, uint8_t frame_type);
/* nth is 0-based; returns NULL if there is no such frame. */
const pn_frame_t *ts_nth(const ts_link_t *link, uint8_t frame_type, size_t nth);
const pn_frame_t *ts_last(const ts_link_t *link, uint8_t frame_type);
size_t ts_count_events(const ts_link_t *link, uint8_t event_code);
const pn_frame_t *ts_find_event(const ts_link_t *link, uint8_t event_code);

/* Host -> node. The bytes are injected into the simulated receiver. */
void ts_host_send(const pn_frame_t *frame);
void ts_host_heartbeat(uint16_t seq, uint8_t host_state);
void ts_host_hello_req(uint16_t seq);
void ts_host_send_bytes(const uint8_t *data, size_t len);

/* xorshift32; the state must not be 0. */
typedef struct {
    uint32_t state;
} ts_rng_t;

void ts_rng_seed(ts_rng_t *rng, uint32_t seed);
uint32_t ts_rng_next(ts_rng_t *rng);
/* Uniform-ish value in [0, bound); bound must not be 0. */
uint32_t ts_rng_below(ts_rng_t *rng, uint32_t bound);

#endif /* TEST_SUPPORT_H */
