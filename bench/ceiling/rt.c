/* The runtime functions the hand-written programs call, and argument parsing for the
   drivers. */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "rt.h"

void rift_trap(int code) {
    static const char *names[] = {
        "?",
        "integer overflow",
        "list index outside the list",
        "the program ran out of steps",
        "stack overflow: more than 100000 nested calls",
    };
    fprintf(stderr, "trap %d: %s\n", code, code >= 1 && code <= 4 ? names[code] : names[0]);
    exit(1);
}

struct grown rift_grow_bytes(uint8_t *data, int64_t cap) {
    int64_t next = cap < 8 ? 8 : cap * 2;
    uint8_t *p = realloc(data, (size_t)next);
    if (p == NULL) {
        fprintf(stderr, "out of memory\n");
        exit(1);
    }
    struct grown g = {p, next};
    return g;
}

void *rift_alloc(int64_t size) {
    void *p = malloc((size_t)size);
    if (p == NULL) {
        fprintf(stderr, "out of memory\n");
        exit(1);
    }
    return p;
}

int64_t rift_arg(int argc, char **argv, int i, int64_t fallback) {
    if (argc <= i) {
        return fallback;
    }
    return strtoll(argv[i], NULL, 10);
}
