/* Runs nbody.S and prints the checksum line, the energy with 9 decimals.

   nbody [BUDGET]      prints the energy, with a step budget
   nbody test-add      adds INT64_MAX and 1 with the checked add (reaches the trap)
   nbody test-index    reads bodies[5] of a list of 5 bodies (reaches the trap) */
#include <stdio.h>
#include <string.h>

#include "rt.h"

double nbody_entry(int64_t budget);
int64_t nbody_test_add(int64_t a, int64_t b);
double nbody_test_index(double *data, int64_t len, int64_t index);

int main(int argc, char **argv) {
    if (argc > 1 && strcmp(argv[1], "test-add") == 0) {
        printf("%lld\n", (long long)nbody_test_add(INT64_MAX, 1));
        return 0;
    }
    if (argc > 1 && strcmp(argv[1], "test-index") == 0) {
        double data[5 * 7] = {0};
        printf("%f\n", nbody_test_index(data, 5, 5));
        return 0;
    }
    int64_t budget = rift_arg(argc, argv, 1, NO_LIMIT);
    printf("%.9f\n", nbody_entry(budget));
    return 0;
}
