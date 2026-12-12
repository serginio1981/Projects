/*
 * Skeleton of the main() of a port to a real board.
 *
 * NOT IMPLEMENTED: requires a board and its toolchain. See pn_hal_template.c
 * for the HAL functions and for how this directory is meant to be used. The
 * #error lines make sure that this file is never built by accident and that
 * no part of it stays as a silent stub.
 */
#error "main_template.c: not implemented: requires a board and its toolchain"

#include "pn_node.h"

/* The whole state of the node: static storage, no heap. */
static pn_node_t g_node;

/*
 * Board start-up, in this order:
 *   1. read and clear the reset cause register (for pn_hal_reset_cause);
 *   2. clocks;
 *   3. enable the hardware watchdog;
 *   4. GPIO: inputs with the bias that makes a broken wire read as "stop
 *      loop open" and "pedal released"; LED outputs;
 *   5. the 1 ms time base (for pn_hal_millis and for pacing the loop);
 *   6. the serial line.
 */
static void board_init(void)
{
#error "board_init: not implemented: requires a board and its toolchain"
}

/*
 * Blocks until the next millisecond boundary of the time base (sleeping the
 * core until the timer interrupt is the usual way). It must return once per
 * millisecond: if the previous tick overran, return at once instead of
 * waiting for a whole extra period. (A tick that finds the same millisecond
 * as the previous one is harmless: it is not taken as a new sample of the
 * inputs and it does not feed the watchdog.)
 *
 * Nothing else may hold the loop up: after more than PN_MAX_SAMPLE_GAP_MS
 * without a tick the node no longer trusts what it knew about the inputs
 * and reports the stop as asserted and the pedals as released until it has
 * seen them again (see pn_node.h).
 */
static void wait_for_next_tick(void)
{
#error "wait_for_next_tick: not implemented: requires a board and its toolchain"
}

int main(void)
{
    board_init();

    /* Sends HELLO and the boot EVENT; the node starts with the stop asserted
     * and host_timeout set. */
    pn_node_init(&g_node);

    for (;;) {
        wait_for_next_tick();
        /* Samples the inputs, handles the serial line, sends STATUS and
         * EVENT frames, drives the LED and feeds the watchdog if the loop
         * is healthy. Nothing else may feed the watchdog. */
        pn_node_tick(&g_node);
    }
}
