/*
 * Integration test of pedal-node-sim: starts the simulator, connects to it
 * by TCP as the host would, and checks the protocol end to end against the
 * real clock (HELLO, STATUS cadence, HOST_HEARTBEAT, input EVENTs injected
 * through the stdin commands, host_timeout, watchdog reset, reconnection).
 *
 *     test_sim_tcp <path to pedal-node-sim>
 *
 * Real time is involved, so every wait has a generous timeout and the
 * timing checks are loose bounds; the exact timing of the firmware is
 * checked in simulated time by test_node and test_node_timing. POSIX only.
 */
#define _POSIX_C_SOURCE 200809L

#include <arpa/inet.h>
#include <errno.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <poll.h>
#include <signal.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/types.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#include "pn_node.h"
#include "pn_protocol.h"
#include "pn_test.h"

#define WAIT_MS 5000
#define FRAME_QUEUE_SIZE 1024u
#define TEST_HW_REV 2u
#define TEST_SERIAL 305419896u /* 0x12345678 */

typedef struct {
    pn_frame_t frame;
    uint64_t rx_ms; /* client clock when the frame was decoded */
} rx_item_t;

typedef struct {
    bool ready;
    pid_t pid;
    int to_child;   /* stdin of the simulator */
    int from_child; /* stdout of the simulator */
    unsigned port;
    int sock;

    /* Host side of the link. */
    pn_rx_t rx;
    unsigned long rejects;
    bool have_first_byte; /* of this connection */
    uint8_t first_byte;
    rx_item_t queue[FRAME_QUEUE_SIZE];
    size_t q_head;
    size_t q_count;
    unsigned long q_overflows;

    /* Heartbeat generator (10 Hz while enabled). */
    bool heartbeat_on;
    uint8_t host_state;
    uint16_t host_seq;
    uint64_t last_heartbeat_ms;

    /* Invariants over everything received. */
    bool expect_boot;
    bool have_seq;
    uint16_t last_seq;
    unsigned long seq_breaks;
    unsigned long boots;
    unsigned long unexpected_boots;
    bool have_status;
    uint32_t last_status_uptime;
    unsigned long status_frames;
    unsigned long status_exact_20;
    unsigned long status_too_close;
    uint64_t last_frame_ms;

    /* Lines from the simulator's stdout. */
    char out_buf[512];
    size_t out_len;
    char last_stats[512];
} peer_t;

static peer_t g_peer;

static uint64_t now_ms(void)
{
    struct timespec ts;

    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0) {
        return 0u;
    }
    return ((uint64_t)ts.tv_sec * 1000u) + ((uint64_t)ts.tv_nsec / 1000000u);
}

/* ------------------------------------------------------------------------ */
/* Simulator process                                                         */
/* ------------------------------------------------------------------------ */

/* Reads one line of the simulator's stdout (without the newline). */
static bool child_read_line(peer_t *p, char *line, size_t cap, int timeout_ms)
{
    const uint64_t deadline = now_ms() + (uint64_t)timeout_ms;

    for (;;) {
        char *nl = memchr(p->out_buf, '\n', p->out_len);
        struct pollfd pfd;
        uint64_t now;
        size_t used;
        ssize_t n;

        if (nl != NULL) {
            const size_t len = (size_t)(nl - p->out_buf);
            const size_t copy = (len < (cap - 1u)) ? len : (cap - 1u);

            memcpy(line, p->out_buf, copy);
            line[copy] = '\0';
            p->out_len -= len + 1u;
            memmove(p->out_buf, nl + 1, p->out_len);
            return true;
        }
        now = now_ms();
        if (now >= deadline) {
            return false;
        }
        pfd.fd = p->from_child;
        pfd.events = POLLIN;
        pfd.revents = 0;
        if (poll(&pfd, 1, (int)(deadline - now)) <= 0) {
            continue;
        }
        /* The length is taken into a local after the last call that could
         * touch *p, so that the bound of the read is evident. */
        used = p->out_len;
        if (used >= sizeof p->out_buf) {
            used = 0u; /* a line longer than the buffer: drop it */
        }
        n = read(p->from_child, &p->out_buf[used], sizeof p->out_buf - used);
        if (n <= 0) {
            return false;
        }
        p->out_len = used + (size_t)n;
    }
}

static bool peer_connect(peer_t *p)
{
    struct sockaddr_in addr;
    const int one = 1;

    p->sock = socket(AF_INET, SOCK_STREAM, 0);
    if (p->sock < 0) {
        return false;
    }
    memset(&addr, 0, sizeof addr);
    addr.sin_family = AF_INET;
    addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    addr.sin_port = htons((uint16_t)p->port);
    if (connect(p->sock, (struct sockaddr *)&addr, (socklen_t)sizeof addr) != 0) {
        close(p->sock);
        p->sock = -1;
        return false;
    }
    (void)setsockopt(p->sock, IPPROTO_TCP, TCP_NODELAY, &one, (socklen_t)sizeof one);

    /* A new connection is a new boot of the node. */
    pn_rx_init(&p->rx, PN_RECEIVER_HOST);
    p->have_first_byte = false;
    p->q_head = 0u;
    p->q_count = 0u;
    p->expect_boot = true;
    p->heartbeat_on = false;
    p->last_frame_ms = now_ms();
    return true;
}

static bool peer_start(peer_t *p, const char *exe)
{
    int in_pipe[2];
    int out_pipe[2];
    char line[128];
    char hw_rev[16];
    char serial[16];

    memset(p, 0, sizeof *p);
    p->sock = -1;
    p->to_child = -1;
    p->from_child = -1;
    (void)snprintf(hw_rev, sizeof hw_rev, "%u", (unsigned)TEST_HW_REV);
    (void)snprintf(serial, sizeof serial, "%lu", (unsigned long)TEST_SERIAL);

    if (pipe(in_pipe) != 0) {
        return false;
    }
    if (pipe(out_pipe) != 0) {
        close(in_pipe[0]);
        close(in_pipe[1]);
        return false;
    }
    p->pid = fork();
    if (p->pid < 0) {
        return false;
    }
    if (p->pid == 0) {
        char *args[8];

        args[0] = (char *)exe;
        args[1] = (char *)"0";
        args[2] = (char *)"--hw-rev";
        args[3] = hw_rev;
        args[4] = (char *)"--serial";
        args[5] = serial;
        args[6] = NULL;
        (void)dup2(in_pipe[0], STDIN_FILENO);
        (void)dup2(out_pipe[1], STDOUT_FILENO);
        close(in_pipe[0]);
        close(in_pipe[1]);
        close(out_pipe[0]);
        close(out_pipe[1]);
        execv(exe, args);
        _exit(127);
    }
    close(in_pipe[0]);
    close(out_pipe[1]);
    p->to_child = in_pipe[1];
    p->from_child = out_pipe[0];

    if (!child_read_line(p, line, sizeof line, WAIT_MS)) {
        fprintf(stderr, "test_sim_tcp: no LISTENING line from %s\n", exe);
        return false;
    }
    if (sscanf(line, "LISTENING 127.0.0.1 %u", &p->port) != 1) {
        fprintf(stderr, "test_sim_tcp: unexpected first line: %s\n", line);
        return false;
    }
    printf("  simulator pid %ld listening on port %u\n", (long)p->pid, p->port);
    return peer_connect(p);
}

static void peer_kill(peer_t *p)
{
    if (p->pid > 0) {
        (void)kill(p->pid, SIGKILL);
        (void)waitpid(p->pid, NULL, 0);
        p->pid = 0;
    }
}

/* Sends one command line and checks the simulator's answer. */
static void command(peer_t *p, const char *text, const char *expected_reply)
{
    char line[480]; /* shorter than last_stats, which gets one more byte */
    char out[160];
    const int len = snprintf(out, sizeof out, "%s\n", text);

    PN_CHECK(write(p->to_child, out, (size_t)len) == (ssize_t)len);
    for (;;) {
        if (!child_read_line(p, line, sizeof line, WAIT_MS)) {
            fprintf(stderr, "test_sim_tcp: no answer to command '%s'\n", text);
            PN_FAIL("expected: the simulator answered the command");
            return;
        }
        if (strncmp(line, "STATS ", 6u) == 0) {
            (void)snprintf(p->last_stats, sizeof p->last_stats, "%s ", line);
            continue;
        }
        break;
    }
    if (strcmp(line, expected_reply) != 0) {
        fprintf(stderr, "test_sim_tcp: command '%s' answered '%s', expected '%s'\n", text, line,
                expected_reply);
    }
    PN_CHECK(strcmp(line, expected_reply) == 0);
}

/* ------------------------------------------------------------------------ */
/* Link                                                                      */
/* ------------------------------------------------------------------------ */

static void send_bytes(peer_t *p, const uint8_t *data, size_t len)
{
    size_t done = 0u;

    while (done < len) {
        const ssize_t n = send(p->sock, data + done, len - done, MSG_NOSIGNAL);

        if (n <= 0) {
            PN_FAIL("expected: send to the simulator worked");
            return;
        }
        done += (size_t)n;
    }
}

static void send_frame(peer_t *p, const pn_frame_t *frame)
{
    uint8_t wire[PN_MAX_WIRE_FRAME_SIZE];
    const size_t n = pn_frame_encode_wire(frame, wire, sizeof wire);

    PN_CHECK(n > 0u);
    send_bytes(p, wire, n);
}

static void send_heartbeat(peer_t *p)
{
    pn_frame_t f;

    memset(&f, 0, sizeof f);
    f.type = (uint8_t)PN_FRAME_HOST_HEARTBEAT;
    f.seq = p->host_seq;
    f.payload.host_heartbeat.host_state = p->host_state;
    p->host_seq = (uint16_t)(p->host_seq + 1u);
    p->last_heartbeat_ms = now_ms();
    send_frame(p, &f);
}

/* Invariants that hold for every frame of one boot of the node. */
static void observe(peer_t *p, const pn_frame_t *f, uint64_t rx_ms)
{
    const bool is_boot_hello = (f->type == PN_FRAME_HELLO) && (f->seq == 0u);

    if (is_boot_hello) {
        if (p->expect_boot) {
            p->boots++;
        } else {
            p->unexpected_boots++;
        }
        p->expect_boot = false;
        p->have_status = false;
    } else if (p->have_seq && ((uint16_t)(f->seq - p->last_seq) != 1u)) {
        p->seq_breaks++;
    }
    p->have_seq = true;
    p->last_seq = f->seq;
    p->last_frame_ms = rx_ms;

    if (f->type == PN_FRAME_STATUS) {
        const uint32_t up = f->payload.status.uptime_ms;

        if (p->have_status) {
            const uint32_t gap = (uint32_t)(up - p->last_status_uptime);

            if (gap == PN_STATUS_PERIOD_MS) {
                p->status_exact_20++;
            } else if (gap < PN_STATUS_PERIOD_MS) {
                p->status_too_close++;
            }
        }
        p->have_status = true;
        p->last_status_uptime = up;
        p->status_frames++;
    }
}

/* Lets real time pass for up to timeout_ms: keeps the heartbeat going and
 * decodes whatever arrives. Returns early when frames are queued. */
static void pump(peer_t *p, int timeout_ms)
{
    const uint64_t deadline = now_ms() + (uint64_t)timeout_ms;

    for (;;) {
        uint8_t buf[512];
        struct pollfd pfd;
        uint64_t now = now_ms();
        ssize_t n;
        ssize_t i;
        int wait_ms;

        if (p->heartbeat_on && ((now - p->last_heartbeat_ms) >= 100u)) {
            send_heartbeat(p);
        }
        if ((p->q_count > 0u) || (now >= deadline)) {
            return;
        }
        wait_ms = (int)(deadline - now);
        if (wait_ms > 10) {
            wait_ms = 10;
        }
        pfd.fd = p->sock;
        pfd.events = POLLIN;
        pfd.revents = 0;
        if (poll(&pfd, 1, wait_ms) <= 0) {
            continue;
        }
        n = recv(p->sock, buf, sizeof buf, 0);
        if (n <= 0) {
            PN_FAIL("expected: the simulator kept the connection open");
            return;
        }
        now = now_ms();
        if (!p->have_first_byte) {
            p->have_first_byte = true;
            p->first_byte = buf[0];
        }
        for (i = 0; i < n; i++) {
            pn_frame_t frame;
            pn_reject_t reason = PN_REJECT_NONE;
            const pn_rx_result_t r = pn_rx_push(&p->rx, buf[i], &frame, &reason);

            if (r == PN_RX_REJECT) {
                p->rejects++;
            } else if (r == PN_RX_FRAME) {
                observe(p, &frame, now);
                if (p->q_count < FRAME_QUEUE_SIZE) {
                    rx_item_t *slot = &p->queue[(p->q_head + p->q_count) % FRAME_QUEUE_SIZE];

                    slot->frame = frame;
                    slot->rx_ms = now;
                    p->q_count++;
                } else {
                    p->q_overflows++;
                }
            }
        }
    }
}

/* Next received frame, in order. */
static bool next_frame(peer_t *p, rx_item_t *out, int timeout_ms)
{
    const uint64_t deadline = now_ms() + (uint64_t)timeout_ms;

    while (p->q_count == 0u) {
        const uint64_t now = now_ms();

        if (now >= deadline) {
            return false;
        }
        pump(p, (int)(deadline - now));
    }
    *out = p->queue[p->q_head];
    p->q_head = (p->q_head + 1u) % FRAME_QUEUE_SIZE;
    p->q_count--;
    return true;
}

typedef bool (*frame_pred_t)(const pn_frame_t *frame, uint32_t arg);

/* Consumes frames until one satisfies the predicate. */
static bool wait_for(peer_t *p, frame_pred_t pred, uint32_t arg, rx_item_t *out, int timeout_ms)
{
    const uint64_t deadline = now_ms() + (uint64_t)timeout_ms;

    for (;;) {
        const uint64_t now = now_ms();

        if ((now >= deadline) || !next_frame(p, out, (int)(deadline - now))) {
            return false;
        }
        if (pred(&out->frame, arg)) {
            return true;
        }
    }
}

static bool is_event(const pn_frame_t *f, uint32_t code)
{
    return (f->type == PN_FRAME_EVENT) && (f->payload.event.event_code == code);
}

static bool is_hello(const pn_frame_t *f, uint32_t unused)
{
    (void)unused;
    return f->type == PN_FRAME_HELLO;
}

/* STATUS whose (flags, led_state, inputs) equal the packed argument. */
#define STATUS_IS(flags, led, inputs) \
    (((uint32_t)(flags) << 16) | ((uint32_t)(led) << 8) | (uint32_t)(inputs))

static bool is_status(const pn_frame_t *f, uint32_t packed)
{
    return (f->type == PN_FRAME_STATUS) &&
           (f->payload.status.flags == (uint8_t)(packed >> 16)) &&
           (f->payload.status.led_state == (uint8_t)(packed >> 8)) &&
           (f->payload.status.inputs == (uint8_t)packed);
}

static bool is_status_with_host_timeout(const pn_frame_t *f, uint32_t unused)
{
    (void)unused;
    return (f->type == PN_FRAME_STATUS) &&
           ((f->payload.status.flags & PN_FLAG_HOST_TIMEOUT) != 0u);
}

/* ------------------------------------------------------------------------ */
/* Scenario (the tests run in this order on one simulator process)           */
/* ------------------------------------------------------------------------ */

#define REQUIRE_SIM()                                        \
    do {                                                     \
        if (!g_peer.ready) {                                 \
            PN_FAIL("expected: the simulator is running");           \
            return;                                          \
        }                                                    \
    } while (0)

static void test_boot_frames_on_connect(void)
{
    rx_item_t it;

    REQUIRE_SIM();
    /* First frame: HELLO with seq 0 and the identity given on the command
     * line. */
    PN_CHECK(next_frame(&g_peer, &it, WAIT_MS));
    /* The very first byte is a frame delimiter: it closes whatever the
     * previous life of the node may have left unfinished on the line. */
    PN_CHECK(g_peer.have_first_byte);
    PN_CHECK_EQ(g_peer.first_byte, PN_FRAME_DELIMITER);
    PN_CHECK_EQ(it.frame.type, PN_FRAME_HELLO);
    PN_CHECK_EQ(it.frame.seq, 0u);
    PN_CHECK_EQ(it.frame.payload.hello.fw_major, PN_FW_VERSION_MAJOR);
    PN_CHECK_EQ(it.frame.payload.hello.fw_minor, PN_FW_VERSION_MINOR);
    PN_CHECK_EQ(it.frame.payload.hello.fw_patch, PN_FW_VERSION_PATCH);
    PN_CHECK_EQ(it.frame.payload.hello.hw_rev, TEST_HW_REV);
    PN_CHECK_EQ(it.frame.payload.hello.device_serial, TEST_SERIAL);

    /* Second frame: the boot EVENT, in the safe initial state. */
    PN_CHECK(next_frame(&g_peer, &it, WAIT_MS));
    PN_CHECK_EQ(it.frame.type, PN_FRAME_EVENT);
    PN_CHECK_EQ(it.frame.seq, 1u);
    PN_CHECK_EQ(it.frame.payload.event.event_code, PN_EVENT_BOOT);
    PN_CHECK_EQ(it.frame.payload.event.inputs, PN_INPUT_STOP_ASSERTED);
    PN_CHECK_EQ(it.frame.payload.event.flags, PN_FLAG_HOST_TIMEOUT);
    PN_CHECK(it.frame.payload.event.uptime_ms < 1000u);

    /* Then STATUS, with host_timeout because nobody has sent a heartbeat. */
    PN_CHECK(next_frame(&g_peer, &it, WAIT_MS));
    PN_CHECK_EQ(it.frame.type, PN_FRAME_STATUS);
    PN_CHECK_EQ(it.frame.seq, 2u);
    PN_CHECK_EQ(it.frame.payload.status.flags, PN_FLAG_HOST_TIMEOUT);
    PN_CHECK_EQ(it.frame.payload.status.led_state, PN_LED_STOPPED_OR_FAULT);

    /* The stop button is not pressed: released on the 50th sample after
     * boot, i.e. not before 50 ms. */
    PN_CHECK(wait_for(&g_peer, is_event, PN_EVENT_STOP_RELEASED, &it, WAIT_MS));
    PN_CHECK(it.frame.payload.event.uptime_ms >= 50u);
    PN_CHECK_EQ(it.frame.payload.event.inputs, 0u);
}

static void test_heartbeat_clears_host_timeout(void)
{
    rx_item_t it;

    REQUIRE_SIM();
    g_peer.host_state = (uint8_t)PN_HOST_SESSION_ACTIVE;
    g_peer.heartbeat_on = true;
    send_heartbeat(&g_peer);
    /* flags 0, LED idle (session active, clutch released), no inputs. */
    PN_CHECK(wait_for(&g_peer, is_status, STATUS_IS(0u, PN_LED_IDLE, 0u), &it, WAIT_MS));
}

static void test_status_rate_follows_the_real_clock(void)
{
    const unsigned long status_before = g_peer.status_frames;
    const uint64_t start = now_ms();
    unsigned long received;
    rx_item_t it;

    REQUIRE_SIM();
    while ((now_ms() - start) < 1000u) {
        (void)next_frame(&g_peer, &it, 50);
    }
    received = g_peer.status_frames - status_before;
    printf("  %lu STATUS frames in 1000 ms of real time (nominal 50)\n", received);
    /* Loose bounds: the exact period is checked in simulated time. */
    PN_CHECK(received >= 35u);
    PN_CHECK(received <= 65u);
}

static void test_inputs_produce_events(void)
{
    rx_item_t it;
    uint32_t asserted_at;

    REQUIRE_SIM();
    command(&g_peer, "clutch 1", "OK clutch 1");
    PN_CHECK(wait_for(&g_peer, is_event, PN_EVENT_CLUTCH_DOWN, &it, WAIT_MS));
    PN_CHECK_EQ(it.frame.payload.event.inputs, PN_INPUT_CLUTCH_PRESSED);
    PN_CHECK_EQ(it.frame.payload.event.flags, 0u);
    PN_CHECK(wait_for(&g_peer, is_status,
                      STATUS_IS(0u, PN_LED_ENGAGED, PN_INPUT_CLUTCH_PRESSED), &it, WAIT_MS));

    command(&g_peer, "aux 1", "OK aux 1");
    PN_CHECK(wait_for(&g_peer, is_event, PN_EVENT_AUX_DOWN, &it, WAIT_MS));
    PN_CHECK_EQ(it.frame.payload.event.inputs, PN_INPUT_CLUTCH_PRESSED | PN_INPUT_AUX_PRESSED);

    /* Stop pressed: asserted at once, LED to "stopped or fault". */
    command(&g_peer, "stop 1", "OK stop 1");
    PN_CHECK(wait_for(&g_peer, is_event, PN_EVENT_STOP_ASSERTED, &it, WAIT_MS));
    PN_CHECK_EQ(it.frame.payload.event.inputs,
                PN_INPUT_CLUTCH_PRESSED | PN_INPUT_AUX_PRESSED | PN_INPUT_STOP_ASSERTED);
    asserted_at = it.frame.payload.event.uptime_ms;
    PN_CHECK(wait_for(&g_peer, is_status,
                      STATUS_IS(0u, PN_LED_STOPPED_OR_FAULT,
                                PN_INPUT_CLUTCH_PRESSED | PN_INPUT_AUX_PRESSED |
                                    PN_INPUT_STOP_ASSERTED),
                      &it, WAIT_MS));

    /* Stop released: the EVENT comes no sooner than 50 ms later. */
    command(&g_peer, "stop 0", "OK stop 0");
    PN_CHECK(wait_for(&g_peer, is_event, PN_EVENT_STOP_RELEASED, &it, WAIT_MS));
    PN_CHECK((uint32_t)(it.frame.payload.event.uptime_ms - asserted_at) >= 50u);

    command(&g_peer, "aux 0", "OK aux 0");
    PN_CHECK(wait_for(&g_peer, is_event, PN_EVENT_AUX_UP, &it, WAIT_MS));
    command(&g_peer, "clutch 0", "OK clutch 0");
    PN_CHECK(wait_for(&g_peer, is_event, PN_EVENT_CLUTCH_UP, &it, WAIT_MS));
    PN_CHECK_EQ(it.frame.payload.event.inputs, 0u);
    PN_CHECK(wait_for(&g_peer, is_status, STATUS_IS(0u, PN_LED_IDLE, 0u), &it, WAIT_MS));

    /* Bad commands are refused, not guessed. */
    command(&g_peer, "clutch 2", "ERR usage: clutch 0|1");
}

/* HELLO frames among everything received during duration_ms. */
static unsigned count_hellos_for(peer_t *p, int duration_ms)
{
    const uint64_t deadline = now_ms() + (uint64_t)duration_ms;
    unsigned count = 0u;

    for (;;) {
        const uint64_t now = now_ms();
        rx_item_t it;

        if (now >= deadline) {
            return count;
        }
        if (next_frame(p, &it, (int)(deadline - now)) && (it.frame.type == PN_FRAME_HELLO)) {
            count++;
        }
    }
}

static void test_garbage_then_hello_request(void)
{
    uint8_t noise[51];
    uint8_t wire[PN_MAX_WIRE_FRAME_SIZE];
    uint8_t burst[3u * PN_MAX_WIRE_FRAME_SIZE];
    pn_frame_t f;
    rx_item_t it;
    size_t n;
    size_t burst_len = 0u;
    unsigned k;

    REQUIRE_SIM();
    /* 50 bytes of noise and a delimiter (overflow), a heartbeat with a
     * damaged CRC, and a frame that only a node may send. */
    memset(noise, 0x5A, sizeof noise);
    noise[50] = 0x00u;
    send_bytes(&g_peer, noise, sizeof noise);

    memset(&f, 0, sizeof f);
    f.type = (uint8_t)PN_FRAME_HOST_HEARTBEAT;
    f.payload.host_heartbeat.host_state = (uint8_t)PN_HOST_FAULT;
    n = pn_frame_encode_wire(&f, wire, sizeof wire);
    wire[n - 2u] = (uint8_t)(wire[n - 2u] ^ 0x01u);
    if (wire[n - 2u] == 0x00u) {
        wire[n - 2u] = 0x03u; /* keep it a single frame */
    }
    send_bytes(&g_peer, wire, n);

    memset(&f, 0, sizeof f);
    f.type = (uint8_t)PN_FRAME_STATUS;
    send_frame(&g_peer, &f);

    /* The node is still there: it answers a HELLO request. */
    memset(&f, 0, sizeof f);
    f.type = (uint8_t)PN_FRAME_HELLO_REQ;
    send_frame(&g_peer, &f);
    PN_CHECK(wait_for(&g_peer, is_hello, 0u, &it, WAIT_MS));
    PN_CHECK(it.frame.seq != 0u);
    PN_CHECK_EQ(it.frame.payload.hello.device_serial, TEST_SERIAL);

    /* And it counted what it discarded (the damaged heartbeat, which said
     * "fault", did not reach the LED either). */
    command(&g_peer, "stats", "OK stats");
    PN_CHECK(strstr(g_peer.last_stats, " length_errors=1 ") != NULL);
    PN_CHECK(strstr(g_peer.last_stats, " crc_errors=1 ") != NULL);
    PN_CHECK(strstr(g_peer.last_stats, " type_errors=1 ") != NULL);
    PN_CHECK(strstr(g_peer.last_stats, " cobs_errors=0 ") != NULL);
    PN_CHECK(strstr(g_peer.last_stats, " led=1 ") != NULL);
    PN_CHECK(strstr(g_peer.last_stats, " tx_frames_dropped=0 ") != NULL);
    PN_CHECK(strstr(g_peer.last_stats, " tx_frames_stale=0 ") != NULL);

    /* Every valid request gets its own answer: three requests written at
     * once (they reach the node in one tick) give three HELLO frames. */
    PN_CHECK_EQ(count_hellos_for(&g_peer, 100), 0u);
    memset(&f, 0, sizeof f);
    f.type = (uint8_t)PN_FRAME_HELLO_REQ;
    for (k = 0u; k < 3u; k++) {
        f.seq = (uint16_t)(k + 1u);
        burst_len += pn_frame_encode_wire(&f, &burst[burst_len], sizeof burst - burst_len);
    }
    PN_CHECK_EQ(burst_len, 3u * 8u);
    send_bytes(&g_peer, burst, burst_len);
    PN_CHECK_EQ(count_hellos_for(&g_peer, 400), 3u);
}

static void test_host_timeout_and_recovery(void)
{
    uint64_t silent_since;
    uint64_t elapsed;
    rx_item_t it;

    REQUIRE_SIM();
    /* The host goes silent. */
    send_heartbeat(&g_peer);
    g_peer.heartbeat_on = false;
    silent_since = now_ms();
    PN_CHECK(wait_for(&g_peer, is_status_with_host_timeout, 0u, &it, WAIT_MS));
    elapsed = it.rx_ms - silent_since;
    printf("  host_timeout seen %lu ms after the last heartbeat (nominal 500)\n",
           (unsigned long)elapsed);
    PN_CHECK(elapsed >= 400u);
    PN_CHECK(elapsed <= 1500u);
    PN_CHECK_EQ(it.frame.payload.status.led_state, PN_LED_STOPPED_OR_FAULT);

    /* The host comes back. */
    g_peer.heartbeat_on = true;
    send_heartbeat(&g_peer);
    PN_CHECK(wait_for(&g_peer, is_status, STATUS_IS(0u, PN_LED_IDLE, 0u), &it, WAIT_MS));
}

static void test_watchdog_reset_after_a_stalled_loop(void)
{
    uint64_t last_before;
    bool got_hello = false;
    rx_item_t it;

    REQUIRE_SIM();
    /* The firmware loop stops for longer than the simulated watchdog
     * timeout (1000 ms). */
    g_peer.expect_boot = true;
    command(&g_peer, "stall 3000", "OK stall");
    last_before = now_ms();

    /* The frames sent before the stall are read first; then nothing arrives
     * until the node comes back through a watchdog reset: HELLO, seq 0... */
    while (next_frame(&g_peer, &it, WAIT_MS)) {
        if (it.frame.type == PN_FRAME_HELLO) {
            got_hello = true;
            break;
        }
        last_before = it.rx_ms;
    }
    PN_CHECK(got_hello);
    PN_CHECK_EQ(it.frame.seq, 0u);
    printf("  silence before the watchdog reset: %lu ms (timeout 1000)\n",
           (unsigned long)(it.rx_ms - last_before));
    PN_CHECK((it.rx_ms - last_before) >= 800u);
    PN_CHECK((it.rx_ms - last_before) <= 2500u);
    /* ...and a boot EVENT that says why. */
    PN_CHECK(next_frame(&g_peer, &it, WAIT_MS));
    PN_CHECK_EQ(it.frame.type, PN_FRAME_EVENT);
    PN_CHECK_EQ(it.frame.payload.event.event_code, PN_EVENT_BOOT);
    PN_CHECK_EQ(it.frame.payload.event.flags, PN_FLAG_WATCHDOG_RESET | PN_FLAG_HOST_TIMEOUT);
    PN_CHECK(it.frame.payload.event.uptime_ms < 1000u);

    /* With the host present the flag stays, alone, in every STATUS. */
    PN_CHECK(wait_for(&g_peer, is_status, STATUS_IS(PN_FLAG_WATCHDOG_RESET, PN_LED_IDLE, 0u),
                      &it, WAIT_MS));
}

static void test_reconnect_boots_the_node_again(void)
{
    rx_item_t it;

    REQUIRE_SIM();
    close(g_peer.sock);
    g_peer.sock = -1;
    PN_CHECK(peer_connect(&g_peer));
    if (g_peer.sock < 0) {
        g_peer.ready = false;
        return;
    }
    PN_CHECK(next_frame(&g_peer, &it, WAIT_MS));
    PN_CHECK_EQ(it.frame.type, PN_FRAME_HELLO);
    PN_CHECK_EQ(it.frame.seq, 0u);
    PN_CHECK(next_frame(&g_peer, &it, WAIT_MS));
    PN_CHECK_EQ(it.frame.type, PN_FRAME_EVENT);
    PN_CHECK_EQ(it.frame.payload.event.event_code, PN_EVENT_BOOT);
    /* A power-on this time: no watchdog flag. */
    PN_CHECK_EQ(it.frame.payload.event.flags, PN_FLAG_HOST_TIMEOUT);
    PN_CHECK_EQ(it.frame.payload.event.inputs, PN_INPUT_STOP_ASSERTED);
    PN_CHECK(wait_for(&g_peer, is_event, PN_EVENT_STOP_RELEASED, &it, WAIT_MS));
}

/* Value of one counter in the last STATS line, or -1. */
static long stats_value(const peer_t *p, const char *key)
{
    char pattern[64];
    const char *at;

    (void)snprintf(pattern, sizeof pattern, " %s=", key);
    at = strstr(p->last_stats, pattern);
    return (at == NULL) ? -1L : strtol(at + strlen(pattern), NULL, 10);
}

/*
 * The simulator process is held up for longer than its catch-up limit
 * (100 ms) but for less than the watchdog timeout: it must not replay the
 * lost ticks as if the node had sampled its inputs all along. The
 * millisecond counter jumps and the node treats it as a blind interval:
 * stop asserted again, with its EVENT, and released 50 ms later.
 */
static void test_held_up_simulator_is_a_blind_interval(void)
{
    struct timespec nap;
    uint64_t settle_until;
    uint32_t uptime_before;
    long gaps_before;
    rx_item_t it;

    REQUIRE_SIM();
    /* Settle: read what is pending, so that the last STATUS seen is recent. */
    settle_until = now_ms() + 60u;
    while (now_ms() < settle_until) {
        (void)next_frame(&g_peer, &it, 10);
    }
    command(&g_peer, "stats", "OK stats");
    gaps_before = stats_value(&g_peer, "sample_gaps");
    PN_CHECK(gaps_before >= 0L);
    PN_CHECK_EQ(stats_value(&g_peer, "inputs"), 0u);
    uptime_before = g_peer.last_status_uptime;

    PN_CHECK(kill(g_peer.pid, SIGSTOP) == 0);
    nap.tv_sec = 0;
    nap.tv_nsec = 300000000L;
    (void)nanosleep(&nap, NULL);
    PN_CHECK(kill(g_peer.pid, SIGCONT) == 0);

    PN_CHECK(wait_for(&g_peer, is_event, PN_EVENT_STOP_ASSERTED, &it, WAIT_MS));
    PN_CHECK_EQ(it.frame.payload.event.inputs, PN_INPUT_STOP_ASSERTED);
    printf("  node clock across a 300 ms hold-up of the process: +%lu ms since the last STATUS\n",
           (unsigned long)(it.frame.payload.event.uptime_ms - uptime_before));
    PN_CHECK((it.frame.payload.event.uptime_ms - uptime_before) >= 250u);
    PN_CHECK(wait_for(&g_peer, is_event, PN_EVENT_STOP_RELEASED, &it, WAIT_MS));
    command(&g_peer, "stats", "OK stats");
    PN_CHECK(stats_value(&g_peer, "sample_gaps") > gaps_before);
    PN_CHECK_EQ(stats_value(&g_peer, "tx_frames_dropped"), 0u);
}

static void test_link_invariants_and_quit(void)
{
    int status = 0;
    int waited_ms = 0;
    pid_t r = 0;

    REQUIRE_SIM();
    printf("  %lu STATUS frames in total, %lu of them exactly 20 ms after the previous one\n",
           g_peer.status_frames, g_peer.status_exact_20);
    /* TCP does not lose or damage bytes: every frame decoded, in order. */
    PN_CHECK_EQ(g_peer.rejects, 0u);
    PN_CHECK_EQ(g_peer.seq_breaks, 0u);
    PN_CHECK_EQ(g_peer.q_overflows, 0u);
    /* Three boots: first connection, watchdog reset, reconnection. */
    PN_CHECK_EQ(g_peer.boots, 3u);
    PN_CHECK_EQ(g_peer.unexpected_boots, 0u);
    /* STATUS is never early; it is late only if the simulator process was
     * held up, which must be the exception. */
    PN_CHECK_EQ(g_peer.status_too_close, 0u);
    /* Enough frames for the checks above to mean something: the rate test
     * alone asks for 35, and the other tests add at least as many. */
    PN_CHECK(g_peer.status_frames >= 70u);
    PN_CHECK((g_peer.status_exact_20 * 2u) > g_peer.status_frames);

    command(&g_peer, "quit", "OK quit");
    while (waited_ms < WAIT_MS) {
        struct timespec nap;

        r = waitpid(g_peer.pid, &status, WNOHANG);
        if (r != 0) {
            break;
        }
        nap.tv_sec = 0;
        nap.tv_nsec = 10000000L;
        (void)nanosleep(&nap, NULL);
        waited_ms += 10;
    }
    PN_CHECK_EQ(r, g_peer.pid);
    if (r == g_peer.pid) {
        g_peer.pid = 0;
        PN_CHECK(WIFEXITED(status));
        PN_CHECK_EQ(WEXITSTATUS(status), 0u);
    }
}

int main(int argc, char **argv)
{
    int result;

    if (argc != 2) {
        fprintf(stderr, "usage: test_sim_tcp <path to pedal-node-sim>\n");
        return 2;
    }
    (void)signal(SIGPIPE, SIG_IGN);
    /* Last resort against a hang: the default action of SIGALRM ends this
     * process, and the simulator exits when its stdin closes. */
    (void)alarm(100u);
    g_peer.ready = peer_start(&g_peer, argv[1]);
    if (!g_peer.ready) {
        fprintf(stderr, "test_sim_tcp: could not start or reach %s\n", argv[1]);
    }

    PN_RUN(test_boot_frames_on_connect);
    PN_RUN(test_heartbeat_clears_host_timeout);
    PN_RUN(test_status_rate_follows_the_real_clock);
    PN_RUN(test_inputs_produce_events);
    PN_RUN(test_garbage_then_hello_request);
    PN_RUN(test_host_timeout_and_recovery);
    PN_RUN(test_watchdog_reset_after_a_stalled_loop);
    PN_RUN(test_reconnect_boots_the_node_again);
    PN_RUN(test_held_up_simulator_is_a_blind_interval);
    PN_RUN(test_link_invariants_and_quit);

    result = pn_test_finish();
    peer_kill(&g_peer); /* only if it did not exit by itself */
    if (g_peer.sock >= 0) {
        close(g_peer.sock);
    }
    return result;
}
