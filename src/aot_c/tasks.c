/* A task is a job on a queue. As many threads as the machine has processors run
   jobs, and a thread that waits is replaced while there are jobs. `wait` runs a
   job that has not started on the thread that waits. One lock guards all of the
   state of tasks, channels, and sockets. */
static pthread_mutex_t rift_task_lock = PTHREAD_MUTEX_INITIALIZER;

/* What a thread that sleeps waits for: another task, the network, or a time. */
enum { RIFT_FOR_TASK, RIFT_FOR_SOCKET, RIFT_FOR_TIME, RIFT_FOR_KINDS };

/* The one place where a thread sleeps. The thread that wakes it counts it as
   running again, so the counts are right before it gets the lock. */
typedef struct RiftSleeper {
  struct RiftSleeper *next;
  pthread_cond_t cond;
  int kind;
  bool awake;
} RiftSleeper;
static RIFT_THREAD_LOCAL RiftSleeper *rift_self;
static RiftSleeper *rift_spare; /* Of threads that ended. */

/* The threads that this one woke and did not signal yet. The signal comes after
   the lock is free, or the thread would wake only to wait for the lock. It can
   come after the woken thread went on and ended, so a RiftSleeper is never freed:
   the next thread uses it. A signal that is late wakes a thread that then tests
   its condition again. */
#define RIFT_SIGNALS 8
static RIFT_THREAD_LOCAL RiftSleeper *rift_signals[RIFT_SIGNALS];
static RIFT_THREAD_LOCAL int rift_signal_count;

static void rift_send_signals(void) {
  for (int i = 0; i < rift_signal_count; i++) pthread_cond_signal(&rift_signals[i]->cond);
  rift_signal_count = 0;
}

static void rift_signal(RiftSleeper *s) {
  if (rift_signal_count == RIFT_SIGNALS) rift_send_signals();
  rift_signals[rift_signal_count++] = s;
}

static void rift_lock(void) { pthread_mutex_lock(&rift_task_lock); }

static void rift_unlock(void) {
  pthread_mutex_unlock(&rift_task_lock);
  rift_send_signals();
}

/* The address where the stack of the thread starts, and how much of it can be
   in use when `wait` starts a job on it. */
static RIFT_THREAD_LOCAL char *rift_stack_top;
static RIFT_THREAD_LOCAL size_t rift_stack_share;

static int rift_running = 1; /* Threads that run a job or the entry. */
static int rift_sleeping[RIFT_FOR_KINDS];
static int rift_coming;  /* Threads that are started and have no job yet. */
static int rift_helpers; /* Threads of calls that the runtime makes itself. */
static int rift_processors;
static uint64_t rift_changes; /* Counts each sleep and each wake. */
static uint64_t rift_started; /* Counts the jobs that were started. */
static RiftSleeper *rift_idle;
static bool rift_entry_over;
static RiftSleeper *rift_finisher;

static RiftSleeper *rift_new_sleeper(void) {
  RiftSleeper *s = calloc(1, sizeof(*s));
  pthread_condattr_t attr;
  bool failed = !s || pthread_condattr_init(&attr);
#ifdef __linux__
  failed = failed || pthread_condattr_setclock(&attr, CLOCK_MONOTONIC);
#endif
  if (failed || pthread_cond_init(&s->cond, &attr)) rift_trap("cannot prepare a thread for tasks");
  pthread_condattr_destroy(&attr);
  return s;
}

/* The first call of a thread that runs tasks. It returns with the lock. */
static void rift_enter_thread(size_t share) {
  rift_stack_top = (char *)__builtin_frame_address(0);
  rift_stack_share = share;
  rift_lock();
  rift_self = rift_spare;
  if (rift_self) rift_spare = rift_self->next;
  else rift_self = rift_new_sleeper();
}

/* The last call of a thread that holds the lock. */
static void *rift_leave_thread(void) {
  rift_self->next = rift_spare;
  rift_spare = rift_self;
  rift_unlock();
  return NULL;
}

/* Waits for a signal until `end`, and without one when `end` is negative.
   The caller tests its condition again. */
static void rift_cond_until(int64_t end) {
  pthread_cond_t *cond = &rift_self->cond;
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

static int rift_wake_pipe(int wake[2]) {
  int pair[2];
  if (pipe(pair) < 0) return errno;
  if (fcntl(pair[0], F_SETFD, FD_CLOEXEC) < 0 || fcntl(pair[1], F_SETFD, FD_CLOEXEC) < 0) {
    int err = errno;
    close(pair[0]);
    close(pair[1]);
    return err;
  }
  wake[0] = pair[0];
  wake[1] = pair[1];
  return 0;
}

static void rift_wake(int wake[2]) {
  if (wake[1] >= 0) { close(wake[1]); wake[1] = -1; }
}

/* The ancestry has no references to task results. A result may hold a child. */
typedef struct RiftAncestry {
  int64_t rc;
  struct RiftAncestry *parent;
} RiftAncestry;

enum { RIFT_RECV, RIFT_SEND, RIFT_WAIT };
struct RiftChoice;

/* One operation of a wait. While the task sleeps, the arm is in the queue of
   its target. `link` is the pointer to the arm there. */
typedef struct RiftArm {
  int op;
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
  RiftVal result;
  RiftSleeper *sleeper;
} RiftChoice;

typedef struct RiftTask {
  RiftHandle handle;
  struct RiftTask *next; /* In rift_active. */
  struct RiftTask *later, *earlier; /* In the queue of jobs. */
  RiftAncestry *ancestry;
  int wake[2];
  bool cancelled, queued, done, helper;
  RiftSleeper *sleeper; /* Of the thread that sleeps in this task. */
  RiftQueue waiting;
  RiftBoxedFn run;
  int64_t count;
  char *error; /* The message of the run-time error that ended it. */
  RiftVal result;
  RiftVal args[];
} RiftTask;

static RiftTask *rift_first_job, *rift_last_job;
static int64_t rift_jobs, rift_live; /* Jobs on the queue, and tasks that did not end. */
/* rift_task_lock protects the active list and the cancellation pipes. */
static RiftTask *rift_active;
static RiftSleeper *rift_cancellers;
static RIFT_THREAD_LOCAL RiftTask *rift_current;

/* A run-time error ends the task it is in. The values that the calls of the
   task own are not freed: C cannot find them. */
static RIFT_THREAD_LOCAL jmp_buf *rift_catch;
static RIFT_THREAD_LOCAL char *rift_caught;

static void rift_end_task(const char *message) {
  /* Without memory, the message cannot be kept. */
  if (!rift_catch || !strcmp(message, "out of memory")) return;
  size_t size = strlen(message) + 1;
  rift_caught = malloc(size);
  if (!rift_caught) return;
  memcpy(rift_caught, message, size);
  RIFT_LONGJMP(*rift_catch, 1);
}

static __attribute__((noreturn)) void rift_die(const char *message) {
  rift_catch = NULL;
  rift_trap(message);
}

static bool rift_cancelled(void) {
  return RIFT_CAN_CANCEL && rift_current &&
         __atomic_load_n(&rift_current->cancelled, __ATOMIC_ACQUIRE);
}

static bool rift_descends(RiftTask *t, RiftTask *ancestor) {
  for (RiftAncestry *a = t->ancestry; a; a = a->parent)
    if (a == ancestor->ancestry) return true;
  return false;
}

/* Nothing runs and no job is left: only a time or the network can wake a task. */
static bool rift_is_still(void) { return !rift_running && !rift_jobs && !rift_helpers; }

/* Shows the output before the program waits for a time or the network. */
static void rift_show_output(void) {
  if (fflush(stdout) != 0) rift_die("cannot write output");
}

static void rift_settle(void) {
  if (!rift_is_still()) return;
  rift_show_output();
  if (rift_entry_over) rift_signal(rift_finisher);
  else if (!rift_sleeping[RIFT_FOR_TIME] && !rift_sleeping[RIFT_FOR_SOCKET]) rift_die("every task is waiting");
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

/* Gives a job of the queue a thread, unless the system has none to give. */
static bool rift_add_worker(void) {
  if (rift_idle) {
    RiftSleeper *s = rift_idle;
    rift_idle = s->next;
    s->awake = true;
    rift_signal(s);
  } else if (!rift_new_thread(rift_worker, NULL)) {
    if (!rift_running) rift_die("cannot start a thread for a task");
    return false;
  }
  rift_coming++;
  rift_running++;
  return true;
}

static bool rift_has_backlog(void) { return rift_jobs > rift_coming; }

/* A job can block its thread where the runtime does not see it: in a C function,
   a file, or a child process. When no job was started for this time while some
   wait, one thread more is started, so that such jobs cannot stop the others. */
#define RIFT_PATIENCE_MS 10
static RiftSleeper *rift_monitor;
static bool rift_monitor_sleeps;

static void *rift_watch(void *unused) {
  (void)unused;
  rift_enter_thread(0);
  rift_monitor = rift_self;
  for (;;) {
    while (!rift_has_backlog()) {
      rift_monitor_sleeps = true;
      rift_cond_until(-1);
    }
    rift_monitor_sleeps = false;
    uint64_t started = rift_started;
    rift_cond_until(rift_mono_ms() + RIFT_PATIENCE_MS);
    if (rift_has_backlog() && started == rift_started) rift_add_worker();
  }
  return NULL;
}

static void rift_dispatch(void) {
  static bool watched;
  while (rift_has_backlog() && rift_running < rift_processors && rift_add_worker()) {}
  if (!rift_has_backlog()) return;
  if (!watched) watched = rift_new_thread(rift_watch, NULL);
  else if (rift_monitor_sleeps) {
    rift_monitor_sleeps = false;
    rift_signal(rift_monitor);
  }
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

static void rift_wake_sleeper(RiftSleeper *s) {
  if (s->awake) return;
  s->awake = true;
  rift_resume(s->kind);
  rift_signal(s);
}

/* A deadline that never comes is INT64_MAX, and none is negative. */
static int rift_kind_until(int kind, int64_t end) {
  return end < 0 || end == INT64_MAX ? kind : RIFT_FOR_TIME;
}

/* Sleeps until another thread wakes this one or the time comes. The caller holds
   the lock and has put `rift_self` where its waker looks. */
static void rift_sleep(int kind, int64_t end) {
  RiftSleeper *me = rift_self;
  me->awake = false;
  me->kind = rift_kind_until(kind, end);
  if (rift_current) rift_current->sleeper = me;
  rift_rest(me->kind);
  while (!me->awake && (end < 0 || rift_mono_ms() < end)) rift_cond_until(end);
  if (rift_current) rift_current->sleeper = NULL;
  if (me->awake) return;
  me->awake = true;
  rift_resume(me->kind);
}

/* Takes `s` out of `list`, when it is there. */
static void rift_unlink_sleeper(RiftSleeper **list, RiftSleeper *s) {
  while (*list && *list != s) list = &(*list)->next;
  if (*list) *list = s->next;
}

static void rift_wake_all(RiftSleeper **list) {
  while (*list) {
    RiftSleeper *s = *list;
    *list = s->next;
    rift_wake_sleeper(s);
  }
}

/* Sleeps in `list` until it is woken, or for another reason of the caller. */
static void rift_sleep_in(RiftSleeper **list, int kind, int64_t end) {
  rift_self->next = *list;
  *list = rift_self;
  rift_sleep(kind, end);
  rift_unlink_sleeper(list, rift_self);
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

static RiftQueue *rift_queue_of(RiftArm *a) {
  if (a->op == RIFT_WAIT) return &((RiftTask *)a->target.data.p)->waiting;
  RiftChannel *c = a->target.data.p;
  return a->op == RIFT_RECV ? &c->receivers : &c->senders;
}

static void rift_leave_queues(RiftChoice *choice) {
  for (int64_t i = 0; i < choice->count; i++) rift_dequeue(rift_queue_of(&choice->arms[i]), &choice->arms[i]);
}

/* Ends the wait of a task that sleeps with `a`. */
static void rift_commit(RiftArm *a, bool closed) {
  RiftChoice *choice = a->choice;
  int64_t at = a - choice->arms;
  choice->selected = closed ? choice->count + 1 + at : at;
  rift_leave_queues(choice);
  rift_wake_sleeper(choice->sleeper);
}

static void rift_task_destroy(RiftHandle *handle) {
  RiftTask *t = (RiftTask *)handle;
  RiftAncestry *a = t->ancestry;
  while (a && rift_last(a)) {
    RiftAncestry *parent = a->parent;
    free(a);
    a = parent;
  }
  rift_drop(t->result);
  free(t->error);
  free(t);
}

static void rift_unqueue(RiftTask *t) {
  if (t->earlier) t->earlier->later = t->later;
  else rift_first_job = t->later;
  if (t->later) t->later->earlier = t->earlier;
  else rift_last_job = t->earlier;
  t->queued = false;
  rift_jobs--;
  rift_started++;
}

/* Runs a task that is on no queue. The caller holds the lock, and has it again
   when the task ended. */
static void rift_run_task(RiftTask *t) {
  RiftTask *outer = rift_current;
  jmp_buf *outer_catch = rift_catch;
  jmp_buf here;
  RiftVal result;
  char *error;
  rift_unlock();
  rift_current = t;
  if (!RIFT_SETJMP(here)) {
    rift_catch = &here;
    result = t->run(NULL, 0, t->args, t->count);
    error = NULL;
  } else {
    result = rift_val_unit();
    error = rift_caught;
  }
  rift_current = outer;
  rift_catch = outer_catch;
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

#define RIFT_IDLE_MS 1000
static void *rift_worker(void *unused) {
  (void)unused;
  rift_enter_thread(RIFT_TASK_STACK / 4);
  RiftSleeper *me = rift_self;
  for (;;) {
    rift_coming--;
    while (rift_first_job) {
      RiftTask *t = rift_first_job;
      rift_unqueue(t);
      rift_run_task(t);
    }
    rift_running--;
    rift_settle();
    me->next = rift_idle;
    rift_idle = me;
    me->awake = false;
    int64_t end = rift_mono_ms() + RIFT_IDLE_MS;
    while (!me->awake && rift_mono_ms() < end) rift_cond_until(end);
    if (me->awake) continue;
    rift_unlink_sleeper(&rift_idle, me);
    return rift_leave_thread();
  }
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
    rift_jobs++;
    rift_live++;
    rift_dispatch();
  }
  rift_unlock();
  return rift_handle(&t->handle);
}

static RiftVal rift_spawn(RiftBoxedFn run, RiftVal *args, size_t count, RiftTask *parent) {
  return rift_start(run, args, count, parent, false);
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

static void rift_channel_destroy(RiftHandle *handle) {
  RiftChannel *c = (RiftChannel *)handle;
  while (c->len) rift_drop(rift_channel_pop(c));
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
  while (c->receivers.first) {
    c->receivers.first->choice->result = rift_val_variant_unit(1);
    rift_commit(c->receivers.first, false);
  }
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
  if (a->op == RIFT_WAIT) return ((RiftTask *)a->target.data.p)->done;
  RiftChannel *c = a->target.data.p;
  if (a->op == RIFT_SEND) {
    RiftArm *receiver = c->receivers.first;
    if (c->closed) {
      choice->selected = choice->count + 1 + i;
    } else if (receiver) {
      receiver->choice->result = rift_val_some(rift_take_value(a));
      rift_commit(receiver, false);
    } else if (c->len < c->capacity) {
      rift_channel_push(c, rift_take_value(a));
    } else return false;
    return true;
  }
  RiftArm *sender = c->senders.first;
  if (c->len) {
    choice->result = rift_val_some(rift_channel_pop(c));
    if (sender) rift_channel_push(c, rift_take_value(sender));
  } else if (sender) {
    choice->result = rift_val_some(rift_take_value(sender));
  } else if (c->closed) {
    choice->result = rift_val_variant_unit(1);
  } else return false;
  if (sender) rift_commit(sender, false);
  return true;
}

/* Does the first arm that can go on, or waits `ms` for one. `selected` is the
   place of the arm, `count` when the time is over, `count + 1 + place` for a
   send to a closed channel, and -1 when the task is cancelled. */
static RiftVal rift_select(RiftArm *arms, int64_t count, int64_t ms, int64_t *selected) {
  RiftChoice choice = { arms, count, -1, rift_val_unit(), rift_self };
  int64_t end = rift_deadline(ms);
  rift_lock();
  for (int64_t i = 0; i < count && choice.selected < 0 && !rift_cancelled(); i++) {
    if (rift_try_arm(&choice, i) && choice.selected < 0) choice.selected = i;
  }
  if (choice.selected < 0 && ms != 0 && !rift_cancelled()) {
    for (int64_t i = 0; i < count; i++) {
      arms[i].choice = &choice;
      rift_enqueue(rift_queue_of(&arms[i]), &arms[i]);
    }
    rift_sleep(RIFT_FOR_TASK, end);
    if (choice.selected < 0) rift_leave_queues(&choice);
  }
  if (choice.selected < 0 && !rift_cancelled()) choice.selected = count;
  rift_unlock();
  for (int64_t i = 0; i < count; i++) rift_drop(arms[i].value);
  *selected = choice.selected;
  return choice.result;
}

/* A task that waits for its own job can run it. For another job it would not
   come back when it is cancelled. */
static bool rift_can_run_here(RiftTask *t) {
  if (!t->queued || (size_t)(rift_stack_top - (char *)__builtin_frame_address(0)) > rift_stack_share) return false;
  return !RIFT_CAN_CANCEL || !rift_current || t->ancestry->parent == rift_current->ancestry;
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
    int64_t selected;
    rift_select(&arm, 1, -1, &selected);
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
      __atomic_store_n(&t->cancelled, true, __ATOMIC_RELEASE);
      rift_wake(t->wake);
      if (t->sleeper) rift_wake_sleeper(t->sleeper);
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
  rift_finisher = rift_self;
  rift_entry_over = true;
  rift_running--;
  rift_dispatch();
  while (rift_live) {
    int64_t end = -1;
    uint64_t changes = rift_changes;
    if (rift_is_still()) {
      if (failed) break;
      rift_show_output();
      if (!rift_sleeping[RIFT_FOR_TIME]) {
        if (!rift_sleeping[RIFT_FOR_SOCKET]) rift_die("every task is waiting");
        end = rift_mono_ms() + 100; /* The system can report an event a moment later. */
      }
    }
    rift_cond_until(end);
    if (end >= 0 && rift_mono_ms() >= end && rift_is_still() && changes == rift_changes)
      rift_die("the entry returned while tasks waited on the network");
  }
  rift_unlock();
}

/* Runs the program. `fallible` says that the entry returns a Result. */
static RiftVal rift_run_program(RiftVal (*entry)(void), bool fallible) {
  struct rlimit limit;
  size_t stack = (size_t)8 << 20;
  if (!getrlimit(RLIMIT_STACK, &limit) && limit.rlim_cur < stack) stack = (size_t)limit.rlim_cur;
  rift_enter_thread(stack / 4);
  rift_unlock();
  long processors = sysconf(_SC_NPROCESSORS_ONLN);
  rift_processors = processors > 1 ? (int)processors : 1;
  rift_on_trap = rift_end_task;
  jmp_buf here;
  if (RIFT_SETJMP(here)) {
    char *error = rift_caught;
    rift_catch = NULL;
    rift_finish(true);
    rift_die(error);
  }
  rift_catch = &here;
  RiftVal result = entry();
  rift_catch = NULL;
  rift_finish(fallible && result.vtag == 1);
  return result;
}

static int rift_send(RiftVal chan, RiftVal value) {
  RiftArm arm = { .op = RIFT_SEND, .target = chan, .value = value };
  int64_t selected;
  rift_select(&arm, 1, -1, &selected);
  if (selected > 0) rift_trap("send to a closed channel");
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
  int64_t selected;
  RiftVal opt = rift_select(&arm, 1, -1, &selected);
  if (!received) return opt;
  *received = selected == 0 && opt.vtag == 0;
  if (!*received) return rift_val_unit();
  RiftVariant *v = opt.data.p;
  RiftVal value = v->fields[0];
  free(v);
  return value;
}

