#include "pn_test.h"

#include <stdio.h>
#include <string.h>

#define PN_TEST_MAX_REPORTED_FAILURES 25ul

static unsigned long g_tests;
static unsigned long g_checks;
static unsigned long g_failures;
static const char *g_current = "(none)";

static int report_failure(const char *file, int line)
{
    g_failures++;
    if (g_failures > PN_TEST_MAX_REPORTED_FAILURES) {
        if (g_failures == (PN_TEST_MAX_REPORTED_FAILURES + 1ul)) {
            printf("  (further failures are counted but not printed)\n");
        }
        return 0;
    }
    printf("  FAIL %s:%d in %s\n", file, line, g_current);
    return 1;
}

void pn_test_begin(const char *name)
{
    g_tests++;
    g_current = name;
    printf("[ RUN ] %s\n", name);
    fflush(stdout);
}

void pn_test_count_check(void)
{
    g_checks++;
}

void pn_test_fail(const char *file, int line, const char *expr)
{
    if (report_failure(file, line)) {
        printf("       check failed: %s\n", expr);
    }
}

void pn_test_fail_eq(const char *file, int line, const char *a_expr, const char *b_expr,
                     unsigned long a, unsigned long b)
{
    if (report_failure(file, line)) {
        printf("       %s == %s\n", a_expr, b_expr);
        printf("       left : %lu (0x%lX)\n", a, a);
        printf("       right: %lu (0x%lX)\n", b, b);
    }
}

static void print_hex(const char *label, const uint8_t *data, size_t len)
{
    size_t i;

    printf("       %s:", label);
    for (i = 0u; i < len; i++) {
        printf(" %02X", (unsigned)data[i]);
    }
    printf("\n");
}

void pn_test_check_mem(const char *file, int line, const char *a_expr, const char *b_expr,
                       const uint8_t *a, const uint8_t *b, size_t len)
{
    g_checks++;
    if ((len != 0u) && (memcmp(a, b, len) != 0)) {
        if (report_failure(file, line)) {
            printf("       bytes differ: %s vs %s (%lu bytes)\n", a_expr, b_expr,
                   (unsigned long)len);
            print_hex("left ", a, len);
            print_hex("right", b, len);
        }
    }
}

int pn_test_finish(void)
{
    printf("%lu tests, %lu checks, %lu failures\n", g_tests, g_checks, g_failures);
    if ((g_tests == 0ul) || (g_checks == 0ul)) {
        printf("RESULT: FAILED (nothing was checked)\n");
        return 1;
    }
    if (g_failures != 0ul) {
        printf("RESULT: FAILED\n");
        return 1;
    }
    printf("RESULT: PASSED\n");
    return 0;
}
