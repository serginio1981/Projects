#ifndef PN_DEBOUNCE_H
#define PN_DEBOUNCE_H

/*
 * Debouncer for one digital input, driven by periodic samples (one sample
 * per call, nominally every 1 ms).
 *
 * Definition used by this module: the debounced state changes to a new level
 * when that level has been observed on (hold + 1) consecutive samples, i.e.
 * when it has stayed stable for `hold` sample intervals after the sample
 * that first showed it. With 1 ms sampling, hold = 5 means "the change takes
 * effect 5 ms after the first sample at the new level" and hold = 0 means
 * "on the first sample".
 *
 * The hold is counted in samples, not in clock time: if the caller samples
 * late, the debounce takes longer, never shorter.
 *
 * The two directions have independent holds, which gives the asymmetric
 * behaviour required for the stop input (assert at once, release slowly).
 */

#include <stdbool.h>
#include <stdint.h>

/* Largest usable hold value. */
#define PN_DEBOUNCE_HOLD_MAX 65534u

typedef struct {
    uint16_t assert_hold;  /* hold for the false -> true transition */
    uint16_t release_hold; /* hold for the true -> false transition */
    uint16_t run;          /* consecutive samples that differ from `state` */
    bool state;            /* debounced state */
} pn_debounce_t;

/* Holds above PN_DEBOUNCE_HOLD_MAX are clamped to it. */
void pn_debounce_init(pn_debounce_t *d, bool initial_state, uint16_t assert_hold,
                      uint16_t release_hold);

/* Feeds one raw sample. Returns true if the debounced state changed. */
bool pn_debounce_sample(pn_debounce_t *d, bool raw);

bool pn_debounce_state(const pn_debounce_t *d);

#endif /* PN_DEBOUNCE_H */
