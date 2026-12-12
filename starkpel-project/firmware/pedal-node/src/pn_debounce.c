#include "pn_debounce.h"

static uint16_t at_least_one(uint16_t samples)
{
    return (samples == 0u) ? (uint16_t)1u : samples;
}

void pn_debounce_init(pn_debounce_t *d, bool initial_state, uint16_t assert_samples,
                      uint16_t release_samples)
{
    d->assert_samples = at_least_one(assert_samples);
    d->release_samples = at_least_one(release_samples);
    d->run = 0u;
    d->state = initial_state;
}

bool pn_debounce_sample(pn_debounce_t *d, bool raw)
{
    uint16_t needed;

    if (raw == d->state) {
        d->run = 0u;
        return false;
    }

    needed = raw ? d->assert_samples : d->release_samples;
    /* run < needed <= 65535 here, so the increment cannot overflow. */
    d->run++;
    if (d->run >= needed) {
        d->state = raw;
        d->run = 0u;
        return true;
    }
    return false;
}

bool pn_debounce_state(const pn_debounce_t *d)
{
    return d->state;
}
