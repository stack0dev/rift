#include <stdint.h>

/* Prints the error for a trap code from rift.h and exits with status 1. */
void rift_trap(int code) __attribute__((noreturn));

/* A byte list's new data and capacity after it grows. */
struct grown {
    uint8_t *data;
    int64_t cap;
};

/* Doubles the capacity of a byte list (at least 8). */
struct grown rift_grow_bytes(uint8_t *data, int64_t cap);

/* size bytes from malloc; exits when there is no memory. */
void *rift_alloc(int64_t size);

/* argv[i] as an integer, or fallback when it is missing. */
int64_t rift_arg(int argc, char **argv, int i, int64_t fallback);

/* No step budget: the largest count. */
#define NO_LIMIT INT64_MAX
