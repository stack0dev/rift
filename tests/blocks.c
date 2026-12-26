/* Checks the allocator of compiled programs, src/aot_c/blocks.c. tests/blocks.rs
   compiles this file with and without RIFT_SINGLE_THREADED and names a part to run. */
#ifdef __linux__
#define _DEFAULT_SOURCE
#endif
#define RIFT_TEST_BLOCKS
#include <errno.h>
#include <pthread.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>
#ifdef __linux__
#include <sys/random.h>
#endif
#include "../src/aot_c/blocks.c"

#define CHECK(x) \
  do { \
    if (!(x)) { \
      fprintf(stderr, "line %d: %s\n", __LINE__, #x); \
      exit(3); \
    } \
  } while (0)

typedef struct {
  size_t size;
  unsigned char *bytes;
} Block;

static uint32_t below(uint32_t *seed, uint32_t n) {
  *seed ^= *seed << 13;
  *seed ^= *seed >> 17;
  *seed ^= *seed << 5;
  return *seed % n;
}

/* Every byte of a block says whose it is. */
static unsigned char mark(const unsigned char *p, size_t i) { return (unsigned char)(((uintptr_t)p >> 4) * 7 + i); }
static void fill(Block b, size_t from) {
  for (size_t i = from; i < b.size; i++) b.bytes[i] = mark(b.bytes, i);
}
static void verify(Block b) {
  for (size_t i = 0; i < b.size; i++) CHECK(b.bytes[i] == mark(b.bytes, i));
}

static Block *make(uint32_t *seed) {
  Block *b = malloc(sizeof(*b));
  CHECK(b);
  /* Around the largest small size too. */
  b->size = below(seed, 8) ? below(seed, 200) : 480 + below(seed, 80);
  b->bytes = below(seed, 4) ? malloc(b->size) : calloc(1, b->size);
  CHECK(b->bytes && (uintptr_t)b->bytes % 16 == 0);
  CHECK(!rift_is_block(b->bytes) == (b->size > RIFT_LARGEST));
  fill(*b, 0);
  return b;
}

static void resize(Block *b, uint32_t *seed) {
  size_t size = 1 + below(seed, 700);
  size_t kept = size < b->size ? size : b->size;
  verify(*b);
  unsigned char *old = b->bytes, *now = realloc(old, size);
  CHECK(now);
  for (size_t i = 0; i < kept; i++) CHECK(now[i] == (unsigned char)(((uintptr_t)old >> 4) * 7 + i));
  b->bytes = now;
  b->size = size;
  fill(*b, 0);
}

static void drop(Block *b) {
  if (!b) return;
  verify(*b);
  free(b->bytes);
  free(b);
}

static void zeroes(void) {
  uint32_t seed = 5;
  for (int i = 0; i < 2000; i++) {
    size_t size = below(&seed, 600);
    unsigned char *p = calloc(1, size);
    for (size_t k = 0; k < size; k++) CHECK(!p[k]);
    memset(p, 0xff, size);
    free(p);
  }
  volatile size_t most = PTRDIFF_MAX; /* The compiler would warn about the sizes. */
  CHECK(!calloc(most, 3));
  CHECK(!malloc(most));
  free(NULL);
  char *p = realloc(NULL, 40);
  CHECK(rift_is_block(p));
  free(p);
  /* What a library allocated goes back to the system. */
  char *copy = strdup("a text of a library");
  CHECK(!rift_is_block(copy));
  free(copy);
}

/* Blocks past the 16 MB of empty pages that keep their memory. Each round frees half of
   them, allocates them again, and frees them all, and uses the memory of the one before.
   A page does not hold a whole number of these. */
static void many(size_t bytes) {
  const size_t words = 34;
  size_t n = bytes / (words * 8);
  uint64_t **all = (malloc)(n * sizeof(*all));
  for (int round = 0; round < 3; round++) {
    for (size_t step = 1; step <= 2; step++) {
      for (size_t i = 0; i < n; i += step) {
        all[i] = malloc(words * 8);
        all[i][0] = i;
        all[i][words - 1] = ~i;
      }
      for (size_t i = 0; i < n; i++) CHECK(all[i][0] == i && all[i][words - 1] == ~i);
      for (size_t i = 0; i < n; i += 3 - step) free(all[i]);
    }
    CHECK(rift_range_used <= bytes + bytes / 8 + 2 * RIFT_REGION);
  }
  CHECK(rift_cold);
  (free)(all);
}

#define SLOTS 512
static Block *slots[SLOTS];

/* Trades blocks with the other threads, so that most are freed on a thread that did
   not allocate them. */
static void *trade(void *start) {
  uint32_t seed = (uint32_t)(uintptr_t)start * 2654435761u + 1;
  for (int i = 0; i < 40000; i++) {
    Block *mine = make(&seed);
    if (!below(&seed, 4)) resize(mine, &seed);
    drop(__atomic_exchange_n(&slots[below(&seed, SLOTS)], mine, __ATOMIC_ACQ_REL));
  }
  return NULL;
}

#ifndef RIFT_SINGLE_THREADED
/* A thread that only allocates, and ends. Others free its blocks. */
static void *leave(void *start) {
  uint32_t seed = (uint32_t)(uintptr_t)start + 77;
  for (int i = 0; i < SLOTS; i++) drop(__atomic_exchange_n(&slots[i], make(&seed), __ATOMIC_ACQ_REL));
  return NULL;
}

static void run_threads(void *(*body)(void *), int n) {
  pthread_t threads[8];
  for (int i = 0; i < n; i++) CHECK(!pthread_create(&threads[i], NULL, body, (void *)(uintptr_t)(i + 1)));
  for (int i = 0; i < n; i++) CHECK(!pthread_join(threads[i], NULL));
}

/* Pages that a thread left when it ended serve another size once their blocks are free. */
#define LEFT 100000
static void *left[LEFT];
static void *fill_left(void *unused) {
  (void)unused;
  for (int i = 0; i < LEFT; i++) CHECK((left[i] = malloc(100)));
  return NULL;
}
static void leftovers(void) {
  free(malloc(1)); /* This thread has a heap, so it does not take the one left over. */
  run_threads(fill_left, 1);
  uintptr_t used = rift_range_used;
  for (int i = 0; i < LEFT; i++) free(left[i]);
  for (int i = 0; i < LEFT; i++) CHECK((left[i] = malloc(90)));
  CHECK(rift_range_used == used);
  for (int i = 0; i < LEFT; i++) free(left[i]);
}

static void threads(void) {
  leftovers();
  run_threads(trade, 8);
  uintptr_t used = 0;
  for (int round = 0; round < 40; round++) {
    run_threads(leave, 4);
    for (int i = 0; i < SLOTS; i++) drop(__atomic_exchange_n(&slots[i], NULL, __ATOMIC_ACQ_REL));
    if (round == 4) used = rift_range_used;
  }
  /* The heaps of threads that ended serve the threads after them. */
  CHECK(rift_range_used == used);
}

static void *shared;
static void *free_shared(void *unused) {
  (void)unused;
  free(shared);
  return NULL;
}
/* Takes back what other threads freed: it uses up the pages of the class. */
static void take_all(size_t size) {
  for (size_t i = 0; i < 2 * RIFT_PAGE / size; i++) CHECK(malloc(size));
}
#endif

int main(int argc, char **argv) {
  CHECK(argc == 2);
  const char *part = argv[1];
  if (!strcmp(part, "refused")) {
    rift_range_refused = true;
    for (int i = 0; i < 1000; i++) {
      char *p = realloc(malloc(24), 48);
      CHECK(p && !rift_is_block(p));
      free(p);
    }
  } else if (!strcmp(part, "one")) {
    zeroes();
    trade((void *)1);
    for (int i = 0; i < SLOTS; i++) drop(slots[i]);
    many(48 << 20);
  } else if (!strcmp(part, "twice")) {
    void *p = malloc(40);
    CHECK(malloc(40)); /* So that the page is not empty. */
    free(p);
    free(p);
  } else if (!strcmp(part, "written")) {
    uint64_t *volatile p = malloc(40);
    CHECK(malloc(40));
    free(p);
    p[0] = 0;
    CHECK(malloc(40));
#ifndef RIFT_SINGLE_THREADED
  } else if (!strcmp(part, "threads")) {
    threads();
  } else if (!strcmp(part, "twice-elsewhere")) {
    shared = malloc(40);
    run_threads(free_shared, 1);
    run_threads(free_shared, 1);
    take_all(40);
  } else if (!strcmp(part, "written-elsewhere")) {
    shared = malloc(40);
    run_threads(free_shared, 1);
    *(uint64_t *volatile)shared = 0;
    take_all(40);
#endif
  } else {
    CHECK(!"a part");
  }
  puts("done");
  return 0;
}
