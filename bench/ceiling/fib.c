/* Runs fib.S and prints the checksum line.

   fib [N [BUDGET]]   prints fib(N), N = 32 by default, with a step budget
   fib test-add       adds INT64_MAX and 1 with the checked add (reaches the trap)
   fib test-sub       subtracts 1 from INT64_MIN with the checked subtract */
#include <stdio.h>
#include <string.h>

#include "rt.h"

int64_t fib_entry(int64_t budget, int64_t n);
int64_t fib_test_add(int64_t a, int64_t b);
int64_t fib_test_sub(int64_t a, int64_t b);

int main(int argc, char **argv) {
    if (argc > 1 && strcmp(argv[1], "test-add") == 0) {
        printf("%lld\n", (long long)fib_test_add(INT64_MAX, 1));
        return 0;
    }
    if (argc > 1 && strcmp(argv[1], "test-sub") == 0) {
        printf("%lld\n", (long long)fib_test_sub(INT64_MIN, 1));
        return 0;
    }
    int64_t n = rift_arg(argc, argv, 1, 32);
    int64_t budget = rift_arg(argc, argv, 2, NO_LIMIT);
    printf("%lld\n", (long long)fib_entry(budget, n));
    return 0;
}
