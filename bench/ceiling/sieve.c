/* Runs sieve.S and prints the checksum line.

   sieve [BUDGET]      prints the prime count, with a step budget
   sieve test-mul      multiplies 2^32 by 2^32 with the checked multiply (reaches the trap)
   sieve test-index    reads index 10 of a 10-byte list (reaches the trap) */
#include <stdio.h>
#include <string.h>

#include "rt.h"

int64_t sieve_entry(int64_t budget);
int64_t sieve_test_mul(int64_t a, int64_t b);
int sieve_test_index(uint8_t *data, int64_t len, int64_t index);

int main(int argc, char **argv) {
    if (argc > 1 && strcmp(argv[1], "test-mul") == 0) {
        printf("%lld\n", (long long)sieve_test_mul(INT64_C(1) << 32, INT64_C(1) << 32));
        return 0;
    }
    if (argc > 1 && strcmp(argv[1], "test-index") == 0) {
        uint8_t data[10] = {0};
        printf("%d\n", sieve_test_index(data, 10, 10));
        return 0;
    }
    int64_t budget = rift_arg(argc, argv, 1, NO_LIMIT);
    printf("%lld\n", (long long)sieve_entry(budget));
    return 0;
}
