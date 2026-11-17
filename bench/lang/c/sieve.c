// Primes up to 5 million in a list of Bools, as `bench/lang/rift/sieve.rift`. The list
// is built by pushing, as the Rift, Go, and Rust programs do: an array that doubles.

#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

typedef struct {
  bool *items;
  size_t len;
  size_t cap;
} Bools;

static void push(Bools *list, bool value) {
  if (list->len == list->cap) {
    list->cap = list->cap == 0 ? 4 : list->cap * 2;
    list->items = realloc(list->items, list->cap);
    if (list->items == NULL) {
      abort();
    }
  }
  list->items[list->len] = value;
  list->len += 1;
}

int main(void) {
  size_t n = 5000000;
  Bools composite = {NULL, 0, 0};
  for (size_t i = 0; i <= n; i += 1) {
    push(&composite, false);
  }
  int64_t count = 0;
  for (size_t p = 2; p <= n; p += 1) {
    if (!composite.items[p]) {
      count += 1;
      size_t m = p * p;
      while (m <= n) {
        composite.items[m] = true;
        m += p;
      }
    }
  }
  printf("%lld\n", (long long)count);
  free(composite.items);
  return 0;
}
