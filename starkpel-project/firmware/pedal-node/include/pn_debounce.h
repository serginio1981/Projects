#ifndef PN_DEBOUNCE_H
#define PN_DEBOUNCE_H

/*
 * Debouncer for one digital input, driven by periodic samples (one sample
 * per call, nominally every 1 ms).
 *
 * Definition (the one of contracts/specs/pedal-protocol.md, section 8.1): the
 * debounced state changes to a new level on the N-th consecutive sample that
 * shows that level. N = 1 means "on the first sample"; with 1 ms sampling,
 * N = 5 means "on the fifth consecutive sample", i.e. 4 ms after the first
 * sample at the new level and between 4 and 5 ms after the electrical change
 * (which happened somewhere in the millisecond before that first sample).
 * Any sample at the old level restarts the count.
 *
 * The count is in samples, not in clock time: if the caller samples late,
 * the debounce takes longer, never shorter.
 *
 * The two directions have independent counts, which gives the asymmetric
 * behaviour required for the stop input (assert at once, release slowly).
 */

#include <stdbool.h>
#include <stdint.h>

typedef struct {
    uint16_t assert_samples;  /* consecutive samples for false -> true (>= 1) */
    uint16_t release_samples; /* consecutive samples for true -> false (>= 1) */
    uint16_t run;             /* consecutive samples that differ from `state` */
    bool state;               /* debounced state */
} pn_debounce_t;

/* A count of 0 is not meaningful and is treated as 1. */
void pn_debounce_init(pn_debounce_t *d, bool initial_state, uint16_t assert_samples,
                      uint16_t release_samples);

/* Feeds one raw sample. Returns true if the debounced state changed. */
bool pn_debounce_sample(pn_debounce_t *d, bool raw);

bool pn_debounce_state(const pn_debounce_t *d);

#endif /* PN_DEBOUNCE_H */
