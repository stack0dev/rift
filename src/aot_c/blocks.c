/* Blocks of up to RIFT_LARGEST bytes come from pages that this file keeps, and larger
   ones from the system. Most values are small (a text, a record, a case with values,
   the header of a list), and tasks that allocate at once wait for each other in the
   allocator of macOS. The design is that of src/pool.rs, whose first comment has the
   reasons.

   All blocks are in one range of addresses, so `free` and `realloc` find out from an
   address alone whose block it is. A block of the system, or of a library, goes back to
   the system. The range is reserved at the first small block. When the system refuses,
   or the range is full, every further block comes from the system.

   A region is RIFT_REGION bytes of the range, cut into pages. Its first page has the
   headers of the others, so a write past a block does not reach the header of a page. A
   page has blocks of one class, which is the size in units of 16 bytes, rounded up.

   A heap owns pages, and at most one thread owns a heap. Only the owner reads and
   writes the free lists of its pages. A thread that frees a block of another heap puts it
   on the `remote` list of that heap, and the owner takes the whole list when a page has
   no block left. A program without tasks has one heap, and none of this.

   A task can go on with another thread after a wait, so the functions that read the heap
   of their thread are never inlined.

   These stop the process: a block freed twice (a bit in the header of its page says
   whether it is in use) and a write to a freed block that changed the link in it (the
   links are encoded with a secret of the process, and one that does not lead to the same
   page is not followed). */
#ifdef __has_feature
#define RIFT_HAS(feature) __has_feature(feature)
#else
#define RIFT_HAS(feature) 0
#endif
#if defined(__SANITIZE_ADDRESS__) || RIFT_HAS(address_sanitizer)
#define RIFT_ASAN
#endif
#if defined(__SANITIZE_THREAD__) || RIFT_HAS(thread_sanitizer)
#define RIFT_TSAN
#endif

/* The sanitizers have allocators that find more. tests/blocks.c checks this one with them. */
#if (defined(__APPLE__) || defined(__linux__)) && UINTPTR_MAX > 0xffffffffu && \
    (defined(RIFT_TEST_BLOCKS) || \
     (!defined(RIFT_ASAN) && !defined(RIFT_TSAN) && !RIFT_HAS(memory_sanitizer)))

#define RIFT_LARGEST 512
#define RIFT_PAGE ((uintptr_t)1 << 16)
#define RIFT_REGION ((uintptr_t)1 << 22)
#define RIFT_PAGES (RIFT_REGION / RIFT_PAGE)
/* macOS takes 2 microseconds for each gigabyte that is reserved. */
#ifdef __APPLE__
#define RIFT_RANGE ((uintptr_t)1 << 32)
#else
#define RIFT_RANGE ((uintptr_t)1 << 36)
#endif
#define RIFT_CLASSES (RIFT_LARGEST / 16 + 1)
#define RIFT_BIT_WORDS (RIFT_PAGE / 16 / 64)
/* How many empty pages (16 MB) keep their memory for the next use. */
#define RIFT_KEEP 256
/* The distance in the first word of a block on a `remote` list. No two blocks have it. */
#define RIFT_REMOTE 8

struct RiftHeap;

/* All but `heap` is read and written by the owner of the heap alone, or under the lock
   while the page is in a list that all heaps share. */
typedef struct RiftPage {
  struct RiftHeap *heap; /* Written while no block of the page is in use. */
  char *free;            /* The first block of the free list, or NULL. */
  char *bump, *end;      /* The blocks never used since the page got its class. */
  size_t used;           /* The blocks given out and not yet back on the free list. */
  size_t class;
  bool listed;           /* Whether the page is in the list of its class. */
  struct RiftPage *next, *prev;
  uint64_t in_use[RIFT_BIT_WORDS]; /* 1 where a block in use starts. */
} RiftPage;

typedef char rift_headers_fit[RIFT_PAGES * sizeof(RiftPage) <= RIFT_PAGE ? 1 : -1];

typedef struct RiftHeap {
  /* The listed pages of each class. Blocks come from the first. A page leaves the list
     when it is found full, and comes back when a block of it is freed. */
  RiftPage *pages[RIFT_CLASSES];
  uint64_t secret;
#ifndef RIFT_SINGLE_THREADED
  struct RiftHeap *next_idle;
  char *remote __attribute__((aligned(128)));
#endif
} RiftHeap;

/* Where the range starts. Before it is reserved, no address is in it. */
static uintptr_t rift_range = (uintptr_t)1 << 63;
static uintptr_t rift_range_used;
static bool rift_range_refused;
/* Empty pages that kept their memory, and those whose memory the system may have taken. */
static RiftPage *rift_warm, *rift_cold;
static size_t rift_warm_count;

static __attribute__((noinline, cold, noreturn)) void rift_memory_error(const char *message) {
  size_t size = strlen(message);
  while (size) {
    ssize_t n = write(2, message, size);
    if (n <= 0) break;
    message += n;
    size -= (size_t)n;
  }
  abort();
}

static inline bool rift_is_block(const void *p) {
  return (uintptr_t)p - __atomic_load_n(&rift_range, __ATOMIC_RELAXED) < RIFT_RANGE;
}

static inline RiftPage *rift_page_of(const char *block) {
  uintptr_t offset = (uintptr_t)block & (RIFT_REGION - 1);
  return (RiftPage *)((uintptr_t)block - offset) + offset / RIFT_PAGE;
}

static inline char *rift_page_start(RiftPage *page) {
  uintptr_t base = (uintptr_t)page & ~(RIFT_REGION - 1);
  return (char *)(base + ((uintptr_t)page - base) / sizeof(RiftPage) * RIFT_PAGE);
}

static inline size_t rift_class(size_t size) { return (size + (size == 0) + 15) / 16; }

/* The unit of 16 bytes of its page where a block starts. */
static inline uintptr_t rift_unit(const char *block) { return ((uintptr_t)block & (RIFT_PAGE - 1)) / 16; }

static inline void *rift_give_out(RiftPage *page, char *block) {
  uintptr_t unit = rift_unit(block);
  page->in_use[unit / 64] |= (uint64_t)1 << (unit % 64);
  page->used++;
  return block;
}

static inline void rift_check_in_use(RiftPage *page, const char *block) {
  uintptr_t unit = rift_unit(block);
  if (!(page->in_use[unit / 64] >> (unit % 64) & 1))
    rift_memory_error("rift: internal: memory was freed twice\n");
}

/* The words of a free block. The program used them as values of any type. */
typedef uint64_t __attribute__((may_alias)) RiftWord;
static inline RiftWord *rift_words_of(char *block) { return (RiftWord *)(void *)block; }

/* Takes the first block of the free list of a page. */
static inline void *rift_unlink(RiftHeap *heap, RiftPage *page, char *block) {
  uint64_t distance = rift_words_of(block)[0] ^ heap->secret;
  /* The distance is the exclusive or of two addresses in a page, or 0 at the end. */
  if (__builtin_expect(distance >= RIFT_PAGE || distance % 16, 0))
    rift_memory_error("rift: internal: freed memory was written\n");
  page->free = distance ? (char *)((uintptr_t)block ^ distance) : NULL;
  return rift_give_out(page, block);
}

/* Takes a block that was not used since the page got its class, which has one left. A
   program that frees all it built empties its pages, and fills them from here again. */
static inline void *rift_take_unused(RiftPage *page) {
  char *block = page->bump;
  page->bump += page->class * 16;
  return rift_give_out(page, block);
}

static void rift_delist(RiftHeap *heap, RiftPage *page) {
  if (page->prev) page->prev->next = page->next;
  else heap->pages[page->class] = page->next;
  if (page->next) page->next->prev = page->prev;
  page->listed = false;
}

/* Lists a page after the first one of its class, which has more free blocks. */
static void rift_list_page(RiftHeap *heap, RiftPage *page) {
  RiftPage *first = heap->pages[page->class];
  page->listed = true;
  page->prev = first;
  page->next = first ? first->next : NULL;
  if (page->next) page->next->prev = page;
  if (first) first->next = page;
  else heap->pages[page->class] = page;
}

/* Puts an empty page in the lists that all heaps share. Needs the lock. */
static void rift_release_page(RiftPage *page) {
  if (rift_warm_count < RIFT_KEEP) {
    page->next = rift_warm;
    rift_warm = page;
    rift_warm_count++;
    return;
  }
#ifdef __APPLE__
  madvise(rift_page_start(page), RIFT_PAGE, MADV_FREE_REUSABLE);
#else
  madvise(rift_page_start(page), RIFT_PAGE, MADV_DONTNEED);
#endif
  page->next = rift_cold;
  rift_cold = page;
}

/* Puts the pages of one more region in the lists. Needs the lock. */
static bool rift_new_region(void) {
  if (rift_range_refused) return false;
  if (!rift_range_used) {
    char *raw = mmap(NULL, RIFT_RANGE + RIFT_REGION, PROT_NONE,
                     MAP_PRIVATE | MAP_ANON | MAP_NORESERVE, -1, 0);
    if (raw == MAP_FAILED) {
      rift_range_refused = true;
      return false;
    }
    uintptr_t start = ((uintptr_t)raw + RIFT_REGION - 1) & ~(RIFT_REGION - 1);
    __atomic_store_n(&rift_range, start, __ATOMIC_RELAXED);
  }
  char *base = (char *)(rift_range + rift_range_used);
  if (rift_range_used == RIFT_RANGE || mprotect(base, RIFT_REGION, PROT_READ | PROT_WRITE)) return false;
  rift_range_used += RIFT_REGION;
  /* The last page first, so that the pages are used in the order of their addresses. */
  for (size_t i = RIFT_PAGES - 1; i > 0; i--) {
    RiftPage *page = (RiftPage *)(void *)base + i; /* All zero. */
    page->next = rift_warm;
    rift_warm = page;
  }
  rift_warm_count += RIFT_PAGES - 1;
  return true;
}

/* An empty page of the shared lists, or NULL. Needs the lock. */
static RiftPage *rift_shared_page(void) {
  RiftPage *page = rift_warm;
  if (page) {
    rift_warm = page->next;
    rift_warm_count--;
    return page;
  }
  page = rift_cold;
  if (page) {
    rift_cold = page->next;
#ifdef __APPLE__
    madvise(rift_page_start(page), RIFT_PAGE, MADV_FREE_REUSE);
#endif
  }
  return page;
}

/* The secret of the links. A 0 written over a free block is found: it would be a link
   only with a secret below RIFT_PAGE. */
static uint64_t rift_new_secret(void) {
  uint64_t secret = 0;
#ifdef __APPLE__
  arc4random_buf(&secret, sizeof(secret));
#else
  if (getrandom(&secret, sizeof(secret), 0) != sizeof(secret)) rift_memory_error("rift: cannot read random bytes\n");
#endif
  return secret | (uint64_t)1 << 63;
}

#ifdef RIFT_SINGLE_THREADED

static RiftHeap rift_only_heap;
static inline RiftHeap *rift_heap(void) { return &rift_only_heap; }
static RiftHeap *rift_first_heap(void) {
  if (!rift_only_heap.secret) rift_only_heap.secret = rift_new_secret();
  return &rift_only_heap;
}
static void rift_lock_pages(void) {}
static void rift_unlock_pages(void) {}
static void rift_collect(RiftHeap *heap) { (void)heap; }
static void rift_sweep(void) {}

#else

static pthread_mutex_t rift_page_lock = PTHREAD_MUTEX_INITIALIZER;
static void rift_lock_pages(void) { pthread_mutex_lock(&rift_page_lock); }
static void rift_unlock_pages(void) { pthread_mutex_unlock(&rift_page_lock); }

/* The heaps that no thread owns, and the key whose destructor gives back the heap of a
   thread that ends. The lock guards both. */
static RiftHeap *rift_idle_heaps;
static pthread_key_t rift_heap_key;
static bool rift_heap_key_made;
static uint64_t rift_heap_secret;
static __thread RiftHeap *rift_thread_heap;

#if defined(__APPLE__) && defined(__aarch64__)
/* `pthread_getspecific` reads the value of a key at a fixed distance from this register.
   `rift_heap_slot` is that distance once the heap was seen there, else 0. A read of a
   variable of the thread is a call. */
static uintptr_t rift_heap_slot;
static inline uintptr_t rift_slots(void) {
  uintptr_t base;
  __asm__ volatile("mrs %0, tpidrro_el0" : "=r"(base) : : "memory");
  return base & ~(uintptr_t)7;
}
static inline RiftHeap *rift_heap(void) {
  uintptr_t slot = __atomic_load_n(&rift_heap_slot, __ATOMIC_RELAXED);
  return slot ? *(RiftHeap *volatile *)(rift_slots() + slot) : NULL;
}
static void rift_find_heap_slot(RiftHeap *heap) {
  uintptr_t slot = (uintptr_t)rift_heap_key * sizeof(void *);
  if (slot && *(RiftHeap *volatile *)(rift_slots() + slot) == heap)
    __atomic_store_n(&rift_heap_slot, slot, __ATOMIC_RELAXED);
}
#else
static inline RiftHeap *rift_heap(void) { return rift_thread_heap; }
static void rift_find_heap_slot(RiftHeap *heap) { (void)heap; }
#endif

static __attribute__((noinline)) void rift_put_slow(RiftHeap *heap, RiftPage *page);
static inline void rift_put(RiftHeap *heap, RiftPage *page, char *block);

/* Takes the blocks that other threads freed. A block that is there twice is not in use
   the second time. With `holding`, the pages stay in the heap, for a caller with the lock. */
static void rift_take_remote(RiftHeap *heap, bool holding) {
  if (!__atomic_load_n(&heap->remote, __ATOMIC_RELAXED)) return;
  char *block = __atomic_exchange_n(&heap->remote, NULL, __ATOMIC_ACQUIRE);
  while (block) {
    char *next = (char *)(rift_words_of(block)[1] ^ heap->secret);
    RiftPage *page = rift_page_of(block);
    rift_check_in_use(page, block);
    if ((rift_words_of(block)[0] ^ heap->secret) != RIFT_REMOTE)
      rift_memory_error("rift: internal: freed memory was written\n");
    if (holding) {
      if (!page->listed) rift_list_page(heap, page);
      page->used++;
    }
    rift_put(heap, page, block);
    if (holding) page->used--;
    block = next;
  }
}

static void rift_collect(RiftHeap *heap) { rift_take_remote(heap, false); }

/* Releases every empty page of a heap that is idle or of this thread. Needs the lock. */
static void rift_give_up_empty(RiftHeap *heap) {
  rift_take_remote(heap, true);
  for (size_t class = 1; class < RIFT_CLASSES; class++) {
    RiftPage *page = heap->pages[class];
    while (page) {
      RiftPage *next = page->next;
      if (!page->used) {
        rift_delist(heap, page);
        rift_release_page(page);
      }
      page = next;
    }
  }
}

/* Other threads can have freed blocks of a heap since its thread ended. Needs the lock. */
static void rift_sweep(void) {
  for (RiftHeap *heap = rift_idle_heaps; heap; heap = heap->next_idle) rift_give_up_empty(heap);
}

static void rift_heap_ended(void *value) {
  RiftHeap *heap = value;
  rift_thread_heap = NULL;
  rift_lock_pages();
  rift_give_up_empty(heap);
  heap->next_idle = rift_idle_heaps;
  rift_idle_heaps = heap;
  rift_unlock_pages();
}

/* A heap that no thread owns, or NULL. Needs the lock. */
static RiftHeap *rift_free_heap(void) {
  RiftHeap *heap = rift_idle_heaps;
  if (heap) {
    rift_idle_heaps = heap->next_idle;
    return heap;
  }
  void *memory;
  if (posix_memalign(&memory, 128, sizeof(*heap))) return NULL;
  if (!rift_heap_secret) rift_heap_secret = rift_new_secret();
  heap = memory;
  memset(heap, 0, sizeof(*heap));
  heap->secret = rift_heap_secret;
  return heap;
}

/* The heap that the key has for this thread, which gets one when it has none, or NULL.
   Needs the lock. */
static RiftHeap *rift_heap_of_key(void) {
  if (!rift_heap_key_made && pthread_key_create(&rift_heap_key, rift_heap_ended)) return NULL;
  rift_heap_key_made = true;
  RiftHeap *heap = pthread_getspecific(rift_heap_key);
  if (heap) return heap;
  heap = rift_free_heap();
  if (!heap) return NULL;
  if (pthread_setspecific(rift_heap_key, heap)) {
    /* Nothing would give the heap back when this thread ends. */
    heap->next_idle = rift_idle_heaps;
    rift_idle_heaps = heap;
    return NULL;
  }
  rift_find_heap_slot(heap);
  return heap;
}

/* The heap of a thread that has none yet, or NULL. The system may free the variables of a
   thread that ends before it calls destructors: the heap is then in the key alone. */
static RiftHeap *rift_first_heap(void) {
  if (!rift_thread_heap) {
    rift_lock_pages();
    rift_thread_heap = rift_heap_of_key();
    rift_unlock_pages();
  }
  return rift_thread_heap;
}

/* Gives a block back to the heap of another thread. The first word says so, and the
   second has the next block. */
static __attribute__((noinline)) void rift_free_elsewhere(RiftHeap *heap, RiftPage *page, char *block) {
  if (heap == rift_thread_heap) {
    rift_put(heap, page, block);
    return;
  }
  RiftWord *words = rift_words_of(block);
  words[0] = RIFT_REMOTE ^ heap->secret;
  char *first = __atomic_load_n(&heap->remote, __ATOMIC_RELAXED);
  do {
    words[1] = (uintptr_t)first ^ heap->secret;
  } while (!__atomic_compare_exchange_n(&heap->remote, &first, block, true, __ATOMIC_RELEASE, __ATOMIC_RELAXED));
}

#endif

/* Gives a heap an empty page, first in the list of its class, which is empty. */
static bool rift_new_page(RiftHeap *heap, size_t class) {
  rift_lock_pages();
  RiftPage *page = rift_shared_page();
  if (!page) {
    rift_sweep();
    page = rift_shared_page();
  }
  if (!page && rift_new_region()) page = rift_shared_page();
  rift_unlock_pages();
  if (!page) return false;
  page->free = NULL;
  page->bump = rift_page_start(page);
  page->end = page->bump + RIFT_PAGE / (class * 16) * (class * 16);
  page->used = 0;
  page->class = class;
  __atomic_store_n(&page->heap, heap, __ATOMIC_RELAXED);
  rift_list_page(heap, page);
  return true;
}

static __attribute__((noinline)) void *rift_take_slow(size_t size) {
  size_t class = rift_class(size);
  RiftHeap *heap = rift_first_heap();
  bool collected = false;
  while (heap) {
    RiftPage *page = heap->pages[class];
    if (!page) {
      if (!rift_new_page(heap, class)) break;
      continue;
    }
    if (page->free) return rift_unlink(heap, page, page->free);
    if (page->bump < page->end) return rift_take_unused(page);
    /* The page is full. Blocks that other threads freed can be in it. */
    if (!collected) {
      collected = true;
      rift_collect(heap);
      continue;
    }
    rift_delist(heap, page);
  }
  return malloc(size);
}

/* Lists a page that was full, and gives up an empty page that is not the first. */
static __attribute__((noinline)) void rift_put_slow(RiftHeap *heap, RiftPage *page) {
  if (!page->listed) rift_list_page(heap, page);
  if (page->used || heap->pages[page->class] == page) return;
  rift_delist(heap, page);
  rift_lock_pages();
  rift_release_page(page);
  rift_unlock_pages();
}

/* Puts a block on the free list of its page. */
static inline void rift_put(RiftHeap *heap, RiftPage *page, char *block) {
  uintptr_t unit = rift_unit(block);
  rift_check_in_use(page, block);
  page->in_use[unit / 64] &= ~((uint64_t)1 << (unit % 64));
  page->used--;
  uint64_t distance = page->free ? (uintptr_t)page->free ^ (uintptr_t)block : 0;
  rift_words_of(block)[0] = distance ^ heap->secret;
  page->free = block;
  if (__builtin_expect(!page->used || !page->listed, 0)) rift_put_slow(heap, page);
}

/* Out of line, so that the C compiler can rely on `malloc`: no other pointer leads to the
   memory. Inline, the attribute has no effect, and a loop reads what it wrote again. */
static __attribute__((noinline, malloc, alloc_size(1))) void *rift_malloc(size_t size) {
  if (size > RIFT_LARGEST) return malloc(size);
  RiftHeap *heap = rift_heap();
  RiftPage *page = heap ? heap->pages[rift_class(size)] : NULL;
  if (__builtin_expect(page != NULL, 1)) {
    if (page->free) return rift_unlink(heap, page, page->free);
    if (page->bump < page->end) return rift_take_unused(page);
  }
  return rift_take_slow(size);
}

static __attribute__((noinline)) void rift_free(void *p) {
  if (!rift_is_block(p)) {
    free(p);
    return;
  }
  RiftPage *page = rift_page_of(p);
  RiftHeap *heap = __atomic_load_n(&page->heap, __ATOMIC_RELAXED);
#ifndef RIFT_SINGLE_THREADED
  if (heap != rift_heap()) {
    rift_free_elsewhere(heap, page, p);
    return;
  }
#endif
  rift_put(heap, page, p);
}

static __attribute__((noinline, malloc, alloc_size(1, 2))) void *rift_calloc(size_t count, size_t size) {
  if (count > RIFT_LARGEST || size > RIFT_LARGEST || count * size > RIFT_LARGEST) return calloc(count, size);
  void *p = rift_malloc(count * size);
  if (p) memset(p, 0, count * size);
  return p;
}

static __attribute__((noinline, alloc_size(2))) void *rift_realloc(void *old, size_t size) {
  if (!old) return rift_malloc(size);
  if (!rift_is_block(old)) return realloc(old, size);
  size_t had = rift_page_of(old)->class * 16;
  if (size <= had && rift_class(size) * 16 == had) return old;
  void *p = rift_malloc(size);
  if (!p) return NULL;
  memcpy(p, old, size < had ? size : had);
  rift_free(old);
  return p;
}

/* The runtime and the program below use the names of the system. A name in parentheses
   is the function of the system. */
#define malloc(size) rift_malloc(size)
#define calloc(count, size) rift_calloc(count, size)
#define realloc(p, size) rift_realloc(p, size)
#define free(p) rift_free(p)
#endif

