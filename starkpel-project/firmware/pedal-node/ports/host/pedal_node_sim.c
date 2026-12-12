/*
 * pedal-node-sim: the peripheral node firmware running on a PC.
 *
 * The same portable code as on a board (src/), with a HAL made of the real
 * clock of the PC, a TCP socket instead of the serial line and text commands
 * on stdin instead of pedals. It exists for integration tests of the host
 * side: the host connects to 127.0.0.1:<port> and speaks protocol v1 exactly
 * as it would over the serial port.
 *
 *     pedal-node-sim <port> [--no-stdin] [--hw-rev N] [--serial N]
 *                    [--watchdog-ms N] [--uptime-offset-ms N]
 *
 * See usage() below and the README for the details. POSIX only.
 */
#define _POSIX_C_SOURCE 200809L

#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <poll.h>
#include <signal.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/types.h>
#include <time.h>
#include <unistd.h>

#include "pn_hal.h"
#include "pn_node.h"

/* Simulated hardware watchdog timeout (0 disables the watchdog model). */
#define SIM_DEFAULT_WATCHDOG_MS 1000u
/* If the simulator falls further behind the real clock than this, it does
 * not replay the missed ticks: the loop "was late" and the millisecond
 * counter jumps, as on a board whose loop was blocked. */
#define SIM_MAX_CATCH_UP_MS 100u
#define SIM_RX_FIFO_SIZE 4096u
#define SIM_LINE_MAX 128u
#define SIM_MAX_STALL_MS 600000u
#define SIM_IDLE_POLL_MS 200

typedef struct {
    /* Configuration. */
    uint8_t hw_rev;
    uint32_t device_serial;
    uint32_t wdt_timeout_ms;
    uint32_t uptime_offset_ms;
    bool read_stdin;

    /* Simulated board. */
    bool clutch_pressed;
    bool aux_pressed;
    bool stop_pressed; /* button pressed = loop open */
    uint8_t led;
    pn_reset_cause_t reset_cause;

    /* Node run state. Times are in ms since the last (re)boot of the node. */
    bool running;
    uint64_t boot_ns;          /* CLOCK_MONOTONIC at boot */
    uint64_t now_ms;           /* millisecond counter seen by the firmware */
    uint64_t wdt_last_feed_ms; /* last feed (0 = never since boot) */
    bool stalled;              /* the loop is not running ("stall" command) */
    uint64_t stall_end_ms;

    /* Serial line = TCP client. */
    int listen_fd;
    int client_fd;
    bool client_lost;
    uint8_t rx_fifo[SIM_RX_FIFO_SIZE];
    size_t rx_head;
    size_t rx_count;

    /* stdin. */
    char line[SIM_LINE_MAX];
    size_t line_len;
    bool line_overflow;
    bool quit;
} sim_t;

static sim_t g_sim;
static pn_node_t g_node;
static volatile sig_atomic_t g_stop_requested = 0;

/* ------------------------------------------------------------------------ */
/* HAL: what the portable code sees                                          */
/* ------------------------------------------------------------------------ */

uint32_t pn_hal_millis(void)
{
    return (uint32_t)(g_sim.now_ms + g_sim.uptime_offset_ms);
}

void pn_hal_read_inputs(pn_hal_inputs_t *out)
{
    out->clutch_pressed = g_sim.clutch_pressed;
    out->aux_pressed = g_sim.aux_pressed;
    out->stop_loop_closed = !g_sim.stop_pressed;
}

void pn_hal_set_led(uint8_t led_state)
{
    static const char *const names[] = {"off", "idle", "engaged", "stopped_or_fault"};

    g_sim.led = led_state;
    fprintf(stderr, "pedal-node-sim: LED %s\n",
            (led_state < (sizeof names / sizeof names[0])) ? names[led_state] : "?");
}

size_t pn_hal_serial_write(const uint8_t *data, size_t len)
{
    ssize_t n;

    /* A port never accepts bytes that it is going to throw away (pn_hal.h):
     * "accepted" is what the node takes as delivered. */
    if ((g_sim.client_fd < 0) || g_sim.client_lost) {
        return 0u; /* nobody on the line */
    }
    n = send(g_sim.client_fd, data, len, MSG_NOSIGNAL);
    if (n < 0) {
        if ((errno != EAGAIN) && (errno != EWOULDBLOCK) && (errno != EINTR)) {
            g_sim.client_lost = true; /* the node is powered off after this tick */
        }
        return 0u; /* the client is not reading, or is gone: nothing was taken */
    }
    return (size_t)n;
}

size_t pn_hal_serial_read(uint8_t *buf, size_t cap)
{
    size_t n = 0u;

    while ((n < cap) && (g_sim.rx_count > 0u)) {
        buf[n] = g_sim.rx_fifo[g_sim.rx_head];
        g_sim.rx_head = (g_sim.rx_head + 1u) % SIM_RX_FIFO_SIZE;
        g_sim.rx_count--;
        n++;
    }
    return n;
}

void pn_hal_watchdog_feed(void)
{
    g_sim.wdt_last_feed_ms = g_sim.now_ms;
}

pn_reset_cause_t pn_hal_reset_cause(void)
{
    return g_sim.reset_cause;
}

void pn_hal_get_identity(pn_hal_identity_t *out)
{
    out->hw_rev = g_sim.hw_rev;
    out->device_serial = g_sim.device_serial;
}

/* ------------------------------------------------------------------------ */
/* Simulator                                                                 */
/* ------------------------------------------------------------------------ */

static uint64_t monotonic_ns(void)
{
    struct timespec ts;

    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0) {
        perror("pedal-node-sim: clock_gettime");
        exit(1);
    }
    return ((uint64_t)ts.tv_sec * UINT64_C(1000000000)) + (uint64_t)ts.tv_nsec;
}

/* Real milliseconds since the node booted. */
static uint64_t sim_real_ms(void)
{
    return (monotonic_ns() - g_sim.boot_ns) / UINT64_C(1000000);
}

/* Reset of the simulated microcontroller. */
static void sim_boot(pn_reset_cause_t cause)
{
    g_sim.reset_cause = cause;
    g_sim.boot_ns = monotonic_ns();
    g_sim.now_ms = 0u;
    g_sim.wdt_last_feed_ms = 0u;
    g_sim.stalled = false;
    g_sim.rx_head = 0u;
    g_sim.rx_count = 0u;
    g_sim.running = true;
    fprintf(stderr, "pedal-node-sim: node reset (%s)\n",
            (cause == PN_RESET_WATCHDOG) ? "watchdog" : "power-on");
    pn_node_init(&g_node);
}

static void sim_drop_client(const char *why)
{
    if (g_sim.client_fd >= 0) {
        close(g_sim.client_fd);
        g_sim.client_fd = -1;
        fprintf(stderr, "pedal-node-sim: client disconnected (%s), node powered off\n", why);
    }
    g_sim.client_lost = false;
    g_sim.running = false;
}

/* Runs the ticks that are due according to the real clock. */
static void sim_run_due_ticks(void)
{
    const uint64_t real_ms = sim_real_ms();

    /* The hardware watchdog does not care why the loop is late. */
    if ((g_sim.wdt_timeout_ms != 0u) &&
        ((real_ms - g_sim.wdt_last_feed_ms) >= g_sim.wdt_timeout_ms)) {
        fprintf(stderr, "pedal-node-sim: watchdog expired (%" PRIu64 " ms without feed)\n",
                real_ms - g_sim.wdt_last_feed_ms);
        sim_boot(PN_RESET_WATCHDOG);
        return;
    }

    if (g_sim.stalled) {
        if (real_ms < g_sim.stall_end_ms) {
            return;
        }
        g_sim.stalled = false;
        fprintf(stderr, "pedal-node-sim: stall ended\n");
        if (real_ms > g_sim.now_ms) {
            g_sim.now_ms = real_ms - 1u;
        }
    } else if ((real_ms - g_sim.now_ms) > SIM_MAX_CATCH_UP_MS) {
        fprintf(stderr,
                "pedal-node-sim: loop late by %" PRIu64 " ms, the millisecond counter jumps\n",
                real_ms - g_sim.now_ms);
        g_sim.now_ms = real_ms - 1u;
    }

    while ((g_sim.now_ms < real_ms) && !g_sim.client_lost) {
        g_sim.now_ms++;
        pn_node_tick(&g_node);
    }
}

/* ------------------------------------------------------------------------ */
/* Commands on stdin                                                         */
/* ------------------------------------------------------------------------ */

static void reply(const char *status, const char *text)
{
    printf("%s %s\n", status, text);
    fflush(stdout);
}

static bool parse_u32(const char *text, uint32_t max, uint32_t *out)
{
    char *end = NULL;
    unsigned long value;

    if ((text == NULL) || (text[0] < '0') || (text[0] > '9')) {
        return false;
    }
    errno = 0;
    value = strtoul(text, &end, 10);
    if ((errno != 0) || (end == text) || (*end != '\0') || (value > (unsigned long)max)) {
        return false;
    }
    *out = (uint32_t)value;
    return true;
}

static bool parse_switch(const char *arg, bool *out)
{
    if ((arg != NULL) && (strcmp(arg, "1") == 0)) {
        *out = true;
        return true;
    }
    if ((arg != NULL) && (strcmp(arg, "0") == 0)) {
        *out = false;
        return true;
    }
    return false;
}

static void print_stats(void)
{
    const pn_node_stats_t *st = pn_node_stats(&g_node);

    printf("STATS running=%d uptime_ms=%" PRIu32 " inputs=%u flags=%u led=%u"
           " rx_frames=%" PRIu32 " cobs_errors=%" PRIu32 " length_errors=%" PRIu32
           " crc_errors=%" PRIu32 " version_errors=%" PRIu32 " type_errors=%" PRIu32
           " field_errors=%" PRIu32 " tx_frames=%" PRIu32 " tx_frames_dropped=%" PRIu32
           " tx_frames_stale=%" PRIu32 " sample_gaps=%" PRIu32 "\n",
           g_sim.running ? 1 : 0, pn_hal_millis(), (unsigned)pn_node_inputs(&g_node),
           (unsigned)pn_node_flags(&g_node), (unsigned)pn_node_led_state(&g_node), st->rx_frames,
           st->rx_rejects.cobs_errors, st->rx_rejects.length_errors, st->rx_rejects.crc_errors,
           st->rx_rejects.version_errors, st->rx_rejects.type_errors, st->rx_rejects.field_errors,
           st->tx_frames, st->tx_frames_dropped, st->tx_frames_stale, st->sample_gaps);
}

static void handle_command(char *line)
{
    char *cmd = line;
    char *arg;
    size_t len;
    bool on = false;
    uint32_t value = 0u;

    /* Trim, then split "command argument". */
    while ((*cmd == ' ') || (*cmd == '\t')) {
        cmd++;
    }
    len = strlen(cmd);
    while ((len > 0u) && ((cmd[len - 1u] == ' ') || (cmd[len - 1u] == '\t') ||
                          (cmd[len - 1u] == '\r'))) {
        len--;
        cmd[len] = '\0';
    }
    if (len == 0u) {
        return; /* empty line */
    }
    arg = strchr(cmd, ' ');
    if (arg != NULL) {
        *arg = '\0';
        arg++;
        while (*arg == ' ') {
            arg++;
        }
    }

    if (strcmp(cmd, "clutch") == 0) {
        if (!parse_switch(arg, &on)) {
            reply("ERR", "usage: clutch 0|1");
            return;
        }
        g_sim.clutch_pressed = on;
        reply("OK", on ? "clutch 1" : "clutch 0");
    } else if (strcmp(cmd, "aux") == 0) {
        if (!parse_switch(arg, &on)) {
            reply("ERR", "usage: aux 0|1");
            return;
        }
        g_sim.aux_pressed = on;
        reply("OK", on ? "aux 1" : "aux 0");
    } else if (strcmp(cmd, "stop") == 0) {
        if (!parse_switch(arg, &on)) {
            reply("ERR", "usage: stop 0|1");
            return;
        }
        g_sim.stop_pressed = on;
        reply("OK", on ? "stop 1" : "stop 0");
    } else if (strcmp(cmd, "stall") == 0) {
        if (!parse_u32(arg, SIM_MAX_STALL_MS, &value) || (value == 0u)) {
            reply("ERR", "usage: stall <ms> (1..600000)");
            return;
        }
        if (!g_sim.running) {
            reply("ERR", "node not running (no client connected)");
            return;
        }
        g_sim.stalled = true;
        g_sim.stall_end_ms = sim_real_ms() + value;
        fprintf(stderr, "pedal-node-sim: loop stalled for %" PRIu32 " ms\n", value);
        reply("OK", "stall");
    } else if (strcmp(cmd, "reset") == 0) {
        if (arg != NULL) {
            reply("ERR", "usage: reset");
            return;
        }
        if (!g_sim.running) {
            reply("ERR", "node not running (no client connected)");
            return;
        }
        sim_boot(PN_RESET_POWER_ON);
        reply("OK", "reset");
    } else if (strcmp(cmd, "stats") == 0) {
        print_stats();
        reply("OK", "stats");
    } else if (strcmp(cmd, "quit") == 0) {
        g_sim.quit = true;
        reply("OK", "quit");
    } else {
        reply("ERR", "unknown command (clutch|stop|aux 0|1, stall <ms>, reset, stats, quit)");
    }
}

static void feed_stdin(const char *data, size_t len)
{
    size_t i;

    for (i = 0u; i < len; i++) {
        if (data[i] == '\n') {
            if (g_sim.line_overflow) {
                reply("ERR", "line too long");
            } else {
                g_sim.line[g_sim.line_len] = '\0';
                handle_command(g_sim.line);
            }
            g_sim.line_len = 0u;
            g_sim.line_overflow = false;
        } else if (g_sim.line_len < (SIM_LINE_MAX - 1u)) {
            g_sim.line[g_sim.line_len] = data[i];
            g_sim.line_len++;
        } else {
            g_sim.line_overflow = true;
        }
    }
}

/* ------------------------------------------------------------------------ */
/* Sockets                                                                   */
/* ------------------------------------------------------------------------ */

static bool set_nonblocking(int fd)
{
    const int flags = fcntl(fd, F_GETFL, 0);

    return (flags >= 0) && (fcntl(fd, F_SETFL, flags | O_NONBLOCK) == 0);
}

/* Returns the listening socket and stores the bound port, or -1. */
static int open_listener(uint16_t port, uint16_t *bound_port)
{
    struct sockaddr_in addr;
    socklen_t addr_len = (socklen_t)sizeof addr;
    const int one = 1;
    const int fd = socket(AF_INET, SOCK_STREAM, 0);

    if (fd < 0) {
        perror("pedal-node-sim: socket");
        return -1;
    }
    (void)setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &one, (socklen_t)sizeof one);
    memset(&addr, 0, sizeof addr);
    addr.sin_family = AF_INET;
    addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK); /* never reachable from outside */
    addr.sin_port = htons(port);
    if ((bind(fd, (struct sockaddr *)&addr, (socklen_t)sizeof addr) != 0) ||
        (listen(fd, 1) != 0) ||
        (getsockname(fd, (struct sockaddr *)&addr, &addr_len) != 0) || !set_nonblocking(fd)) {
        perror("pedal-node-sim: cannot listen on 127.0.0.1");
        close(fd);
        return -1;
    }
    *bound_port = ntohs(addr.sin_port);
    return fd;
}

static void accept_client(void)
{
    const int one = 1;
    const int fd = accept(g_sim.listen_fd, NULL, NULL);

    if (fd < 0) {
        return; /* the connection went away before it was accepted */
    }
    if (!set_nonblocking(fd)) {
        close(fd);
        return;
    }
    (void)setsockopt(fd, IPPROTO_TCP, TCP_NODELAY, &one, (socklen_t)sizeof one);
    g_sim.client_fd = fd;
    g_sim.client_lost = false;
    fprintf(stderr, "pedal-node-sim: client connected\n");
    /* Plugging the cable in powers the node. */
    sim_boot(PN_RESET_POWER_ON);
}

static void read_client(void)
{
    uint8_t buf[1024];
    size_t room = SIM_RX_FIFO_SIZE - g_sim.rx_count;
    ssize_t n;
    size_t i;

    if (room > sizeof buf) {
        room = sizeof buf;
    }
    if (room == 0u) {
        return;
    }
    n = recv(g_sim.client_fd, buf, room, 0);
    if (n == 0) {
        g_sim.client_lost = true;
        return;
    }
    if (n < 0) {
        if ((errno != EAGAIN) && (errno != EWOULDBLOCK) && (errno != EINTR)) {
            g_sim.client_lost = true;
        }
        return;
    }
    for (i = 0u; i < (size_t)n; i++) {
        g_sim.rx_fifo[(g_sim.rx_head + g_sim.rx_count) % SIM_RX_FIFO_SIZE] = buf[i];
        g_sim.rx_count++;
    }
}

/* ------------------------------------------------------------------------ */
/* Main                                                                      */
/* ------------------------------------------------------------------------ */

static void on_signal(int signo)
{
    (void)signo;
    g_stop_requested = 1;
}

static void usage(FILE *out)
{
    fputs(
        "usage: pedal-node-sim <port> [options]\n"
        "\n"
        "Runs the peripheral node firmware against the real clock and serves its\n"
        "serial line on TCP 127.0.0.1:<port> (0 = any free port). Prints\n"
        "\"LISTENING 127.0.0.1 <port>\" on stdout when ready. One client at a time;\n"
        "the node boots when a client connects and is powered off when it leaves.\n"
        "\n"
        "options:\n"
        "  --no-stdin             do not read commands from stdin (run until SIGTERM)\n"
        "  --hw-rev N             hw_rev reported in HELLO (0..255, default 1)\n"
        "  --serial N             device_serial reported in HELLO (default 1)\n"
        "  --watchdog-ms N        simulated watchdog timeout, 0 = disabled (default 1000)\n"
        "  --uptime-offset-ms N   start value of the millisecond counter (default 0)\n"
        "\n"
        "commands on stdin, one per line (each answered with \"OK ...\" or \"ERR ...\"):\n"
        "  clutch 0|1   release / press the clutch pedal\n"
        "  aux 0|1      release / press the auxiliary pedal\n"
        "  stop 0|1     release / press the stop button (1 opens the loop)\n"
        "  stall <ms>   the firmware loop stops running for <ms> (watchdog test)\n"
        "  reset        power-on reset of the node\n"
        "  stats        print a STATS line with the counters of the node\n"
        "  quit         exit (end of input does the same)\n",
        out);
}

int main(int argc, char **argv)
{
    struct sigaction sa;
    uint32_t value = 0u;
    uint16_t port = 0u;
    int i;

    memset(&g_sim, 0, sizeof g_sim);
    g_sim.hw_rev = 1u;
    g_sim.device_serial = 1u;
    g_sim.wdt_timeout_ms = SIM_DEFAULT_WATCHDOG_MS;
    g_sim.read_stdin = true;
    g_sim.listen_fd = -1;
    g_sim.client_fd = -1;

    if ((argc >= 2) && ((strcmp(argv[1], "--help") == 0) || (strcmp(argv[1], "-h") == 0))) {
        usage(stdout);
        return 0;
    }
    if ((argc < 2) || !parse_u32(argv[1], 65535u, &value)) {
        usage(stderr);
        return 2;
    }
    port = (uint16_t)value;
    for (i = 2; i < argc; i++) {
        const char *opt = argv[i];
        const char *arg = ((i + 1) < argc) ? argv[i + 1] : NULL;

        if (strcmp(opt, "--no-stdin") == 0) {
            g_sim.read_stdin = false;
        } else if ((strcmp(opt, "--hw-rev") == 0) && parse_u32(arg, 255u, &value)) {
            g_sim.hw_rev = (uint8_t)value;
            i++;
        } else if ((strcmp(opt, "--serial") == 0) && parse_u32(arg, UINT32_MAX, &value)) {
            g_sim.device_serial = value;
            i++;
        } else if ((strcmp(opt, "--watchdog-ms") == 0) && parse_u32(arg, 3600000u, &value)) {
            g_sim.wdt_timeout_ms = value;
            i++;
        } else if ((strcmp(opt, "--uptime-offset-ms") == 0) &&
                   parse_u32(arg, UINT32_MAX, &value)) {
            g_sim.uptime_offset_ms = value;
            i++;
        } else {
            fprintf(stderr, "pedal-node-sim: bad option or value: %s\n", opt);
            usage(stderr);
            return 2;
        }
    }

    memset(&sa, 0, sizeof sa);
    sa.sa_handler = on_signal;
    sigemptyset(&sa.sa_mask);
    (void)sigaction(SIGINT, &sa, NULL);
    (void)sigaction(SIGTERM, &sa, NULL);
    sa.sa_handler = SIG_IGN;
    (void)sigaction(SIGPIPE, &sa, NULL);

    g_sim.listen_fd = open_listener(port, &port);
    if (g_sim.listen_fd < 0) {
        return 1;
    }
    printf("LISTENING 127.0.0.1 %u\n", (unsigned)port);
    fflush(stdout);

    while ((g_stop_requested == 0) && !g_sim.quit) {
        struct pollfd fds[3];
        nfds_t nfds = 0;
        int listen_slot = -1;
        int stdin_slot = -1;
        int client_slot = -1;
        int ready;

        if (g_sim.client_fd < 0) {
            listen_slot = (int)nfds;
            fds[nfds].fd = g_sim.listen_fd;
            fds[nfds].events = POLLIN;
            fds[nfds].revents = 0;
            nfds++;
        } else if (g_sim.rx_count < SIM_RX_FIFO_SIZE) {
            client_slot = (int)nfds;
            fds[nfds].fd = g_sim.client_fd;
            fds[nfds].events = POLLIN;
            fds[nfds].revents = 0;
            nfds++;
        }
        if (g_sim.read_stdin) {
            stdin_slot = (int)nfds;
            fds[nfds].fd = STDIN_FILENO;
            fds[nfds].events = POLLIN;
            fds[nfds].revents = 0;
            nfds++;
        }

        if (g_sim.running) {
            /* Sleep until the next millisecond of the node, then look at the
             * inputs without waiting. */
            const uint64_t next_ns =
                g_sim.boot_ns + ((sim_real_ms() + 1u) * UINT64_C(1000000));
            struct timespec until;

            until.tv_sec = (time_t)(next_ns / UINT64_C(1000000000));
            until.tv_nsec = (long)(next_ns % UINT64_C(1000000000));
            (void)clock_nanosleep(CLOCK_MONOTONIC, TIMER_ABSTIME, &until, NULL);
            ready = poll(fds, nfds, 0);
        } else {
            ready = poll(fds, nfds, SIM_IDLE_POLL_MS);
        }
        if (ready < 0) {
            if (errno == EINTR) {
                continue;
            }
            perror("pedal-node-sim: poll");
            break;
        }

        if ((stdin_slot >= 0) && (fds[stdin_slot].revents != 0)) {
            char buf[256];
            const ssize_t n = read(STDIN_FILENO, buf, sizeof buf);

            if (n > 0) {
                feed_stdin(buf, (size_t)n);
            } else if ((n == 0) || (errno != EINTR)) {
                g_sim.quit = true; /* end of input: whoever drove us is gone */
            }
        }
        if ((listen_slot >= 0) && ((fds[listen_slot].revents & POLLIN) != 0)) {
            accept_client();
        }
        if ((client_slot >= 0) && (fds[client_slot].revents != 0)) {
            read_client();
        }

        if (g_sim.running && !g_sim.client_lost) {
            sim_run_due_ticks();
        }
        if (g_sim.client_lost) {
            sim_drop_client("connection closed");
        }
    }

    sim_drop_client("simulator exiting");
    close(g_sim.listen_fd);
    return 0;
}
