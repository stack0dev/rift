/* What the system says about descriptors: kqueue on Apple and BSD systems, epoll on
   Linux. `tasks.c` has the threads that wait here and the tasks they wake. */

/* A task can go on with another thread after each wait, and the address of `errno`
   is a constant of the function for glibc. */
#ifdef __linux__
static __attribute__((noinline)) int *rift_errno(void) {
  __asm__ volatile("" : : : "memory");
  return &errno;
}
#undef errno
#define errno (*rift_errno())
#endif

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

enum { RIFT_READABLE, RIFT_WRITABLE }; /* The two directions of a descriptor. */

typedef struct {
  int fd;
  bool ready[2], ended; /* The other side ended what it sends. */
} RiftEvent;

typedef struct {
  bool open;
  int fd;
  int wake[2]; /* A byte in it ends a wait. */
} RiftPoller;

/* Opens the poller when it is not open. Returns an error of the system, or 0. */
static int rift_open_poller(RiftPoller *p) {
  if (p->open) return 0;
  int wake[2], err = rift_wake_pipe(wake);
  if (err) return err;
#ifdef __linux__
  int poller = epoll_create1(EPOLL_CLOEXEC);
  struct epoll_event e = { .events = EPOLLIN, .data.fd = wake[0] };
  bool ok = poller >= 0 && !epoll_ctl(poller, EPOLL_CTL_ADD, wake[0], &e);
#else
  int poller = kqueue();
  struct kevent e;
  EV_SET(&e, wake[0], EVFILT_READ, EV_ADD, 0, 0, 0);
  bool ok = poller >= 0 && fcntl(poller, F_SETFD, FD_CLOEXEC) >= 0 && !kevent(poller, &e, 1, NULL, 0, NULL);
#endif
  ok = ok && fcntl(wake[0], F_SETFL, O_NONBLOCK) >= 0 && fcntl(wake[1], F_SETFL, O_NONBLOCK) >= 0;
  if (!ok) {
    err = errno;
    if (poller >= 0) close(poller);
    close(wake[0]);
    close(wake[1]);
    return err;
  }
  *p = (RiftPoller){ true, poller, { wake[0], wake[1] } };
  return 0;
}

/* Has the poller report when `fd` becomes ready in `dir`, once for each change, and at
   once when it is ready now. A call for a descriptor that has it asks again if it is
   ready now. `other` says that the poller reports the other direction. */
static int rift_poll_fd(RiftPoller *p, int fd, int dir, bool has, bool other) {
#ifdef __linux__
  uint32_t in = EPOLLIN | EPOLLRDHUP, out = EPOLLOUT;
  struct epoll_event e = { .events = EPOLLET, .data.fd = fd };
  e.events |= other ? in | out : dir == RIFT_READABLE ? in : out;
  return epoll_ctl(p->fd, has || other ? EPOLL_CTL_MOD : EPOLL_CTL_ADD, fd, &e) ? errno : 0;
#else
  (void)has, (void)other;
  struct kevent e;
  EV_SET(&e, fd, dir == RIFT_READABLE ? EVFILT_READ : EVFILT_WRITE, EV_ADD | EV_CLEAR, 0, 0, 0);
  return kevent(p->fd, &e, 1, NULL, 0, NULL) < 0 ? errno : 0;
#endif
}

/* Ends the reports of a descriptor that goes on: under another number, for which closing
   this one is not enough with epoll, or with another poller. */
static void rift_unpoll_fd(RiftPoller *p, int fd) {
#ifdef __linux__
  epoll_ctl(p->fd, EPOLL_CTL_DEL, fd, NULL);
#else
  /* One call for each: an error, for a direction that has no report, ends a call. */
  for (int dir = 0; dir < 2; dir++) {
    struct kevent e;
    EV_SET(&e, fd, dir == RIFT_READABLE ? EVFILT_READ : EVFILT_WRITE, EV_DELETE, 0, 0, 0);
    kevent(p->fd, &e, 1, NULL, 0, NULL);
  }
#endif
}

static void rift_interrupt_poller(RiftPoller *p) {
  /* A pipe that is full wakes the poller too. */
  ssize_t n = write(p->wake[1], "", 1);
  (void)n;
}

#define RIFT_EVENTS 64

/* Waits for events until `end`, and without a time when `end` is negative. Does not
   wait when it is 0. */
static int rift_poll(RiftPoller *p, RiftEvent *events, int64_t end) {
  int64_t left = end ? -1 : 0;
  if (end > 0) {
    int64_t now = rift_mono_ns();
    int64_t until = end < now / 1000000 + INT_MAX ? end * 1000000 : now + INT_MAX * (int64_t)1000000;
    left = until > now ? until - now : 0;
  }
#ifdef __linux__
  struct epoll_event found[RIFT_EVENTS];
  int64_t ms = left < 0 ? -1 : (left + 999999) / 1000000;
  int n = epoll_wait(p->fd, found, RIFT_EVENTS, ms > INT_MAX ? INT_MAX : (int)ms);
#else
  struct kevent found[RIFT_EVENTS];
  struct timespec ts = { .tv_sec = left / 1000000000, .tv_nsec = left % 1000000000 };
  int n = kevent(p->fd, NULL, 0, found, RIFT_EVENTS, left < 0 ? NULL : &ts);
#endif
  int count = 0;
  for (int i = 0; i < n; i++) {
#ifdef __linux__
    uint32_t bits = found[i].events;
    bool gone = bits & (EPOLLERR | EPOLLHUP);
    RiftEvent e = { found[i].data.fd, { gone || bits & (EPOLLIN | EPOLLRDHUP), gone || bits & EPOLLOUT },
                    gone || bits & EPOLLRDHUP };
#else
    bool readable = found[i].filter == EVFILT_READ;
    RiftEvent e = { (int)found[i].ident, { readable, !readable }, readable && found[i].flags & EV_EOF };
#endif
    if (e.fd == p->wake[0]) {
      char bytes[64];
      while (read(p->wake[0], bytes, sizeof(bytes)) == sizeof(bytes)) {}
    } else events[count++] = e;
  }
  return count;
}
