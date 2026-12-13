#ifndef PN_TEST_H
#define PN_TEST_H

/*
 * Minimal test harness (no external dependencies).
 *
 *     static void test_something(void) { PN_CHECK_EQ(1 + 1, 2); }
 *
 *     int main(void) {
 *         PN_RUN(test_something);
 *         return pn_test_finish();
 *     }
 *
 * A failed check is reported with file and line and the test continues; the
 * process exit code is non-zero if any check failed. The checks do not depend
 * on NDEBUG.
 */

#include <stddef.h>
#include <stdint.h>

void pn_test_begin(const char *name);
void pn_test_count_check(void);
void pn_test_fail(const char *file, int line, const char *expr);
void pn_test_fail_eq(const char *file, int line, const char *a_expr, const char *b_expr,
                     unsigned long a, unsigned long b);
void pn_test_check_mem(const char *file, int line, const char *a_expr, const char *b_expr,
                       const uint8_t *a, const uint8_t *b, size_t len);
/* Prints the summary and returns the process exit code. */
int pn_test_finish(void);

#define PN_RUN(fn)             \
    do {                       \
        pn_test_begin(#fn);    \
        fn();                  \
    } while (0)

#define PN_CHECK(cond)                                   \
    do {                                                 \
        pn_test_count_check();                           \
        if (!(cond)) {                                   \
            pn_test_fail(__FILE__, __LINE__, #cond);     \
        }                                                \
    } while (0)

/* Records a failure unconditionally (for branches that must not be reached). */
#define PN_FAIL(message)                                 \
    do {                                                 \
        pn_test_count_check();                           \
        pn_test_fail(__FILE__, __LINE__, (message));     \
    } while (0)

/* Compares two values as unsigned long (use only with non-negative values). */
#define PN_CHECK_EQ(a, b)                                                        \
    do {                                                                         \
        const unsigned long pn_test_a_ = (unsigned long)(a);                     \
        const unsigned long pn_test_b_ = (unsigned long)(b);                     \
        pn_test_count_check();                                                   \
        if (pn_test_a_ != pn_test_b_) {                                          \
            pn_test_fail_eq(__FILE__, __LINE__, #a, #b, pn_test_a_, pn_test_b_); \
        }                                                                        \
    } while (0)

#define PN_CHECK_MEM_EQ(a, b, len) pn_test_check_mem(__FILE__, __LINE__, #a, #b, (a), (b), (len))

#endif /* PN_TEST_H */
