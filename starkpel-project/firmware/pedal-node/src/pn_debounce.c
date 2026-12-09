#include "pn_debounce.h"

static uint16_t clamp_hold(uint16_t hold)
{
    return (hold > PN_DEBOUNCE_HOLD_MAX) ? (uint16_t)PN_DEBOUNCE_HOLD_MAX : hold;
}

void pn_debounce_init(pn_debounce_t *d, bool initial_state, uint16_t assert_hold,
                      uint16_t release_hold)
{
    d->assert_hold = clamp_hold(assert_hold);
    d->release_hold = clamp_hold(release_hold);
    d->run = 0u;
    d->state = initial_state;
}

bool pn_debounce_sample(pn_debounce_t *d, bool raw)
{
    uint16_t hold;

    if (raw == d->state) {
        d->run = 0u;
        return false;
    }

    hold = raw ? d->assert_hold : d->release_hold;
    /* hold <= 65534, so run reaches hold + 1 before it could overflow. */
    d->run++;
    if (d->run > hold) {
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
