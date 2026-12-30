/* A task is a job on a queue. As many threads as the machine has processors run
   jobs, each on a stack of its own (RiftFiber). A task that waits for another
   task, a time, or a socket leaves its thread, which runs the next one; any thread
   goes on with it later. One lock guards the state of tasks and channels, and of sockets
   but for what a RiftLoop has. */
static pthread_mutex_t rift_task_lock = PTHREAD_MUTEX_INITIALIZER;

/* Without stacks to switch between, a task that waits blocks its thread. */
#if (defined(__aarch64__) || (defined(__x86_64__) && !defined(__ILP32__))) && \
    (defined(__APPLE__) || defined(__linux__)) && !defined(RIFT_ASAN)
#define RIFT_FIBERS 1
#else
#define RIFT_FIBERS 0
#endif

/* What a task that sleeps waits for: another task, the network, or a time. */
enum { RIFT_FOR_TASK, RIFT_FOR_SOCKET, RIFT_FOR_TIME, RIFT_FOR_KINDS };

struct RiftTask;
struct RiftWatch;
struct RiftLoop;

/* The program defines both. */
static RiftVal rift_entry(void);
static int rift_exit_code(RiftVal result);

/* A stack and what runs on it: the stack of a thread, or one that was mapped and
   that threads switch to. The one that wakes it counts its task as running
   again, so the counts are right before the task goes on. */
typedef struct RiftFiber {
  pthread_cond_t cond;    /* First: `rift_give_up_fiber` keeps it. */
  struct RiftFiber *next; /* In the list where its waker looks, or of spares. */
  struct RiftFiber *next_ready;
  int kind;
  bool awake;
  int64_t deadline; /* In a RiftTimers, */
  size_t timer;     /* at this place, from 1 on. */
  /* It waits for a descriptor only (`rift_wait_light`), and goes on without the lock. */
  bool light;
  int dir;                 /* What it waits for, */
  struct RiftWatch *watch; /* and of which descriptor. */
  int outcome;             /* Why it goes on: 0, ETIMEDOUT, or ECANCELED. */
  bool mapped, parked, ended;
  struct RiftTask *task, *job; /* The task that runs, and the one to start with. */
  jmp_buf *catcher;            /* Where a run-time error of the task goes. */
  char *caught;                /* The message of that error. */
  char *stack_top;    /* Where the stack starts, */
  size_t stack_share; /* and how much of it can be in use when `wait` starts a job on it. */
  void *sp;           /* While no thread is on the stack. */
  void *map;
  size_t map_size;
  void *tsan;
} RiftFiber;

#define RIFT_SIGNALS 8
typedef struct RiftThread {
  RiftFiber *own, *fiber; /* The stack of the thread, and the one it is on. */
  /* The threads that this one woke and did not signal yet. The signal comes
     after the lock is free, or the thread would wake only to wait for the lock.
     It can come after the woken thread went on and ended, so a RiftFiber is
     never freed: the next thread or stack uses it. A signal that is late wakes a
     thread that then tests its condition again. */
  RiftFiber *signals[RIFT_SIGNALS];
  int signal_count;
  bool contended; /* It waited for the lock since it last took a task. */
  struct RiftLoop *parked_in; /* The task that left its stack holds the lock of this loop,
                                 or that of the tasks when it is NULL. */
  uint8_t *received; /* What `rift_receive_buffer` gives, or NULL. */
  /* Of a thread that runs tasks, for `rift_count_blocked`: its number in the system, the
     processor time it had used at the last look, and the next one. */
  long number;
  int64_t used_ns;
  struct RiftThread *next;
} RiftThread;
static RIFT_THREAD_LOCAL RiftThread rift_thread;

/* A task can go on with another thread after each wait, and a compiler keeps the
   address of a thread-local variable for a whole function. So this is the only
   function that names `rift_thread`, and it is never inlined. */
static __attribute__((noinline)) RiftThread *rift_me(void) {
  __asm__ volatile("" : : : "memory");
  return &rift_thread;
}

static RiftFiber *rift_self(void) { return rift_me()->fiber; }
static struct RiftTask *rift_current(void) { return rift_self()->task; }

static void rift_send_signals(void) {
  RiftThread *me = rift_me();
  for (int i = 0; i < me->signal_count; i++) pthread_cond_signal(&me->signals[i]->cond);
  me->signal_count = 0;
}

static void rift_signal(RiftFiber *f) {
  RiftThread *me = rift_me();
  if (me->signal_count == RIFT_SIGNALS) rift_send_signals();
  me->signals[me->signal_count++] = f;
}

static int rift_processors; /* How many threads run tasks. */
static bool rift_limited;   /* Whether RIFT_TASKS gave that number. */
static int rift_blocked;    /* How many threads were blocked at the last look, under a limit. */

/* Waits less than a microsecond. One `pause` can take over 100 cycles. */
static inline void rift_pause(void) {
#if defined(__aarch64__)
  for (int i = 0; i < 256; i++) __asm__ volatile("yield");
#elif defined(__x86_64__)
  for (int i = 0; i < 16; i++) __asm__ volatile("pause");
#endif
}

/* The lock is held for less time than a thread takes to sleep and wake, so a
   thread tries RIFT_LOCK_TRIES times more before it sleeps. */
#define RIFT_LOCK_TRIES 10

static void rift_lock(void) {
  if (!pthread_mutex_trylock(&rift_task_lock)) return;
  for (int i = 0; rift_processors > 1 && i < RIFT_LOCK_TRIES; i++) {
    rift_pause();
    if (!pthread_mutex_trylock(&rift_task_lock)) return;
  }
  pthread_mutex_lock(&rift_task_lock);
  rift_me()->contended = true;
}

static void rift_unlock(void) {
  pthread_mutex_unlock(&rift_task_lock);
  rift_send_signals();
}

static int rift_running = 1; /* Threads that run a task or the entry. */
static int rift_sleeping[RIFT_FOR_KINDS];
static int rift_coming;  /* Threads that are started and have no work yet. */
static int rift_helpers; /* Threads of calls that the runtime makes itself. */
static uint64_t rift_changes; /* Counts each sleep and each wake. */
static RiftFiber *rift_idle;
static RiftFiber *rift_spare; /* Of threads that ended and stacks that are gone. */
static bool rift_entry_over;
static RiftFiber *rift_finisher;

/* A thread that spins reads these without the lock. */
static int64_t rift_jobs, rift_resumable; /* Tasks to start, and tasks to go on with. */
static int64_t rift_taken;            /* Counts both when a thread takes one. */
static void rift_add(int64_t *count, int64_t by) { __atomic_store_n(count, *count + by, __ATOMIC_RELAXED); }

static RiftFiber *rift_new_fiber(void) {
  RiftFiber *f = rift_spare;
  if (f) {
    rift_spare = f->next;
    f->next = NULL;
    return f;
  }
  f = calloc(1, sizeof(*f));
  pthread_condattr_t attr;
  bool failed = !f || pthread_condattr_init(&attr);
#ifdef __linux__
  failed = failed || pthread_condattr_setclock(&attr, CLOCK_MONOTONIC);
#endif
  if (failed || pthread_cond_init(&f->cond, &attr)) rift_trap("cannot prepare a thread for tasks");
  pthread_condattr_destroy(&attr);
  return f;
}

/* Everything but the condition starts again from zero. */
static void rift_give_up_fiber(RiftFiber *f) {
  size_t cond = sizeof(f->cond);
  memset((char *)f + cond, 0, sizeof(*f) - cond);
  f->next = rift_spare;
  rift_spare = f;
}

#ifdef RIFT_TSAN
void *__tsan_get_current_fiber(void);
void *__tsan_create_fiber(unsigned flags);
void __tsan_destroy_fiber(void *fiber);
void __tsan_switch_to_fiber(void *fiber, unsigned flags);
int __tsan_mutex_pre_unlock(void *mutex, unsigned flags);
void __tsan_mutex_post_unlock(void *mutex, unsigned flags);
void __tsan_mutex_pre_lock(void *mutex, unsigned flags);
void __tsan_mutex_post_lock(void *mutex, unsigned flags, int recursion);
#endif

/* The first call of a thread that runs tasks. It returns with the lock. */
static void rift_enter_thread(size_t share) {
  rift_lock();
  RiftFiber *own = rift_new_fiber();
  own->stack_top = (char *)__builtin_frame_address(0);
  own->stack_share = share;
#ifdef RIFT_TSAN
  own->tsan = __tsan_get_current_fiber();
#endif
  RiftThread *me = rift_me();
  me->own = me->fiber = own;
}

/* The last call of a thread that holds the lock. */
static void *rift_leave_thread(void) {
  rift_give_up_fiber(rift_me()->own);
  free(rift_me()->received);
  rift_me()->received = NULL;
  rift_unlock();
  return NULL;
}

/* The threads that run tasks. */
static RiftThread *rift_workers;

static void rift_enter_worker(void) {
  RiftThread *me = rift_me();
#ifdef __APPLE__
  me->number = (long)pthread_mach_thread_np(pthread_self());
#elif defined(__linux__)
  me->number = syscall(SYS_gettid);
#endif
  me->next = rift_workers;
  rift_workers = me;
}

static void rift_leave_worker(void) {
  RiftThread **at = &rift_workers, *me = rift_me();
  while (*at != me) at = &(*at)->next;
  *at = me->next;
}

/* Waits for a signal until `end`, and without one when `end` is negative.
   The caller tests its condition again. */
static void rift_cond_until(int64_t end) {
  pthread_cond_t *cond = &rift_self()->cond;
  rift_send_signals();
  if (end < 0) { pthread_cond_wait(cond, &rift_task_lock); return; }
  int64_t left = end - rift_mono_ms();
  if (left <= 0) return;
  if (left > INT_MAX) left = INT_MAX;
  struct timespec ts = {0};
#ifdef __linux__
  clock_gettime(CLOCK_MONOTONIC, &ts);
#elif !defined(__APPLE__)
  clock_gettime(CLOCK_REALTIME, &ts);
#endif
  ts.tv_nsec += (left % 1000) * 1000000;
  ts.tv_sec += left / 1000 + ts.tv_nsec / 1000000000;
  ts.tv_nsec %= 1000000000;
#ifdef __APPLE__
  pthread_cond_timedwait_relative_np(cond, &rift_task_lock, &ts);
#else
  pthread_cond_timedwait(cond, &rift_task_lock, &ts);
#endif
}

/* The ancestry has no references to task results. A result may hold a child. */
typedef struct RiftAncestry {
  int64_t rc;
  struct RiftAncestry *parent;
} RiftAncestry;

enum { RIFT_RECV, RIFT_SEND, RIFT_WAIT, RIFT_READY };
struct RiftChoice;

/* One operation of a wait. While the task sleeps, the arm is in the queue of
   its target. `link` is the pointer to the arm there. */
typedef struct RiftArm {
  int op;
  int io, fd, dir; /* Of RIFT_READY: the operation of a socket in a `select`, and what it waits for, */
  uint64_t seen;   /* as `rift_seen` was before a call that found it not ready. */
  RiftVal target, value;
  struct RiftChoice *choice;
  struct RiftArm *next, **link;
} RiftArm;

typedef struct {
  RiftArm *first, **last;
} RiftQueue;

typedef struct RiftChoice {
  RiftArm *arms;
  int64_t count, selected;
  RiftVal message; /* What a receive got, */
  bool received;   /* if it got one: the channel can be closed. */
  RiftFiber *sleeper;
} RiftChoice;

typedef struct RiftTask {
  RiftHandle handle;
  struct RiftTask *next; /* In rift_active. */
  struct RiftTask *later, *earlier; /* In the queue of jobs. */
  RiftAncestry *ancestry;
  int wake[2];
  bool cancelled, queued, done, helper;
  RiftFiber *sleeper; /* While the task sleeps. */
  struct RiftWatch *watch; /* What the task waited for the last time without the lock. */
  RiftQueue waiting;
  RiftBoxedFn run;
  int64_t count;
  char *error; /* The message of the run-time error that ended it. */
  RiftVal result;
  RiftVal args[];
} RiftTask;

static RiftTask *rift_first_job, *rift_last_job;
static int64_t rift_live; /* Tasks that did not end. */
/* rift_task_lock protects the active list and the cancellation pipes. */
static RiftTask *rift_active;
static RiftFiber *rift_cancellers;

/* A run-time error ends the task it is in. The values that the calls of the
   task own are not freed: C cannot find them. */
static void rift_end_task(const char *message) {
  /* Without memory, the message cannot be kept. */
  RiftFiber *me = rift_self();
  if (!me || !me->catcher || !strcmp(message, "out of memory")) return;
  size_t size = strlen(message) + 1;
  me->caught = malloc(size);
  if (!me->caught) return;
  memcpy(me->caught, message, size);
  RIFT_LONGJMP(*me->catcher, 1);
}

static __attribute__((noreturn)) void rift_die(const char *message) {
  rift_self()->catcher = NULL;
  rift_trap(message);
}

static bool rift_cancelled(void) {
  if (!RIFT_CAN_CANCEL) return false;
  RiftTask *t = rift_current();
  return t && __atomic_load_n(&t->cancelled, __ATOMIC_ACQUIRE);
}

static bool rift_descends(RiftTask *t, RiftTask *ancestor) {
  for (RiftAncestry *a = t->ancestry; a; a = a->parent)
    if (a == ancestor->ancestry) return true;
  return false;
}

/* Nothing runs and nothing is ready to run: only a time or the network can wake a task. */
static bool rift_loops_ready(void);
static bool rift_is_still(void) {
  return !rift_running && !rift_jobs && !rift_resumable && !rift_helpers && !rift_loops_ready();
}

/* Shows the output before the program waits for a time or the network. */
static void rift_show_output(void) {
  if (fflush(stdout) != 0) rift_die("cannot write output");
}

/* How many tasks sleep for this. The caller found that nothing runs. */
static int64_t rift_sleeps_for(int kind);

static void rift_settle(void) {
  if (!rift_is_still()) return;
  rift_show_output();
  if (rift_entry_over) rift_signal(rift_finisher);
  else if (!rift_sleeps_for(RIFT_FOR_TIME) && !rift_sleeps_for(RIFT_FOR_SOCKET)) rift_die("every task is waiting");
}

static void *rift_worker(void *unused);

#define RIFT_TASK_STACK ((size_t)16 << 20)
static bool rift_new_thread(void *(*run)(void *), void *arg) {
  pthread_attr_t attr;
  pthread_t thread;
  if (pthread_attr_init(&attr)) return false;
  bool ok = !pthread_attr_setdetachstate(&attr, PTHREAD_CREATE_DETACHED) &&
            !pthread_attr_setstacksize(&attr, RIFT_TASK_STACK) &&
            !pthread_create(&thread, &attr, run, arg);
  pthread_attr_destroy(&attr);
  return ok;
}

/* Tasks that sleep until a time: a heap with the first deadline at its start. */
typedef struct {
  RiftFiber **at;
  size_t count; /* Atomic: the owner of a loop reads it without a lock. */
  size_t room;
} RiftTimers;

/* The descriptors that some tasks wait for, and a thread that waits for all of them and
   runs the tasks it wakes: the owner of the loop. A task that waits for a descriptor and
   nothing else needs only the lock of its loop, so a server has no lock that all of its
   threads take for each request. `rift_task_lock` is taken before the lock of a loop, and
   two loops are not locked at once. */
typedef struct RiftLoop {
  pthread_mutex_t lock;
  /* With this lock: */
  RiftFiber *first, *last; /* Tasks to go on with. */
  RiftTimers timers;       /* Of light tasks. */
  int64_t waits;           /* Light tasks and arms that wait for a descriptor of the loop. */
  /* Changed with both locks, so one is enough to read them: */
  RiftFiber *owner;
  bool waiting;   /* The owner waits in the poller, */
  int64_t until;  /* and stops by itself at this time. */
  /* With `rift_task_lock`: */
  RiftPoller poller;
  bool called;     /* `rift_add_worker` asked the owner to take a task. */
  uint64_t looked; /* `turns` when `rift_watch` last looked. */
  int64_t idle_ns, idle_since; /* How long owners waited, and since when this one does. */
  /* Atomic: */
  int watched;     /* Descriptors that have their place here. */
  uint64_t turns;  /* Counts tasks and looks at the poller, */
  uint64_t tasks;  /* and tasks alone. */
  int64_t turn_ns; /* What a task took lately before it waited again. */
} __attribute__((aligned(128))) RiftLoop;

#define RIFT_MOST_LOOPS 64
/* A task that takes longer is worth another thread, which the owner of a loop wakes in
   several microseconds. */
#define RIFT_LONG_TURN_NS 50000
static RiftLoop rift_loops[RIFT_MOST_LOOPS] = {{ .lock = PTHREAD_MUTEX_INITIALIZER }};
static int rift_open_loops;      /* These have a poller. */
static int rift_used_loops = 1;  /* Descriptors get a place in these (`rift_set_pace`). */
static unsigned rift_placing;    /* Counts the changes of that number. */
static RiftTimers rift_timers;   /* Of the other tasks. The owner of the first loop waits for them. */

typedef struct RiftWatch {
  RiftQueue waiting[2];
  /* With the lock of the loop: */
  RiftFiber *light[2]; /* The task that waits for a direction and nothing else. */
  int arms[2];         /* In `waiting`. */
  uint64_t events[2]; /* Counts what the poller reported, for a task that is about to wait. */
  bool polled[2];     /* The poller reports the direction. */
  bool ended;     /* It said that nothing comes after the bytes that wait to be read, so
                     no event follows. Of an event for the number before the descriptor
                     was new, this can be wrong. */
  bool placed;      /* It counts in `watched` of its loop, */
  int loop;         /* which changes only while nothing waits for the descriptor. */
  unsigned placing; /* What `rift_placing` was then. */
} RiftWatch;
/* By descriptor, in pages that are never freed or moved, so `rift_seen` takes no lock. */
#define RIFT_WATCH_PAGE 256
#define RIFT_WATCH_PAGES 16384
static RiftWatch *rift_watches[RIFT_WATCH_PAGES];

static void rift_lock_loop(RiftLoop *l) { pthread_mutex_lock(&l->lock); }
static void rift_unlock_loop(RiftLoop *l) { pthread_mutex_unlock(&l->lock); }

/* The loop of the descriptor, with its lock. */
static RiftLoop *rift_lock_home(RiftWatch *w) {
  for (;;) {
    int at = __atomic_load_n(&w->loop, __ATOMIC_ACQUIRE);
    rift_lock_loop(&rift_loops[at]);
    if (at == __atomic_load_n(&w->loop, __ATOMIC_RELAXED)) return &rift_loops[at];
    rift_unlock_loop(&rift_loops[at]);
  }
}

/* Whether the loop needs an owner. The caller holds both locks. */
static bool rift_is_wanted(RiftLoop *l) {
  return l->first || l->waits || (l == rift_loops && rift_timers.count);
}

/* A loop that tasks wait in and that no thread owns, or NULL. The caller holds
   `rift_task_lock`. */
static RiftLoop *rift_unattended(void) {
  if (!rift_open_loops) return NULL;
  for (RiftLoop *l = rift_loops; l < rift_loops + rift_open_loops; l++) {
    if (l->owner) continue;
    rift_lock_loop(l);
    bool wanted = rift_is_wanted(l);
    rift_unlock_loop(l);
    if (wanted) return l;
  }
  return NULL;
}

/* An owner that is not in its poller can be in a long task, so `rift_watch` looks. */
static bool rift_has_busy_loop(void) {
  for (int i = 0; i < rift_open_loops; i++)
    if (rift_loops[i].owner && !rift_loops[i].waiting) return true;
  return false;
}

static bool rift_loops_ready(void) {
  bool ready = false;
  for (int i = 0; i < rift_open_loops && !ready; i++) {
    rift_lock_loop(&rift_loops[i]);
    ready = rift_loops[i].first != NULL;
    rift_unlock_loop(&rift_loops[i]);
  }
  return ready;
}

/* The light tasks are counted here, because no lock guards a count of all of them. */
static int64_t rift_sleeps_for(int kind) {
  int64_t count = rift_sleeping[kind];
  for (int i = 0; i < rift_open_loops; i++) {
    RiftLoop *l = &rift_loops[i];
    rift_lock_loop(l);
    count += kind == RIFT_FOR_TIME ? (int64_t)l->timers.count : kind == RIFT_FOR_SOCKET ? l->waits : 0;
    rift_unlock_loop(l);
  }
  return count;
}

/* How many tasks the owners of loops went on with. */
static uint64_t rift_count_light(void) {
  uint64_t count = 0;
  for (int i = 0; i < rift_open_loops; i++) count += __atomic_load_n(&rift_loops[i].tasks, __ATOMIC_RELAXED);
  return count;
}

/* Has an owner that waits in its poller take a task. */
static bool rift_call_owner(void) {
  for (RiftLoop *l = rift_loops; l < rift_loops + rift_open_loops; l++) {
    if (!l->waiting || l->called) continue;
    l->called = true;
    rift_interrupt_poller(&l->poller);
    return true;
  }
  return false;
}

static bool rift_has_owner(void) {
  for (int i = 0; i < rift_open_loops; i++) if (rift_loops[i].owner) return true;
  return false;
}

/* Starts a thread for a task that has none, or for a loop without an owner, unless the
   system has none to give. The owner of another loop can take a task, and no second loop. */
static bool rift_add_worker(bool for_loop) {
  if (rift_idle) {
    RiftFiber *s = rift_idle;
    rift_idle = s->next;
    s->awake = true;
    rift_signal(s);
  } else if (!for_loop && rift_call_owner()) {
  } else if (!rift_new_thread(rift_worker, NULL)) {
    if (!rift_running && !rift_has_owner()) rift_die("cannot start a thread for a task");
    return false;
  }
  rift_coming++;
  rift_running++;
  return true;
}

static bool rift_spinning; /* A thread looks for work. It takes a task that waits too long. */

/* Each job gets a thread at once. One thread is enough for the tasks that go on:
   the task that woke one often sleeps next, and its thread then takes it. */
static bool rift_has_backlog(void) {
  return rift_jobs > rift_coming || (rift_resumable && !rift_coming && !rift_spinning);
}

/* A job can block its thread where the runtime does not see it: in a C function,
   a file, or a child process. When no thread took a task for this time while some
   wait, one thread more is started, so that such jobs cannot stop the others. */
#define RIFT_PATIENCE_MS 10
/* The same thread sees that nobody waits for the descriptors of a loop and the times,
   because its owner is in one task for this time, and starts a thread more for that. */
#define RIFT_UNATTENDED_MS 1
static RiftFiber *rift_monitor;
static bool rift_monitor_sleeps;

#ifdef __linux__
/* Reads the start of the file `name` in `dir` as text. False when there is none. */
static bool rift_read_start(const char *dir, const char *name, char *to, size_t size) {
  char path[PATH_MAX];
  if (snprintf(path, sizeof path, "%s/%s", dir, name) >= (int)sizeof path) return false;
  int fd = open(path, O_RDONLY | O_CLOEXEC);
  if (fd < 0) return false;
  ssize_t n = read(fd, to, size - 1);
  close(fd);
  to[n > 0 ? n : 0] = 0;
  return n > 0;
}
#endif

#if defined(__APPLE__) || defined(__linux__)
/* Whether the thread computes or waits for a processor, and the processor time it used. */
static bool rift_look_at(const RiftThread *t, int64_t *used_ns) {
#ifdef __APPLE__
  thread_basic_info_data_t info;
  mach_msg_type_number_t count = THREAD_BASIC_INFO_COUNT;
  if (thread_info((thread_act_t)t->number, THREAD_BASIC_INFO, (thread_info_t)&info, &count)) return false;
  *used_ns = ((int64_t)info.user_time.seconds + info.system_time.seconds) * 1000000000 +
             ((int64_t)info.user_time.microseconds + info.system_time.microseconds) * 1000;
  return info.run_state == TH_STATE_RUNNING;
#else
  /* "12 (name) R ...": the name can hold any character. */
  char dir[64], text[256];
  snprintf(dir, sizeof dir, "/proc/self/task/%ld", t->number);
  if (rift_read_start(dir, "schedstat", text, sizeof text)) *used_ns = atoll(text);
  if (!rift_read_start(dir, "stat", text, sizeof text)) return false;
  const char *state = strrchr(text, ')');
  return state && state[1] == ' ' && state[2] == 'R';
#endif
}

/* How many threads that count as running are blocked: they are not ready for a processor
   and used one for less than half of the `past_ms` since the last look. One that only
   waits for the lock, which the caller holds, used more. */
static int rift_count_blocked(int64_t past_ms) {
  int active = 0;
  for (RiftThread *t = rift_workers; t; t = t->next) {
    int64_t before = t->used_ns;
    bool ready = rift_look_at(t, &t->used_ns);
    active += ready || t->used_ns - before > past_ms * 500000;
  }
  int blocked = (int)(rift_running - rift_coming) - active;
  return blocked > 0 ? blocked : 0;
}
#else
/* Not known here, so each thread that takes no task for RIFT_PATIENCE_MS counts. */
static int rift_count_blocked(int64_t past_ms) {
  (void)past_ms;
  return (int)rift_running;
}
#endif

/* Under a limit, how many threads can run tasks now. Out of line: written into the loop
   that runs tasks, it made `channels` 4% slower without a limit. */
static __attribute__((noinline, cold)) int rift_allowed(void) {
  static int64_t looked;
  int64_t now = rift_mono_ms();
  if (now - looked >= RIFT_PATIENCE_MS) {
    rift_blocked = rift_count_blocked(now - looked);
    looked = now;
  }
  return rift_processors + rift_blocked;
}

/* Whether a thread that does not count as running can take a task. */
static bool rift_can_take(void) {
  if (!rift_jobs && !rift_resumable) return false;
  return !rift_limited || rift_running < rift_processors || rift_running < rift_allowed();
}

/* Whether the thread, which counts as running, is one more than RIFT_TASKS allows. It
   started for a thread that was blocked, or to attend. */
static bool rift_is_surplus(void) {
  return rift_limited && rift_running > rift_processors && rift_running > rift_allowed();
}

/* Takes each loop from an owner that did nothing since the last look, or with `all` from
   each that is not in its poller. The owner finds out when its task waits or ends. */
static void rift_free_loops(bool all) {
  for (RiftLoop *l = rift_loops; l < rift_loops + rift_open_loops; l++) {
    uint64_t turns = __atomic_load_n(&l->turns, __ATOMIC_RELAXED);
    bool stuck = l->owner && !l->waiting && (all || turns == l->looked);
    l->looked = turns;
    if (!stuck) continue;
    rift_lock_loop(l);
    l->owner = NULL;
    rift_unlock_loop(l);
  }
}

static void *rift_watch(void *unused) {
  (void)unused;
  rift_enter_thread(0);
  rift_monitor = rift_self();
  for (;;) {
    while (!rift_has_backlog() && !rift_unattended() && !rift_has_busy_loop()) {
      rift_monitor_sleeps = true;
      rift_cond_until(-1);
    }
    rift_monitor_sleeps = false;
    if (rift_limited) rift_allowed(); /* The start of the time that is measured. */
    int64_t taken = rift_taken, end = rift_mono_ms() + RIFT_PATIENCE_MS;
    while (rift_mono_ms() < end) {
      RiftLoop *unattended = rift_unattended();
      rift_cond_until(rift_mono_ms() + RIFT_UNATTENDED_MS);
      rift_free_loops(false);
      if (unattended && !rift_coming && rift_unattended()) rift_add_worker(true);
    }
    if (rift_has_backlog() && taken == rift_taken && rift_can_take()) rift_add_worker(false);
  }
  return NULL;
}

/* Has `rift_watch` look at what waits. */
static void rift_alert(void) {
  static bool watched;
  if (!watched) watched = rift_new_thread(rift_watch, NULL);
  else if (rift_monitor_sleeps) {
    rift_monitor_sleeps = false;
    rift_signal(rift_monitor);
  }
}

static void rift_dispatch(void) {
  while (rift_has_backlog() && rift_running < rift_processors && rift_add_worker(false)) {}
  if (rift_has_backlog()) rift_alert();
}

/* The thread stops running its task. The caller holds the lock. */
static void rift_rest(int kind) {
  rift_running--;
  rift_sleeping[kind]++;
  rift_changes++;
  rift_dispatch();
  rift_settle();
}

static void rift_resume(int kind) {
  rift_sleeping[kind]--;
  rift_running++;
  rift_changes++;
}

static RiftFiber *rift_first_ready, *rift_last_ready;

/* Any thread goes on with `f`. The caller holds the lock. */
static void rift_make_ready(RiftFiber *f) {
  f->next_ready = NULL;
  if (rift_first_ready) rift_last_ready->next_ready = f;
  else rift_first_ready = f;
  rift_last_ready = f;
  rift_add(&rift_resumable, 1);
  rift_dispatch();
}

static void rift_wake_sleeper(RiftFiber *s) {
  if (s->awake) return;
  s->awake = true;
  if (!s->parked) {
    rift_resume(s->kind);
    rift_signal(s);
    return;
  }
  rift_sleeping[s->kind]--;
  rift_changes++;
  rift_make_ready(s);
}

#if RIFT_FIBERS
/* Saves the registers that a call keeps on the stack, stores its address in
   `save`, and goes on with the stack `to`. */
void rift_switch(void **save, void *to);
#ifdef __APPLE__
#define RIFT_SWITCH_NAME "_rift_switch"
#else
#define RIFT_SWITCH_NAME "rift_switch"
#endif
#ifdef __aarch64__
/* The processor expects a `ret` to go back to the last call, which a switch does not. A
   jump is predicted from where it went before: a ring of 100 tasks takes 7% less time.
   Branch target identification lets only a `ret` reach the place after a call. */
#ifdef __ARM_FEATURE_BTI_DEFAULT
#define RIFT_SWITCH_RETURN "ret"
#else
#define RIFT_SWITCH_RETURN "br x30"
#endif
__asm__(
  ".text\n.p2align 4\n.globl " RIFT_SWITCH_NAME "\n" RIFT_SWITCH_NAME ":\n"
  "  sub sp, sp, #160\n"
  "  stp x19, x20, [sp, #0]\n  stp x21, x22, [sp, #16]\n  stp x23, x24, [sp, #32]\n"
  "  stp x25, x26, [sp, #48]\n  stp x27, x28, [sp, #64]\n  stp d8, d9, [sp, #80]\n"
  "  stp d10, d11, [sp, #96]\n  stp d12, d13, [sp, #112]\n  stp d14, d15, [sp, #128]\n"
  "  stp x29, x30, [sp, #144]\n"
  "  mov x9, sp\n  str x9, [x0]\n  mov sp, x1\n"
  "  ldp x19, x20, [sp, #0]\n  ldp x21, x22, [sp, #16]\n  ldp x23, x24, [sp, #32]\n"
  "  ldp x25, x26, [sp, #48]\n  ldp x27, x28, [sp, #64]\n  ldp d8, d9, [sp, #80]\n"
  "  ldp d10, d11, [sp, #96]\n  ldp d12, d13, [sp, #112]\n  ldp d14, d15, [sp, #128]\n"
  "  ldp x29, x30, [sp, #144]\n"
  "  add sp, sp, #160\n  " RIFT_SWITCH_RETURN "\n");
#define RIFT_SAVED_WORDS 20
#define RIFT_SAVED_RETURN 19 /* The place of x30. */
#else
__asm__(
  ".text\n.p2align 4\n.globl " RIFT_SWITCH_NAME "\n" RIFT_SWITCH_NAME ":\n"
  "  pushq %rbp\n  pushq %rbx\n  pushq %r12\n  pushq %r13\n  pushq %r14\n  pushq %r15\n"
  "  movq %rsp, (%rdi)\n  movq %rsi, %rsp\n"
  "  popq %r15\n  popq %r14\n  popq %r13\n  popq %r12\n  popq %rbx\n  popq %rbp\n"
  "  ret\n");
#define RIFT_SAVED_WORDS 8 /* The last is the return address of the first function. */
#define RIFT_SAVED_RETURN 6
#endif

/* The first call on a stack after a switch to it. The thread keeps the lock `held`
   during the switch, or none when it is NULL. ThreadSanitizer takes each stack for a
   thread, so it is told that one gives up the lock and the other takes it. */
static void rift_arrive(pthread_mutex_t *held) {
#ifdef RIFT_TSAN
  if (!held) return;
  __tsan_mutex_pre_lock(held, 0);
  __tsan_mutex_post_lock(held, 0, 0);
#else
  (void)held;
#endif
}

static void rift_go_to(RiftFiber *from, RiftFiber *to, pthread_mutex_t *held) {
  rift_me()->fiber = to;
#ifdef RIFT_TSAN
  if (held) {
    __tsan_mutex_pre_unlock(held, 0);
    __tsan_mutex_post_unlock(held, 0);
  }
  __tsan_switch_to_fiber(to->tsan, 0);
#else
  (void)held;
#endif
  rift_switch(&from->sp, to->sp);
}

/* Leaves a mapped stack for the stack of the thread, in `rift_enter_fiber`. */
static void rift_leave_fiber(RiftFiber *f) {
  f->light = false;
  rift_go_to(f, rift_me()->own, &rift_task_lock);
  rift_arrive(&rift_task_lock);
}

/* As rift_leave_fiber, with the lock of `l` in place of the other. The task goes on
   without a lock. */
static void rift_leave_light(RiftFiber *f, RiftLoop *l) {
  f->light = true;
  rift_me()->parked_in = l;
  rift_go_to(f, rift_me()->own, &l->lock);
  rift_arrive(NULL);
}

/* Goes on with `f` until its task waits or it has no more to do. Returns the loop whose
   lock the thread has then, or NULL when it has the lock of the tasks. */
static RiftLoop *rift_enter_fiber(RiftFiber *f) {
  rift_go_to(rift_me()->own, f, f->light ? NULL : &rift_task_lock);
  RiftThread *me = rift_me();
  RiftLoop *l = me->parked_in;
  me->parked_in = NULL;
  rift_arrive(l ? &l->lock : &rift_task_lock);
  return l;
}
#else
static void rift_leave_fiber(RiftFiber *f) { (void)f; }
#endif

static void rift_place_timer(RiftTimers *t, size_t at, RiftFiber *f) {
  t->at[at - 1] = f;
  f->timer = at;
}

/* Puts `f` at the free place `at`, or where the order of the deadlines wants it. */
static void rift_sift_timer(RiftTimers *t, size_t at, RiftFiber *f) {
  for (; at > 1 && t->at[at / 2 - 1]->deadline > f->deadline; at /= 2)
    rift_place_timer(t, at, t->at[at / 2 - 1]);
  for (;;) {
    size_t child = at * 2;
    if (child < t->count && t->at[child]->deadline < t->at[child - 1]->deadline) child++;
    if (child > t->count || t->at[child - 1]->deadline >= f->deadline) break;
    rift_place_timer(t, at, t->at[child - 1]);
    at = child;
  }
  rift_place_timer(t, at, f);
}

/* False without memory. */
static bool rift_add_timer(RiftTimers *t, RiftFiber *f, int64_t end) {
  if (t->count == t->room) {
    size_t room = t->room ? t->room * 2 : 16;
    RiftFiber **at = realloc(t->at, room * sizeof(*at));
    if (!at) return false;
    t->at = at;
    t->room = room;
  }
  f->deadline = end;
  t->at[t->count] = f; /* So that every place holds one. */
  __atomic_store_n(&t->count, t->count + 1, __ATOMIC_RELAXED);
  rift_sift_timer(t, t->count, f);
  return true;
}

static void rift_clear_timer(RiftTimers *t, RiftFiber *f) {
  size_t at = f->timer;
  if (!at) return;
  f->timer = 0;
  RiftFiber *last = t->at[t->count - 1];
  __atomic_store_n(&t->count, t->count - 1, __ATOMIC_RELAXED);
  if (last != f) rift_sift_timer(t, at, last);
}

/* The time `end` is new for the loop. The caller holds the lock of the loop. */
static void rift_wait_shorter(RiftLoop *l, int64_t end) {
  if (!l->waiting || end >= l->until) return;
  l->until = end;
  rift_interrupt_poller(&l->poller);
}

/* Opens the poller of the next loop. Returns an error of the system, or 0. */
static int rift_open_loop(void) {
  RiftLoop *l = &rift_loops[rift_open_loops];
  int err = rift_open_poller(&l->poller);
  if (err) return err;
  if (rift_open_loops) pthread_mutex_init(&l->lock, NULL);
  l->turn_ns = RIFT_LONG_TURN_NS; /* Not known. */
  rift_open_loops++;
  return 0;
}

/* False when no poller can open, or without memory. */
static bool rift_set_timer(RiftFiber *f, int64_t end) {
  if (!rift_open_loops && rift_open_loop()) return false;
  if (!rift_add_timer(&rift_timers, f, end)) return false;
  rift_lock_loop(rift_loops);
  rift_wait_shorter(rift_loops, end);
  rift_unlock_loop(rift_loops);
  return true;
}

/* A deadline that never comes is INT64_MAX, and none is negative. */
static int rift_kind_until(int kind, int64_t end) {
  return end < 0 || end == INT64_MAX ? kind : RIFT_FOR_TIME;
}

/* Sleeps until another task wakes this one or the time comes. The caller holds
   the lock and has put `rift_self()` where its waker looks. The task can go on
   with another thread. */
static void rift_sleep(int kind, int64_t end) {
  RiftFiber *me = rift_self();
  me->awake = false;
  me->kind = rift_kind_until(kind, end);
  if (end == INT64_MAX) end = -1;
  if (me->task) me->task->sleeper = me;
  if (me->mapped && (end < 0 || rift_set_timer(me, end))) {
    rift_sleeping[me->kind]++;
    rift_changes++;
    me->parked = true;
    rift_leave_fiber(me);
    me->parked = false;
    rift_clear_timer(&rift_timers, me);
  } else {
    if (rift_unattended() && !rift_coming) rift_add_worker(true);
    rift_rest(me->kind);
    while (!me->awake && (end < 0 || rift_mono_ms() < end)) rift_cond_until(end);
  }
  if (me->task) me->task->sleeper = NULL;
  if (me->awake) return;
  me->awake = true;
  rift_resume(me->kind);
}

/* Takes `s` out of `list`, when it is there. */
static void rift_unlink_sleeper(RiftFiber **list, RiftFiber *s) {
  while (*list && *list != s) list = &(*list)->next;
  if (*list) *list = s->next;
}

static void rift_wake_all(RiftFiber **list) {
  while (*list) {
    RiftFiber *s = *list;
    *list = s->next;
    rift_wake_sleeper(s);
  }
}

/* Sleeps in `list` until it is woken, or for another reason of the caller. */
static void rift_sleep_in(RiftFiber **list, int kind, int64_t end) {
  RiftFiber *me = rift_self();
  me->next = *list;
  *list = me;
  rift_sleep(kind, end);
  rift_unlink_sleeper(list, me);
}

static void rift_enqueue(RiftQueue *q, RiftArm *a) {
  a->next = NULL;
  a->link = q->last ? q->last : &q->first;
  *a->link = a;
  q->last = &a->next;
}

static void rift_dequeue(RiftQueue *q, RiftArm *a) {
  *a->link = a->next;
  if (a->next) a->next->link = a->link;
  else q->last = a->link;
}

typedef struct {
  RiftHandle handle;
  bool closed;
  int64_t capacity, len;
  RiftVal *ring; /* `room` places, of which `len` from `first` on hold a message. */
  int64_t room, first;
  RiftQueue receivers, senders;
} RiftChannel;

/* The watch of `fd`, or NULL when it has none yet. */
static RiftWatch *rift_watch_at(int fd) {
  if (fd >= RIFT_WATCH_PAGE * RIFT_WATCH_PAGES) return NULL;
  RiftWatch *page = __atomic_load_n(&rift_watches[fd / RIFT_WATCH_PAGE], __ATOMIC_ACQUIRE);
  return page ? &page[fd % RIFT_WATCH_PAGE] : NULL;
}

/* How many events were reported for `fd`. A task reads this before a call that can find
   the descriptor not ready. When the count is another as it goes to sleep, it tries again. */
static uint64_t rift_seen(int fd, int dir) {
  RiftWatch *w = rift_watch_at(fd);
  return w ? __atomic_load_n(&w->events[dir], __ATOMIC_ACQUIRE) : 0;
}

/* The poller said that nothing comes after the bytes that wait to be read. */
static bool rift_ended(int fd) {
  RiftWatch *w = rift_watch_at(fd);
  return w && __atomic_load_n(&w->ended, __ATOMIC_ACQUIRE);
}

static RiftQueue *rift_queue_of(RiftArm *a) {
  if (a->op == RIFT_READY) return &rift_watch_at(a->fd)->waiting[a->dir];
  if (a->op == RIFT_WAIT) return &((RiftTask *)a->target.data.p)->waiting;
  RiftChannel *c = a->target.data.p;
  return a->op == RIFT_RECV ? &c->receivers : &c->senders;
}

/* The loop counts an arm that waits for a descriptor, so that its owner looks at `waiting`.
   False when the descriptor had an event since the task looked at it, or moved. */
static bool rift_count_arm(RiftArm *a, int by) {
  RiftWatch *w = rift_watch_at(a->fd);
  RiftLoop *l = rift_lock_home(w);
  w->arms[a->dir] += by;
  l->waits += by;
  bool same = w->polled[a->dir] && w->events[a->dir] == a->seen;
  rift_unlock_loop(l);
  return same;
}

/* Returns the place of an arm that can go on already, or -1. */
static int64_t rift_join_queues(RiftChoice *choice) {
  int64_t ready = -1;
  for (int64_t i = 0; i < choice->count; i++) {
    RiftArm *a = &choice->arms[i];
    a->choice = choice;
    rift_enqueue(rift_queue_of(a), a);
    if (a->op == RIFT_READY && !rift_count_arm(a, 1) && ready < 0) ready = i;
  }
  return ready;
}

static void rift_leave_queues(RiftChoice *choice) {
  for (int64_t i = 0; i < choice->count; i++) {
    RiftArm *a = &choice->arms[i];
    rift_dequeue(rift_queue_of(a), a);
    if (a->op == RIFT_READY) rift_count_arm(a, -1);
  }
}

/* Ends the wait of a task that sleeps with `a`. */
static void rift_commit(RiftArm *a, bool closed) {
  RiftChoice *choice = a->choice;
  int64_t at = a - choice->arms;
  choice->selected = closed ? choice->count + 1 + at : at;
  rift_leave_queues(choice);
  rift_wake_sleeper(choice->sleeper);
}

/* As rift_watch_at, and makes the watch. NULL without memory. The caller holds the lock. */
static RiftWatch *rift_watch_of(int fd) {
  if (fd < RIFT_WATCH_PAGE * RIFT_WATCH_PAGES && !rift_watches[fd / RIFT_WATCH_PAGE]) {
    RiftWatch *page = calloc(RIFT_WATCH_PAGE, sizeof(RiftWatch));
    __atomic_store_n(&rift_watches[fd / RIFT_WATCH_PAGE], page, __ATOMIC_RELEASE);
  }
  return rift_watch_at(fd);
}

/* The descriptor gives up its place. */
static void rift_displace(int fd) {
  RiftWatch *w = rift_watch_at(fd);
  if (w && __atomic_exchange_n(&w->placed, false, __ATOMIC_ACQ_REL))
    __atomic_sub_fetch(&rift_loops[__atomic_load_n(&w->loop, __ATOMIC_ACQUIRE)].watched, 1, __ATOMIC_RELAXED);
}

/* The socket of `fd` goes on under another number. The caller holds the lock. */
static void rift_forget_fd(int fd) {
  RiftWatch *w = rift_watch_at(fd);
  if (w && (w->polled[0] || w->polled[1])) rift_unpoll_fd(&rift_loops[w->loop].poller, fd);
}

/* `fd` is new, and what is known about its number is of a descriptor that was closed.
   Its watch counts events from now on: a close before the first wait is one. */
static void rift_new_fd(int fd) {
  rift_lock();
  RiftWatch *w = rift_watch_of(fd);
  if (w) {
    rift_displace(fd);
    for (int dir = 0; dir < 2; dir++) __atomic_store_n(&w->polled[dir], false, __ATOMIC_RELAXED);
    __atomic_store_n(&w->ended, false, __ATOMIC_RELAXED);
  }
  rift_unlock();
}

static RiftLoop *rift_emptiest_loop(void) {
  while (rift_open_loops < rift_used_loops && !rift_open_loop()) {}
  RiftLoop *best = rift_loops;
  for (int i = 1; i < rift_used_loops && i < rift_open_loops; i++)
    if (__atomic_load_n(&rift_loops[i].watched, __ATOMIC_RELAXED) <
        __atomic_load_n(&best->watched, __ATOMIC_RELAXED)) best = &rift_loops[i];
  return best;
}

/* Gives the descriptor a place in a loop, or another one after the number of loops
   changed. The caller holds the lock. */
static void rift_place(int fd, RiftWatch *w) {
  if (w->placed && w->placing == rift_placing) return;
  RiftLoop *best = rift_emptiest_loop(), *l = rift_lock_home(w);
  bool used = w->light[0] || w->light[1] || w->arms[0] || w->arms[1];
  bool crowded = __atomic_load_n(&l->watched, __ATOMIC_RELAXED) > __atomic_load_n(&best->watched, __ATOMIC_RELAXED) + 1;
  bool moves = !used && (!w->placed || l - rift_loops >= rift_used_loops || crowded);
  if (moves && best != l) {
    if (w->polled[0] || w->polled[1]) rift_unpoll_fd(&l->poller, fd);
    for (int dir = 0; dir < 2; dir++) __atomic_store_n(&w->polled[dir], false, __ATOMIC_RELAXED);
  }
  if (moves) {
    if (w->placed) __atomic_sub_fetch(&l->watched, 1, __ATOMIC_RELAXED);
    __atomic_add_fetch(&best->watched, 1, __ATOMIC_RELAXED);
    __atomic_store_n(&w->placed, true, __ATOMIC_RELEASE);
    __atomic_store_n(&w->loop, (int)(best - rift_loops), __ATOMIC_RELEASE);
  }
  __atomic_store_n(&w->placing, rift_placing, __ATOMIC_RELEASE);
  rift_unlock_loop(l);
}

/* Has a poller report when `fd` becomes ready in `dir`. With `again`, it says so also
   when it did before and the descriptor is ready now. */
static int rift_poll_for(int fd, int dir, bool again) {
  RiftWatch *w = again ? NULL : rift_watch_at(fd);
  if (w && __atomic_load_n(&w->polled[dir], __ATOMIC_ACQUIRE) &&
      __atomic_load_n(&w->placing, __ATOMIC_RELAXED) == __atomic_load_n(&rift_placing, __ATOMIC_RELAXED)) return 0;
  rift_lock();
  int err = rift_open_loops ? 0 : rift_open_loop();
  w = err ? NULL : rift_watch_of(fd);
  if (!err && !w) err = ENOMEM;
  if (!err) rift_place(fd, w);
  if (!err && (again || !w->polled[dir])) {
    err = rift_poll_fd(&rift_loops[w->loop].poller, fd, dir, w->polled[dir], w->polled[!dir]);
    if (!err) __atomic_store_n(&w->polled[dir], true, __ATOMIC_RELEASE);
  }
  rift_unlock();
  return err;
}

/* Ends the wait of a light task, which the caller then makes ready. The caller holds the
   lock of the loop. */
static void rift_end_light(RiftLoop *l, RiftFiber *f, int outcome) {
  f->watch->light[f->dir] = NULL;
  rift_clear_timer(&l->timers, f);
  l->waits--;
  f->outcome = outcome;
}

static void rift_wake_arms(RiftWatch *w, int dir) {
  while (w->waiting[dir].first) rift_commit(w->waiting[dir].first, false);
}

/* The caller holds the lock of the loop. Returns the light task that waited, or NULL. */
static RiftFiber *rift_count_event(RiftLoop *l, RiftWatch *w, int dir) {
  RiftFiber *f = w->light[dir];
  __atomic_store_n(&w->events[dir], w->events[dir] + 1, __ATOMIC_RELEASE);
  if (f) rift_end_light(l, f, 0);
  return f;
}

/* A task that waits for the descriptor must look at its socket again. The caller holds
   the lock. */
static void rift_fd_ready(int fd, int dir) {
  RiftWatch *w = rift_watch_at(fd);
  if (!w) return; /* Then no task can wait for it. */
  RiftLoop *l = rift_lock_home(w);
  RiftFiber *f = rift_count_event(l, w, dir);
  rift_unlock_loop(l);
  if (f) rift_make_ready(f);
  rift_wake_arms(w, dir);
}

/* Wakes `t`, which was cancelled, when it waits as a light task. The caller holds the lock. */
static void rift_cancel_light(RiftTask *t) {
  RiftWatch *w = __atomic_load_n(&t->watch, __ATOMIC_SEQ_CST);
  if (!w) return;
  RiftLoop *l = rift_lock_home(w);
  RiftFiber *f = NULL;
  for (int dir = 0; dir < 2 && !f; dir++) if (w->light[dir] && w->light[dir]->task == t) f = w->light[dir];
  if (f) rift_end_light(l, f, ECANCELED);
  rift_unlock_loop(l);
  if (f) rift_make_ready(f);
}

#if RIFT_FIBERS
/* Waits for a descriptor that had `seen` events, and for nothing else, until `end`,
   without the lock of the tasks. Returns 0, ETIMEDOUT, or ECANCELED, or -1 when the task
   must wait as others do: for a direction that another task waits for, on a stack that
   was not mapped, or without memory. */
static int rift_wait_light(int fd, int dir, uint64_t seen, int64_t end) {
  RiftFiber *me = rift_self();
  if (!me->mapped) return -1;
  RiftWatch *w = rift_watch_at(fd);
  RiftLoop *l = rift_lock_home(w);
  /* The descriptor moved after the caller gave it to a poller, or it had an event. */
  if (!w->polled[dir] || w->events[dir] != seen) {
    rift_unlock_loop(l);
    return 0;
  }
  bool timed = end >= 0 && end != INT64_MAX;
  if (w->light[dir] || (timed && !rift_add_timer(&l->timers, me, end))) {
    rift_unlock_loop(l);
    return -1;
  }
  me->watch = w;
  me->dir = dir;
  w->light[dir] = me;
  l->waits++;
  if (RIFT_CAN_CANCEL && me->task) {
    /* Before it reads `cancelled`: the task that cancels this one writes that and then
       reads `watch`, so one of the two sees the other. */
    __atomic_store_n(&me->task->watch, w, __ATOMIC_SEQ_CST);
    if (__atomic_load_n(&me->task->cancelled, __ATOMIC_SEQ_CST)) {
      rift_end_light(l, me, ECANCELED);
      rift_unlock_loop(l);
      return ECANCELED;
    }
  }
  if (timed) rift_wait_shorter(l, end);
  rift_leave_light(me, l);
  return me->outcome;
}
#else
static int rift_wait_light(int fd, int dir, uint64_t seen, int64_t end) {
  (void)fd, (void)dir, (void)seen, (void)end;
  return -1;
}
#endif

/* Makes `f` the last of the tasks that the owner of the loop goes on with. The caller
   holds the lock of the loop. It can be a thread that lost the loop to `rift_free_loops`
   between its look at the poller and this call, and then the new owner can wait already. */
static void rift_append_ready(RiftLoop *l, RiftFiber *f) {
  f->next_ready = NULL;
  if (l->first) l->last->next_ready = f;
  else l->first = f;
  l->last = f;
  if (l->waiting) rift_interrupt_poller(&l->poller);
}

/* Counts what the poller of `l` reported, and wakes the tasks that wait for it or for a
   time that is over. `locked` says whether the caller holds the lock of the tasks. */
static void rift_take_events(RiftLoop *l, const RiftEvent *events, int count, bool locked) {
  for (int i = 0; i < count; i++) {
    RiftWatch *w = rift_watch_at(events[i].fd);
    /* The descriptor can have moved since. */
    RiftLoop *home = rift_lock_home(w);
    RiftFiber *woken[2] = {0};
    bool arms = false;
    /* Before the count, so a task that knows of the event knows of the end too. */
    if (events[i].ended) __atomic_store_n(&w->ended, true, __ATOMIC_RELAXED);
    for (int dir = 0; dir < 2; dir++) {
      if (!events[i].ready[dir]) continue;
      woken[dir] = rift_count_event(home, w, dir);
      arms |= w->arms[dir] > 0;
      if (woken[dir] && home == l) {
        rift_append_ready(l, woken[dir]);
        woken[dir] = NULL;
      }
    }
    rift_unlock_loop(home);
    if (!arms && !woken[0] && !woken[1]) continue;
    if (!locked) rift_lock();
    for (int dir = 0; dir < 2; dir++) {
      if (woken[dir]) rift_make_ready(woken[dir]);
      if (events[i].ready[dir]) rift_wake_arms(w, dir);
    }
    if (!locked) rift_unlock();
  }
  if (l != rift_loops && !__atomic_load_n(&l->timers.count, __ATOMIC_RELAXED)) return;
  int64_t now = rift_mono_ms();
  rift_lock_loop(l);
  while (l->timers.count && l->timers.at[0]->deadline <= now) {
    RiftFiber *f = l->timers.at[0];
    rift_end_light(l, f, ETIMEDOUT);
    rift_append_ready(l, f);
  }
  rift_unlock_loop(l);
  if (l != rift_loops || !__atomic_load_n(&rift_timers.count, __ATOMIC_RELAXED)) return;
  if (!locked) rift_lock();
  while (rift_timers.count && rift_timers.at[0]->deadline <= now) {
    RiftFiber *f = rift_timers.at[0];
    rift_clear_timer(&rift_timers, f);
    rift_wake_sleeper(f);
  }
  if (!locked) rift_unlock();
}

/* Whether another thread is worth it for the tasks that the owner cannot go on with yet. */
static bool rift_shares(RiftLoop *l) {
  if (rift_processors == 1 || __atomic_load_n(&l->turn_ns, __ATOMIC_RELAXED) < RIFT_LONG_TURN_NS) return false;
  rift_lock_loop(l);
  bool several = l->first && l->first->next_ready;
  rift_unlock_loop(l);
  return several;
}

/* Leaves the tasks that are ready to all threads, but for the first with `keep`. The
   caller holds the lock of the tasks. */
static void rift_share_ready(RiftLoop *l, bool keep) {
  rift_lock_loop(l);
  RiftFiber **from = keep && l->first ? &l->first->next_ready : &l->first, *f = *from;
  *from = NULL;
  l->last = l->first;
  rift_unlock_loop(l);
  while (f) {
    RiftFiber *next = f->next_ready;
    rift_make_ready(f);
    f = next;
  }
}

static void rift_task_destroy(RiftHandle *handle, int depth, RiftDead *dead) {
  RiftTask *t = (RiftTask *)handle;
  RiftAncestry *a = t->ancestry;
  while (a && rift_last(a)) {
    RiftAncestry *parent = a->parent;
    free(a);
    a = parent;
  }
  rift_drop_at(t->result, depth, dead);
  free(t->error);
  free(t);
}

static void rift_unqueue(RiftTask *t) {
  if (t->earlier) t->earlier->later = t->later;
  else rift_first_job = t->later;
  if (t->later) t->later->earlier = t->earlier;
  else rift_last_job = t->earlier;
  t->queued = false;
  rift_add(&rift_jobs, -1);
  rift_add(&rift_taken, 1);
}

/* Runs a task that is on no queue. The caller holds the lock, and has it again
   when the task ended. */
static void rift_run_task(RiftTask *t) {
  RiftFiber *me = rift_self();
  RiftTask *outer = me->task;
  jmp_buf *outer_catcher = me->catcher;
  jmp_buf here;
  RiftVal result;
  char *error;
  rift_unlock();
  me->task = t;
  if (!RIFT_SETJMP(here)) {
    me->catcher = &here;
    result = t->run(NULL, 0, t->args, t->count);
    error = NULL;
  } else {
    result = rift_val_unit();
    error = me->caught;
  }
  me->task = outer;
  me->catcher = outer_catcher;
  rift_lock();
  t->result = result;
  t->error = error;
  t->done = true;
  if (t->helper) rift_helpers--;
  else if (--rift_live == 0 && rift_entry_over) rift_signal(rift_finisher);
  if (RIFT_CAN_CANCEL) {
    RiftTask **link = &rift_active;
    while (*link != t) link = &(*link)->next;
    *link = t->next;
    if (t->wake[0] >= 0) close(t->wake[0]);
    if (t->wake[1] >= 0) close(t->wake[1]);
    rift_wake_all(&rift_cancellers);
  }
  while (t->waiting.first) rift_commit(t->waiting.first, false);
  rift_unlock();
  rift_drop(rift_handle(&t->handle));
  rift_lock();
}

static RiftTask *rift_take_job(void) {
  RiftTask *t = rift_first_job;
  if (t) rift_unqueue(t);
  return t;
}

#if RIFT_FIBERS
static __attribute__((noreturn)) void rift_run_entry(void);

/* The first function on a mapped stack. A stack without a job is the entry's. */
static __attribute__((noreturn)) void rift_fiber_main(void) {
  rift_arrive(&rift_task_lock);
  RiftFiber *me = rift_self();
  if (!me->job) rift_run_entry();
  for (;;) {
    while (me->job) {
      rift_run_task(me->job);
      me->job = rift_resumable ? NULL : rift_take_job();
    }
    me->ended = true;
    rift_leave_fiber(me);
    me->ended = false;
  }
}

/* Stacks of tasks that ended, for the next ones. */
static RiftFiber *rift_spare_stacks;
static int rift_spare_count;

/* Mapped stacks begin at one of RIFT_STACK_STARTS places, RIFT_STACK_STEP
   bytes apart. With one place, the same frame of every waiting task is at the
   same offset in a page, and these frames compete for the same cache lines. */
#define RIFT_STACK_STARTS 32
#define RIFT_STACK_STEP 256

/* A mapped stack that starts with `job`, or NULL when the system has none. The
   caller holds the lock, or is the only thread. */
static RiftFiber *rift_map_fiber(RiftTask *job, size_t size) {
  static unsigned mapped;
  RiftFiber *f = rift_spare_stacks;
  if (f && job) {
    rift_spare_stacks = f->next;
    rift_spare_count--;
    f->job = job;
    return f;
  }
  int flags = MAP_PRIVATE | MAP_ANON;
#ifdef __linux__
  flags |= MAP_NORESERVE | MAP_STACK;
#endif
  size_t guard = (size_t)sysconf(_SC_PAGESIZE);
  size = (size + guard - 1) / guard * guard + guard;
  char *map = mmap(NULL, size, PROT_READ | PROT_WRITE, flags, -1, 0);
  if (map == MAP_FAILED) return NULL;
  if (mprotect(map, guard, PROT_NONE)) { munmap(map, size); return NULL; }
  f = rift_new_fiber();
  f->mapped = true;
  f->job = job;
  f->map = map;
  f->map_size = size;
  f->stack_top = map + size - (size_t)(mapped++ % RIFT_STACK_STARTS) * RIFT_STACK_STEP;
  f->stack_share = size / 4;
  void **saved = (void **)f->stack_top - RIFT_SAVED_WORDS;
  saved[RIFT_SAVED_RETURN] = (void *)(uintptr_t)rift_fiber_main;
  f->sp = saved;
#ifdef RIFT_TSAN
  f->tsan = __tsan_create_fiber(0);
#endif
  return f;
}

static void rift_unmap_fiber(RiftFiber *f) {
#ifdef RIFT_TSAN
  __tsan_destroy_fiber(f->tsan);
#endif
  munmap(f->map, f->map_size);
  rift_give_up_fiber(f);
}

/* Keeps or frees a stack whose task ended. The caller holds the lock. */
static void rift_retire(RiftFiber *f) {
  if (rift_spare_count == rift_processors) { rift_unmap_fiber(f); return; }
  f->next = rift_spare_stacks;
  rift_spare_stacks = f;
  rift_spare_count++;
}

/* Goes on with `f` until its task waits or it has no more to do. The caller holds the
   lock, and has it again when this returns. */
static void rift_run_fiber(RiftFiber *f) {
  if (rift_unattended()) rift_alert();
  if (f->light) rift_unlock();
  RiftLoop *l = rift_enter_fiber(f);
  if (l) {
    /* From here on `f` can run on another thread. */
    rift_unlock_loop(l);
    rift_lock();
  } else if (f->ended) rift_retire(f);
}

/* As rift_run_fiber, for a light task, and without the lock. */
static void rift_run_light(RiftFiber *f) {
  RiftLoop *l = rift_enter_fiber(f);
  bool alone = l && !l->owner;
  if (l) rift_unlock_loop(l);
  else if (f->ended) rift_retire(f);
  if (alone) {
    rift_lock();
    rift_alert();
  }
  if (alone || !l) rift_unlock();
}

static RiftFiber *rift_take_ready(void) {
  RiftFiber *f = rift_first_ready;
  if (!f) return NULL;
  rift_first_ready = f->next_ready;
  rift_add(&rift_resumable, -1);
  rift_add(&rift_taken, 1);
  return f;
}

#define RIFT_JOB_TURN 64 /* One in so many turns is for a job, however many tasks are ready. */

/* Runs one task. False when there is none, when the thread is not to take one, and
   when the threads that run spend their time on the lock: then one less is faster,
   and this one leaves the tasks that are ready to the others. `rift_spin` takes one that waits too long. */
static bool rift_run_next(void) {
  RiftThread *me = rift_me();
  bool contended = me->contended;
  me->contended = false;
  if (contended && rift_running > 1 && !rift_jobs) return false;
  if (rift_is_surplus()) return false;
  RiftFiber *f = rift_first_job && rift_taken % RIFT_JOB_TURN == 0 ? NULL : rift_take_ready();
  if (!f) {
    RiftTask *job = rift_take_job();
    if (!job) return false;
    f = rift_map_fiber(job, RIFT_TASK_STACK);
    if (!f) { rift_run_task(job); return true; }
  }
  rift_dispatch();
  rift_run_fiber(f);
  return true;
}

static int64_t rift_mono_us(void) { return rift_mono_ns() / 1000; }

/* A thread without work looks for some before it sleeps, because a sleeping
   thread takes several microseconds to wake. It leaves a task that is ready to
   the threads that run, unless they took none for RIFT_RIPE_US: two tasks that
   wait for each other in turn are faster on one thread. It sleeps after
   RIFT_SPIN_US in which no task was taken. It calls rift_pause between
   two looks, because a look takes the cache line of the queue from the thread
   that runs. True when there is work. The caller holds the lock and counts as
   not running. */
#define RIFT_SPIN_US 50
#define RIFT_RIPE_US 3
static bool rift_spin(void) {
  if (rift_processors == 1) return rift_can_take();
  if (rift_spinning) return false;
  rift_spinning = true;
  rift_unlock();
  int64_t now = rift_mono_us(), since = now, taken = -1;
  while (!__atomic_load_n(&rift_jobs, __ATOMIC_RELAXED)) {
    int64_t count = __atomic_load_n(&rift_taken, __ATOMIC_RELAXED);
    if (count != taken) {
      taken = count;
      since = now;
    }
    bool ready = __atomic_load_n(&rift_resumable, __ATOMIC_RELAXED);
    if (now - since >= (ready ? RIFT_RIPE_US : RIFT_SPIN_US)) break;
    rift_pause();
    now = rift_mono_us();
  }
  rift_lock();
  rift_spinning = false;
  return rift_can_take();
}
#else
static bool rift_run_next(void) {
  if (rift_is_surplus()) return false;
  RiftTask *job = rift_take_job();
  if (!job) return false;
  if (rift_unattended()) rift_alert();
  rift_run_task(job);
  return true;
}
static bool rift_spin(void) { return false; }
static void rift_run_light(RiftFiber *f) { (void)f; } /* No task is light. */
#endif

/* How many loops a server uses. More threads answer more requests a second on Linux, up
   to a point, and none on macOS, where one thread is as fast as many and takes a quarter
   of the processor time. What is right depends on the system and the program, so
   the number is tried: twice as many loops stay when they make tasks go on RIFT_PACE_MORE
   times as often, and half as many when they do so RIFT_PACE_LESS times as often. After
   a trial that failed, the next is later, up to RIFT_PACE_LATEST_NS. */
#define RIFT_PACE_NS 20000000
#define RIFT_PACE_TURNS 200
#define RIFT_PACE_MORE 1.1
#define RIFT_PACE_LESS (1 / RIFT_PACE_MORE)
#define RIFT_PACE_LATEST_NS 3200000000
static int64_t rift_pace_at; /* The next look. A thread reads it without the lock. */
static struct {
  int64_t since, idle_ns;
  uint64_t turns;
  double rate;  /* Tasks a nanosecond, before the trial. */
  int before;   /* The number of loops before the trial, or 0. */
  bool moved;   /* The descriptors had time to take their places. */
  bool fewer;   /* The next trial is with less. */
  int64_t pause, paused_until;
} rift_pace;

static void rift_use_loops(int count) {
  __atomic_store_n(&rift_placing, rift_placing + 1, __ATOMIC_RELAXED);
  rift_used_loops = count;
}

/* Looks at the pace since the last time. The caller holds the lock. */
static void rift_set_pace(int64_t now) {
  int64_t idle_ns = 0, past = now - rift_pace.since;
  uint64_t turns = rift_count_light() + (uint64_t)rift_taken;
  for (int i = 0; i < rift_open_loops; i++)
    idle_ns += rift_loops[i].idle_ns + (rift_loops[i].waiting ? now - rift_loops[i].idle_since : 0);
  uint64_t done = turns - rift_pace.turns;
  int loops = rift_used_loops, most = rift_processors < RIFT_MOST_LOOPS ? rift_processors : RIFT_MOST_LOOPS;
  int64_t open = rift_open_loops < loops ? rift_open_loops : loops;
  double used = 1 - (double)(idle_ns - rift_pace.idle_ns) / ((double)past * (double)open);
  double rate = (double)done / (double)past;
  bool known = done >= RIFT_PACE_TURNS && past < 4 * (int64_t)RIFT_PACE_NS;
  rift_pace.since = now;
  rift_pace.turns = turns;
  rift_pace.idle_ns = idle_ns;
  __atomic_store_n(&rift_pace_at, now + RIFT_PACE_NS, __ATOMIC_RELAXED);
  if (rift_pace.before) {
    if (!rift_pace.moved) {
      rift_pace.moved = true;
      return;
    }
    bool more = loops > rift_pace.before;
    bool stays = known ? rate >= rift_pace.rate * (more ? RIFT_PACE_MORE : RIFT_PACE_LESS) : !more;
    if (stays) rift_pace.pause = 0;
    else {
      rift_use_loops(rift_pace.before);
      rift_pace.fewer = more;
      rift_pace.pause = rift_pace.pause ? rift_pace.pause * 2 : 5 * (int64_t)RIFT_PACE_NS;
      if (rift_pace.pause > RIFT_PACE_LATEST_NS) rift_pace.pause = RIFT_PACE_LATEST_NS;
      rift_pace.paused_until = now + rift_pace.pause;
    }
    rift_pace.before = 0;
    rift_pace.moved = false;
    return;
  }
  if (!known || now < rift_pace.paused_until) return;
  bool fewer = loops > 1 && (rift_pace.fewer || used < 0.2);
  if (!fewer && (used < 0.4 || loops == most)) return;
  rift_pace.fewer = false;
  rift_pace.before = loops;
  rift_pace.rate = rate;
  rift_use_loops(fewer ? loops / 2 : loops * 2 < most ? loops * 2 : most);
}

/* Goes on with the tasks of the loop, and with others that are ready, until there are no
   more and the poller has none either. The caller counts as running and does not hold
   the lock. False when `rift_free_loops` took the loop from it meanwhile. */
static bool rift_run_loop(RiftLoop *l) {
  RiftFiber *me = rift_self();
  RiftEvent events[RIFT_EVENTS];
  int64_t since = rift_mono_ns(), turns = 0;
  for (bool looked = true;;) {
    rift_lock_loop(l);
    bool mine = l->owner == me;
    RiftFiber *f = mine ? l->first : NULL;
    if (f) l->first = f->next_ready;
    rift_unlock_loop(l);
    if (!mine) return false;
    if (f) {
      __atomic_fetch_add(&l->turns, 1, __ATOMIC_RELAXED);
      __atomic_fetch_add(&l->tasks, 1, __ATOMIC_RELAXED);
      turns++;
      looked = false;
      rift_run_light(f);
    }
    if (__atomic_load_n(&rift_jobs, __ATOMIC_RELAXED) || __atomic_load_n(&rift_resumable, __ATOMIC_RELAXED)) {
      rift_lock();
      if (rift_run_next()) looked = false;
      rift_unlock();
    }
    if (f) continue;
    if (looked) return true;
    looked = true;
    int64_t now = rift_mono_ns();
    if (turns) {
      int64_t before = __atomic_load_n(&l->turn_ns, __ATOMIC_RELAXED);
      __atomic_store_n(&l->turn_ns, before + ((now - since) / turns - before) / 4, __ATOMIC_RELAXED);
    }
    if (now >= __atomic_load_n(&rift_pace_at, __ATOMIC_RELAXED)) {
      rift_lock();
      if (now >= rift_pace_at) rift_set_pace(now);
      rift_unlock();
    }
    since = now;
    turns = 0;
    __atomic_fetch_add(&l->turns, 1, __ATOMIC_RELAXED);
    rift_take_events(l, events, rift_poll(&l->poller, events, 0), false);
    if (rift_shares(l)) {
      rift_lock();
      rift_share_ready(l, true);
      rift_unlock();
    }
  }
}

/* Owns the loop while tasks wait in it: runs those it wakes, and waits in its poller for
   more. The caller holds the lock and counts as not running. It counts as running when
   this returns. True when it was called to take a task. */
static bool rift_attend(RiftLoop *l) {
  RiftFiber *me = rift_self();
  RiftEvent events[RIFT_EVENTS];
  bool called = false;
  rift_lock_loop(l);
  l->owner = me;
  l->called = false;
  rift_unlock_loop(l);
  for (;;) {
    int64_t end = l == rift_loops && rift_timers.count ? rift_timers.at[0]->deadline : INT64_MAX;
    rift_lock_loop(l);
    if (l->owner != me) {
      rift_unlock_loop(l);
      break;
    }
    if (!rift_is_wanted(l)) {
      l->owner = NULL;
      rift_unlock_loop(l);
      break;
    }
    if (l->timers.count && l->timers.at[0]->deadline < end) end = l->timers.at[0]->deadline;
    bool ready = l->first;
    l->until = end;
    l->waiting = !ready;
    rift_unlock_loop(l);
    int count = 0;
    if (!ready) {
      rift_settle();
      l->idle_since = rift_mono_ns();
      rift_unlock();
      count = rift_poll(&l->poller, events, end == INT64_MAX ? -1 : end);
      rift_lock();
      rift_lock_loop(l);
      l->waiting = false;
      rift_unlock_loop(l);
      l->idle_ns += rift_mono_ns() - l->idle_since;
      __atomic_fetch_add(&l->turns, 1, __ATOMIC_RELAXED);
      called = l->called;
      l->called = false;
    }
    /* It counts as a thread that comes for a task, so none is started for the first. */
    if (!called) {
      rift_coming++;
      rift_running++;
    }
    rift_take_events(l, events, count, true);
    rift_coming--;
    if (rift_running > rift_processors + rift_blocked) {
      /* Then others run the tasks. */
      rift_share_ready(l, false);
    } else {
      if (rift_shares(l)) rift_share_ready(l, true);
      rift_alert();
      rift_unlock();
      bool mine = rift_run_loop(l);
      rift_lock();
      if (!mine) return true;
    }
    if (called) {
      /* As in `rift_work`, it looks for one more before it waits again. */
      rift_running--;
      bool more = rift_spin();
      rift_running++;
      called = false;
      if (more) while (rift_run_next()) {}
    }
    rift_running--;
    if (rift_jobs || rift_resumable) rift_dispatch();
  }
  rift_running++;
  return called;
}

/* Runs tasks on a thread that counts as running, until there were none for
   `idle_ms`. The caller holds the lock. */
static void rift_work(int64_t idle_ms) {
  RiftFiber *me = rift_self();
  bool called = true;
  for (;;) {
    /* A thread that starts for a task that is ready spins first. */
    if (rift_jobs || !RIFT_FIBERS) while (rift_run_next()) {}
    rift_running--;
    rift_settle();
    /* A thread that was called for a task looks for one before it attends. */
    RiftLoop *loop = rift_unattended();
    if (called || rift_jobs || rift_resumable || !loop) {
      called = false;
      if (rift_spin()) {
        rift_running++;
        while (rift_run_next()) {}
        continue;
      }
      if (rift_jobs || rift_resumable) rift_dispatch();
      loop = rift_unattended();
    }
    if (loop) {
      called = rift_attend(loop);
      while (rift_run_next()) {}
      continue;
    }
    me->next = rift_idle;
    rift_idle = me;
    me->awake = false;
    int64_t end = idle_ms < 0 ? -1 : rift_mono_ms() + idle_ms;
    while (!me->awake && (end < 0 || rift_mono_ms() < end)) rift_cond_until(end);
    if (!me->awake) break;
    rift_coming--;
    called = true;
  }
  rift_unlink_sleeper(&rift_idle, me);
}

#define RIFT_IDLE_MS 1000
static void *rift_worker(void *unused) {
  (void)unused;
  rift_enter_thread(RIFT_TASK_STACK / 4);
  rift_enter_worker();
  rift_coming--;
  rift_work(RIFT_IDLE_MS);
  rift_leave_worker();
  return rift_leave_thread();
}

static void *rift_help(void *task) {
  rift_enter_thread(0);
  rift_run_task(task);
  rift_settle();
  return rift_leave_thread();
}

/* A helper is a call of the runtime that can block, and gets a thread at once.
   A program does not wait for it at its end. */
static RiftVal rift_start(RiftBoxedFn run, RiftVal *args, size_t count, RiftTask *parent, bool helper) {
  RiftTask *t = calloc(1, sizeof(*t) + count * sizeof(RiftVal));
  if (!t) rift_trap("out of memory");
  t->handle.rc = 2; /* One reference for the runtime and one for its caller. */
  t->handle.destroy = rift_task_destroy;
  t->run = run;
  t->count = count;
  t->helper = helper;
  t->wake[0] = t->wake[1] = -1;
  if (count) memcpy(t->args, args, count * sizeof(RiftVal));
  rift_lock();
  if (RIFT_CAN_CANCEL) {
    t->ancestry = malloc(sizeof(*t->ancestry));
    if (!t->ancestry) rift_trap("out of memory");
    t->ancestry->rc = 1;
    t->ancestry->parent = parent ? parent->ancestry : NULL;
    if (parent) rift_retain(parent->ancestry);
    t->cancelled = parent && rift_cancelled();
    t->next = rift_active;
    rift_active = t;
  }
  if (helper) {
    rift_helpers++;
    if (!rift_new_thread(rift_help, t)) rift_die("cannot start a thread for a task");
  } else {
    t->queued = true;
    t->earlier = rift_last_job;
    if (rift_last_job) rift_last_job->later = t;
    else rift_first_job = t;
    rift_last_job = t;
    rift_add(&rift_jobs, 1);
    rift_live++;
    rift_dispatch();
  }
  rift_unlock();
  return rift_handle(&t->handle);
}

static RiftVal rift_spawn(RiftBoxedFn run, RiftVal *args, size_t count, RiftTask *parent) {
  return rift_start(run, args, count, parent, false);
}

static void rift_deliver(RiftChoice *choice, RiftVal message) {
  choice->message = message;
  choice->received = true;
}

static void rift_channel_push(RiftChannel *c, RiftVal value) {
  if (c->len == c->room) {
    int64_t room = c->room ? c->room * 2 : 4;
    RiftVal *ring = malloc((size_t)room * sizeof(RiftVal));
    if (!ring) rift_trap("out of memory");
    for (int64_t i = 0; i < c->len; i++) ring[i] = c->ring[(c->first + i) & (c->room - 1)];
    free(c->ring);
    c->ring = ring;
    c->room = room;
    c->first = 0;
  }
  c->ring[(c->first + c->len++) & (c->room - 1)] = value;
}

static RiftVal rift_channel_pop(RiftChannel *c) {
  RiftVal value = c->ring[c->first];
  c->first = (c->first + 1) & (c->room - 1);
  c->len--;
  return value;
}

static void rift_channel_destroy(RiftHandle *handle, int depth, RiftDead *dead) {
  RiftChannel *c = (RiftChannel *)handle;
  while (c->len) rift_drop_at(rift_channel_pop(c), depth, dead);
  free(c->ring);
  free(c);
}

static RiftVal rift_channel(int64_t capacity) {
  if (capacity < 0) {
    char msg[96];
    snprintf(msg, sizeof(msg), "a channel needs a capacity of at least 0, not %" PRId64, capacity);
    rift_trap(msg);
  }
  RiftChannel *c = calloc(1, sizeof(*c));
  if (!c) rift_trap("out of memory");
  c->handle.rc = 1;
  c->handle.destroy = rift_channel_destroy;
  c->capacity = capacity;
  return rift_handle(&c->handle);
}

static int rift_channel_close(RiftVal channel) {
  RiftChannel *c = channel.data.p;
  rift_lock();
  bool closed = c->closed;
  c->closed = true;
  while (c->receivers.first) rift_commit(c->receivers.first, false);
  while (c->senders.first) rift_commit(c->senders.first, true);
  rift_unlock();
  if (closed) rift_trap("close of a channel that is closed");
  return 0;
}

static RiftVal rift_take_value(RiftArm *a) {
  RiftVal value = a->value;
  a->value = rift_val_unit();
  return value;
}

/* Does the operation if it can go on. A receiver sleeps only while there is no
   message, and a sender only while there is no room, so an operation gives its
   message to the task that waited longest, or takes the message of that task,
   and wakes no other. */
static bool rift_try_arm(RiftChoice *choice, int64_t i) {
  RiftArm *a = &choice->arms[i];
  if (a->op == RIFT_READY) return rift_seen(a->fd, a->dir) != a->seen;
  if (a->op == RIFT_WAIT) return ((RiftTask *)a->target.data.p)->done;
  RiftChannel *c = a->target.data.p;
  if (a->op == RIFT_SEND) {
    RiftArm *receiver = c->receivers.first;
    if (c->closed) {
      choice->selected = choice->count + 1 + i;
    } else if (receiver) {
      rift_deliver(receiver->choice, rift_take_value(a));
      rift_commit(receiver, false);
    } else if (c->len < c->capacity) {
      rift_channel_push(c, rift_take_value(a));
    } else return false;
    return true;
  }
  RiftArm *sender = c->senders.first;
  if (c->len) {
    rift_deliver(choice, rift_channel_pop(c));
    if (sender) rift_channel_push(c, rift_take_value(sender));
  } else if (sender) {
    rift_deliver(choice, rift_take_value(sender));
  } else if (!c->closed) return false;
  if (sender) rift_commit(sender, false);
  return true;
}

/* Does the first arm that can go on, or waits for one until `end`. `selected` is the
   place of the arm, `count` when the time is over, `count + 1 + place` for a
   send to a closed channel, and -1 when the task is cancelled. */
static RiftChoice rift_choose_kept(RiftArm *arms, int64_t count, int kind, int64_t end) {
  RiftChoice choice = { arms, count, -1, rift_val_unit(), false, rift_self() };
  rift_lock();
  for (int64_t i = 0; i < count && choice.selected < 0 && !rift_cancelled(); i++) {
    if (rift_try_arm(&choice, i) && choice.selected < 0) choice.selected = i;
  }
  if (choice.selected < 0 && end != 0 && !rift_cancelled()) {
    choice.selected = rift_join_queues(&choice);
    if (choice.selected >= 0) rift_leave_queues(&choice);
    else rift_sleep(kind, end);
    if (choice.selected < 0) rift_leave_queues(&choice);
  }
  if (choice.selected < 0 && !rift_cancelled()) choice.selected = count;
  rift_unlock();
  return choice;
}

/* As rift_choose_kept, and gives up the values that were not sent. */
static RiftChoice rift_choose_until(RiftArm *arms, int64_t count, int kind, int64_t end) {
  RiftChoice choice = rift_choose_kept(arms, count, kind, end);
  for (int64_t i = 0; i < count; i++) rift_drop(arms[i].value);
  return choice;
}

static RiftChoice rift_choose(RiftArm *arms, int64_t count, int64_t ms) {
  return rift_choose_until(arms, count, RIFT_FOR_TASK, ms ? rift_deadline(ms) : 0);
}

/* The Option of a receive, and Unit for another arm. */
static RiftVal rift_chosen_value(const RiftChoice *choice) {
  int64_t at = choice->selected;
  if (choice->received) return rift_val_some(choice->message);
  bool closed = at >= 0 && at < choice->count && choice->arms[at].op == RIFT_RECV;
  return closed ? rift_val_variant_unit(1) : rift_val_unit();
}

/* As rift_choose, with the Option of a receive, and Unit for another arm. */
static RiftVal rift_select(RiftArm *arms, int64_t count, int64_t ms, int64_t *selected) {
  RiftChoice choice = rift_choose(arms, count, ms);
  *selected = choice.selected;
  return rift_chosen_value(&choice);
}

/* A task that waits for its own job can run it. For another job it would not
   come back when it is cancelled. */
static bool rift_can_run_here(RiftTask *t) {
  RiftFiber *me = rift_self();
  if (!t->queued || (size_t)(me->stack_top - (char *)__builtin_frame_address(0)) > me->stack_share) return false;
  return !RIFT_CAN_CANCEL || !me->task || t->ancestry->parent == me->task->ancestry;
}

static RiftVal rift_wait(RiftVal task) {
  RiftTask *t = task.data.p;
  rift_lock();
  if (!rift_cancelled() && rift_can_run_here(t)) {
    rift_unqueue(t);
    rift_run_task(t);
  }
  bool done = t->done;
  rift_unlock();
  if (!done) {
    RiftArm arm = { .op = RIFT_WAIT, .target = task, .value = rift_val_unit() };
    rift_choose(&arm, 1, -1);
  }
  if (rift_cancelled()) return rift_val_unit();
  /* A task that is done does not change. */
  if (t->cancelled) rift_trap("waited for a task that was cancelled");
  if (t->error) rift_trap(t->error);
  return rift_dup(t->result);
}

static RiftVal rift_cancel(RiftVal task) {
  RiftTask *target = task.data.p;
  rift_lock();
  for (;;) {
    bool active = false;
    for (RiftTask *t = rift_active; t; t = t->next) {
      if (!rift_descends(t, target)) continue;
      active = true;
      if (t->cancelled) continue;
      __atomic_store_n(&t->cancelled, true, __ATOMIC_SEQ_CST);
      rift_wake(t->wake);
      if (t->sleeper) rift_wake_sleeper(t->sleeper);
      rift_cancel_light(t);
    }
    if (!active || rift_cancelled()) break;
    rift_sleep_in(&rift_cancellers, RIFT_FOR_TASK, -1);
  }
  bool ended = target->done && !target->cancelled;
  rift_unlock();
  if (!ended) return rift_val_variant_unit(1);
  if (target->error) rift_trap(target->error);
  return rift_val_some(rift_dup(target->result));
}

/* Waits for the tasks that are left when the entry ended.
   After an error of the entry, a task that sleeps is not waited for. */
static void rift_finish(bool failed) {
  rift_lock();
  rift_finisher = rift_self();
  rift_entry_over = true;
  rift_running--;
  rift_free_loops(true); /* This thread can own one, and it does not come back to it. */
  rift_dispatch();
  while (rift_live) {
    if (rift_unattended() && !rift_coming) rift_add_worker(true);
    int64_t end = -1;
    uint64_t changes = rift_changes + rift_count_light();
    if (rift_is_still()) {
      if (failed) break;
      rift_show_output();
      if (!rift_sleeps_for(RIFT_FOR_TIME)) {
        if (!rift_sleeps_for(RIFT_FOR_SOCKET)) rift_die("every task is waiting");
        end = rift_mono_ms() + 100; /* The system can report an event a moment later. */
      }
    }
    rift_cond_until(end);
    if (end >= 0 && rift_mono_ms() >= end && rift_is_still() && changes == rift_changes + rift_count_light())
      rift_die("the entry returned while tasks waited on the network");
  }
  rift_unlock();
}

/* Runs the entry and ends the program. The caller holds the lock. */
static __attribute__((noreturn)) void rift_run_entry(void) {
  RiftFiber *me = rift_self();
  jmp_buf here;
  rift_unlock();
  if (RIFT_SETJMP(here)) {
    char *error = me->caught;
    me->catcher = NULL;
    rift_finish(true);
    rift_die(error);
  }
  me->catcher = &here;
  RiftVal result = rift_entry();
  me->catcher = NULL;
  rift_finish(result.tag == RK_VARIANT && result.vtag == 1);
  exit(rift_exit_code(result));
}

#ifdef __linux__
/* The processors that the time limit of the control group in the directory `dir`
   allows, at least one, or LONG_MAX when it has no limit. */
static long rift_group_limit(const char *dir, bool version_2) {
  char text[64];
  long long quota = 0, period = 0;
  if (version_2) {
    /* "200000 100000", or "max 100000" */
    if (!rift_read_start(dir, "cpu.max", text, sizeof text)) return LONG_MAX;
    if (sscanf(text, "%lld %lld", &quota, &period) != 2) return LONG_MAX;
  } else {
    /* The quota is -1 without a limit. */
    if (rift_read_start(dir, "cpu.cfs_quota_us", text, sizeof text)) quota = atoll(text);
    if (rift_read_start(dir, "cpu.cfs_period_us", text, sizeof text)) period = atoll(text);
  }
  if (quota <= 0 || period <= 0) return LONG_MAX;
  return quota < period ? 1 : (long)(quota / period);
}

/* The lowest limit of the control group of this process and of those above it. A
   container can see its own group at the root, so the walk goes up to there. */
static long rift_time_limit(void) {
  char groups[4096];
  long least = LONG_MAX;
  if (!rift_read_start("/proc/self", "cgroup", groups, sizeof groups)) return least;
  char *rest = groups;
  for (char *line; (line = strsep(&rest, "\n"));) {
    /* "0::/path" in version 2, "4:cpu,cpuacct:/path" in version 1 */
    char *group = line;
    if (!strsep(&group, ":")) continue;
    char *kinds = strsep(&group, ":");
    if (!kinds || !group || *group != '/') continue;
    bool version_2 = !*kinds, has_time = version_2;
    for (char *kind; (kind = strsep(&kinds, ","));) has_time |= !strcmp(kind, "cpu");
    if (!has_time) continue;
    const char *root = version_2 ? "/sys/fs/cgroup" : "/sys/fs/cgroup/cpu";
    char dir[PATH_MAX];
    if (snprintf(dir, sizeof dir, "%s%s", root, group) >= (int)sizeof dir) continue;
    for (;;) {
      long limit = rift_group_limit(dir, version_2);
      if (limit < least) least = limit;
      char *end = strrchr(dir, '/');
      if ((size_t)(end - dir) < strlen(root)) break;
      *end = 0;
    }
  }
  return least;
}
#endif

/* How many processors this process can use, by the rules of `rift run`
   (std::thread::available_parallelism): on Linux those it may run on (`taskset`),
   and no more than the time limit of its control group (a container) allows. */
static int rift_count_processors(void) {
  long count = sysconf(_SC_NPROCESSORS_ONLN);
#ifdef __linux__
  unsigned long mask[128];
  long bytes = syscall(SYS_sched_getaffinity, 0, sizeof mask, mask);
  if (bytes > 0) {
    count = 0;
    for (size_t i = 0; i < (size_t)bytes / sizeof *mask; i++) count += __builtin_popcountl(mask[i]);
  }
  long limit = rift_time_limit();
  if (limit < count) count = limit;
#endif
  return count > 1 ? (int)count : 1;
}

/* The highest number that RIFT_TASKS can give. */
#define RIFT_MOST_TASKS 1024

/* On how many threads tasks run: the number in RIFT_TASKS, else one for each processor.
   `tasks_from_env` in `src/main.rs` has the same rules. */
static int rift_count_threads(void) {
  const char *text = getenv("RIFT_TASKS");
  if (!text || !*text) return rift_count_processors();
  bool digits = strspn(text, "0123456789") == strlen(text);
  unsigned long long count = digits ? strtoull(text, NULL, 10) : 0;
  if (count < 1 || count > RIFT_MOST_TASKS) {
    fprintf(stderr, "rift: RIFT_TASKS needs a number from 1 to %d, found `%s`\n", RIFT_MOST_TASKS, text);
    exit(2);
  }
  rift_limited = true;
  return (int)count;
}

/* Runs the program on the first thread. */
static __attribute__((noreturn)) void rift_run_program(void) {
  struct rlimit limit;
  size_t stack = (size_t)8 << 20;
  if (!getrlimit(RLIMIT_STACK, &limit) && limit.rlim_cur != RLIM_INFINITY) stack = (size_t)limit.rlim_cur;
  rift_enter_thread(stack / 4);
  rift_enter_worker();
  rift_processors = rift_count_threads();
  rift_on_trap = rift_end_task;
#if RIFT_FIBERS && !defined(RIFT_CALLS_C)
  RiftFiber *entry = rift_map_fiber(NULL, stack > RIFT_TASK_STACK ? stack : RIFT_TASK_STACK);
  if (entry) {
    rift_run_fiber(entry);
    rift_work(-1);
  }
#endif
  /* A C library can need the first thread, so the entry of a program that calls
     C stays on it. */
  rift_run_entry();
}

static int rift_send(RiftVal chan, RiftVal value) {
  RiftArm arm = { .op = RIFT_SEND, .target = chan, .value = value };
  if (rift_choose(&arm, 1, -1).selected > 0) rift_trap("send to a closed channel");
  return 0;
}

static RiftVal rift_receive_within(RiftVal chan, int64_t ms) {
  RiftArm arm = { .op = RIFT_RECV, .target = chan, .value = rift_val_unit() };
  int64_t selected;
  RiftVal opt = rift_select(&arm, 1, ms > 0 ? ms : 0, &selected);
  return selected == 0 ? rift_val_result_ok(opt) : rift_val_result_err(rift_val_text_lit("timed out"));
}

static RiftVal rift_recv(RiftVal chan, bool *received) {
  RiftArm arm = { .op = RIFT_RECV, .target = chan, .value = rift_val_unit() };
  if (received) {
    RiftChoice choice = rift_choose(&arm, 1, -1);
    *received = choice.received;
    return choice.message;
  }
  int64_t selected;
  return rift_select(&arm, 1, -1, &selected);
}
