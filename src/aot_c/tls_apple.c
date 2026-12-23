
/* TLS clients by Apple's Network framework, where OpenSSL is not installed: always on iOS.
   `src/tls/apple.rs` is the same design in the VM; change both together.

   Rift keeps the TCP socket. The framework is given a transport of our own (a framer), so it
   only encrypts, decrypts, and runs the handshake:

     peer <-- tcp --> framer <--> TLS <--> connection --> plain[1] | plain[0] --> Rift reads
                                                      <-- rift_nw_write, on Rift's thread

   A reader waits for `plain[0]` to be readable, and a writer for the TCP socket to be
   writable. What was decrypted goes into the socket pair on the queue `q`, and the TCP
   socket is not read while the pair is full. A write returns when its encrypted bytes are
   in the TCP socket. The first byte in the pair tells how the handshake ended.

   Every object of the framework that can call back holds a reference to `RiftNwTls` through
   its block (`RiftBlock`), and each dispatch source holds one until it is cancelled. The
   descriptors are closed with the last reference. */
#if defined(__APPLE__) && defined(__BLOCKS__)
#define RIFT_NW_TLS 1
#include <TargetConditionals.h>
#include <arpa/inet.h>
#include <dispatch/dispatch.h>
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <sys/socket.h>
#include <unistd.h>

#define RIFT_NW_FUNCTIONS(F) \
  F(void, nw_release, (void *)) \
  F(void *, nw_retain, (void *)) \
  F(void *, nw_framer_create_definition, (const char *, uint32_t, void *)) \
  F(void *, nw_framer_create_options, (void *)) \
  F(void, nw_framer_options_set_object_value, (void *, const char *, void *)) \
  F(void *, nw_framer_options_copy_object_value, (void *, const char *)) \
  F(void *, nw_framer_copy_options, (void *)) \
  F(void, nw_framer_set_input_handler, (void *, void *)) \
  F(void, nw_framer_set_output_handler, (void *, void *)) \
  F(void, nw_framer_set_stop_handler, (void *, void *)) \
  F(bool, nw_framer_parse_output, (void *, size_t, size_t, uint8_t *, void *)) \
  F(void, nw_framer_async, (void *, void *)) \
  F(void *, nw_framer_message_create, (void *)) \
  F(void, nw_framer_deliver_input, (void *, const uint8_t *, size_t, void *, bool)) \
  F(void *, nw_parameters_create_secure_udp, (void *, void *)) \
  F(void *, nw_parameters_copy_default_protocol_stack, (void *)) \
  F(void, nw_protocol_stack_prepend_application_protocol, (void *, void *)) \
  F(void *, nw_tls_create_options, (void)) \
  F(void *, nw_tls_copy_sec_protocol_options, (void *)) \
  F(void *, nw_tls_copy_sec_protocol_metadata, (void *)) \
  F(void *, nw_protocol_copy_tls_definition, (void)) \
  F(void *, nw_endpoint_create_host, (const char *, const char *)) \
  F(void *, nw_connection_create, (void *, void *)) \
  F(void, nw_connection_set_queue, (void *, dispatch_queue_t)) \
  F(void, nw_connection_set_state_changed_handler, (void *, void *)) \
  F(void, nw_connection_start, (void *)) \
  F(void, nw_connection_cancel, (void *)) \
  F(void, nw_connection_send, (void *, dispatch_data_t, void *, bool, void *)) \
  F(void, nw_connection_receive, (void *, uint32_t, uint32_t, void *)) \
  F(void *, nw_connection_copy_protocol_metadata, (void *, void *)) \
  F(int, nw_error_get_error_domain, (void *)) \
  F(int, nw_error_get_error_code, (void *)) \
  F(void, sec_protocol_options_set_tls_server_name, (void *, const char *)) \
  F(void, sec_protocol_options_set_min_tls_protocol_version, (void *, uint16_t)) \
  F(void, sec_protocol_options_set_tls_resumption_enabled, (void *, bool)) \
  F(void, sec_protocol_options_set_tls_tickets_enabled, (void *, bool)) \
  F(void, sec_protocol_options_set_verify_block, (void *, void *, dispatch_queue_t)) \
  F(uint16_t, sec_protocol_metadata_get_negotiated_tls_protocol_version, (void *)) \
  F(void *, sec_trust_copy_ref, (void *)) \
  F(void *, SecPolicyCreateSSL, (unsigned char, const void *)) \
  F(int32_t, SecTrustSetPolicies, (void *, const void *)) \
  F(int32_t, SecTrustSetAnchorCertificates, (void *, const void *)) \
  F(int32_t, SecTrustSetAnchorCertificatesOnly, (void *, unsigned char)) \
  F(bool, SecTrustEvaluateWithError, (void *, void **)) \
  F(void *, SecCertificateCreateWithData, (const void *, const void *)) \
  F(void *, SecCopyErrorMessageString, (int32_t, void *)) \
  F(void *, CFStringCreateWithCString, (const void *, const char *, uint32_t)) \
  F(unsigned char, CFStringGetCString, (const void *, char *, long, uint32_t)) \
  F(void *, CFErrorCopyDescription, (void *)) \
  F(void *, CFDataCreate, (const void *, const uint8_t *, long)) \
  F(void *, CFArrayCreateMutable, (const void *, long, const void *)) \
  F(void, CFArrayAppendValue, (void *, const void *)) \
  F(long, CFArrayGetCount, (const void *)) \
  F(void, CFRelease, (const void *))

extern void *_NSConcreteStackBlock[32], *_NSConcreteGlobalBlock[32];
#define RIFT_NW_FIELD(type, name, args) type (*name) args;
static struct {
  RIFT_NW_FUNCTIONS(RIFT_NW_FIELD)
  void *no_dtls, *default_udp, *default_message;
  const void *array_callbacks;
  void *framer; /* the definition of the framer, for every connection */
} nw;
#undef RIFT_NW_FIELD
static pthread_once_t rift_nw_once = PTHREAD_ONCE_INIT;
static const char *rift_nw_load_error;

static int rift_nw_on_framer(void *block, void *framer);
static void rift_nw_load(void) {
#define RIFT_FRAMEWORK(n) \
  dlopen("/System/Library/Frameworks/" n ".framework/" n, RTLD_LAZY | RTLD_LOCAL)
  void *libs[] = {RIFT_FRAMEWORK("Network"), RIFT_FRAMEWORK("Security"), RIFT_FRAMEWORK("CoreFoundation")};
#undef RIFT_FRAMEWORK
  void *found;
#define RIFT_NW_FIND(name) \
  found = NULL; \
  for (int i = 0; i < 3 && !found; i++) if (libs[i]) found = dlsym(libs[i], name); \
  if (!found) { rift_nw_load_error = "TLS needs `" name "`, which this system does not have"; return; }
#define RIFT_NW_LOAD(type, name, args) RIFT_NW_FIND(#name) nw.name = (type (*) args)found;
  RIFT_NW_FUNCTIONS(RIFT_NW_LOAD)
  RIFT_NW_FIND("_nw_parameters_configure_protocol_disable") nw.no_dtls = *(void **)found;
  RIFT_NW_FIND("_nw_parameters_configure_protocol_default_configuration") nw.default_udp = *(void **)found;
  RIFT_NW_FIND("_nw_content_context_default_message") nw.default_message = *(void **)found;
  RIFT_NW_FIND("kCFTypeArrayCallBacks") nw.array_callbacks = found;
#undef RIFT_NW_LOAD
#undef RIFT_NW_FIND
  /* The framework never frees a definition, so there is one, and it holds no connection. */
  static struct { void *isa; int flags, reserved; int (*invoke)(void *, void *); const void *descriptor; }
      block = {_NSConcreteGlobalBlock, 1 << 28, 0, rift_nw_on_framer, NULL};
  static const unsigned long descriptor[2] = {0, sizeof(block)};
  block.descriptor = descriptor;
  nw.framer = nw.nw_framer_create_definition("rift", 0, &block);
}
#undef RIFT_NW_FUNCTIONS

enum {
  RIFT_NW_CHUNK = 65536, RIFT_NW_HELLO = 65536, RIFT_NW_UTF8 = 0x08000100,
  /* More than the largest record, so it also completes one that was cut. */
  RIFT_NW_INVALID = 18432,
  RIFT_NW_WAITING = 1, RIFT_NW_READY = 3, RIFT_NW_FAILED = 4, RIFT_NW_CANCELLED = 5,
  /* How long nothing may arrive after the TCP stream ended before it counts as cut. */
  RIFT_NW_SETTLE_MS = 100,
  /* How long a close waits for its last message, and how long unsent bytes may linger. */
  RIFT_NW_CLOSE_MS = 1000, RIFT_NW_LINGER_MS = 30000, RIFT_NW_STALL_MS = 30000
};

typedef struct RiftNwIn { struct RiftNwIn *next; size_t len; uint8_t bytes[]; } RiftNwIn;

typedef struct {
  int refs;
  int tcp, plain[2];
  dispatch_queue_t q;
  dispatch_source_t tcp_read, tcp_write, plain_write;
  dispatch_semaphore_t sent, gone;
  void *connection, *anchors;
  char *name;
  /* Used on `q` only. */
  uint8_t *held;
  size_t held_at, held_len, hello_len;
  uint8_t *hello;
  bool told, ended, last, pulling, reading, pushing, eof, checked;
  int eof_error;
  uint64_t pulls, pulls_at_check;
  /* Under `lock`. */
  pthread_mutex_t lock;
  void *framer;
  bool stopped, broken, lingering, writing;
  uint8_t *out;
  size_t out_at, out_len, out_cap;
  int out_error, send_error;
  RiftNwIn *in, **in_end;
  uint16_t version, group;
  char error[512], distrust[400];
} RiftNwTls;

static void rift_nw_unref(void *p) {
  RiftNwTls *t = p;
  if (__atomic_sub_fetch(&t->refs, 1, __ATOMIC_ACQ_REL)) return;
  close(t->tcp);
  close(t->plain[1]);
  close(t->plain[0]);
  if (t->anchors) nw.CFRelease(t->anchors);
  for (RiftNwIn *in = t->in; in;) { RiftNwIn *next = in->next; free(in); in = next; }
  dispatch_release(t->tcp_read);
  dispatch_release(t->tcp_write);
  dispatch_release(t->plain_write);
  dispatch_release(t->sent);
  dispatch_release(t->gone);
  dispatch_release(t->q);
  pthread_mutex_destroy(&t->lock);
  free(t->out);
  free(t->held);
  free(t->hello);
  free(t->name);
  free(t);
}
static RiftNwTls *rift_nw_ref(RiftNwTls *t) {
  __atomic_add_fetch(&t->refs, 1, __ATOMIC_RELAXED);
  return t;
}

/* A block by the ABI of the compiler's blocks, whose copy holds a reference to `t`. */
typedef struct {
  void *isa;
  int flags, reserved;
  void (*invoke)(void);
  const void *descriptor;
  RiftNwTls *t;
} RiftBlock;
static void rift_block_copy(void *to, const void *from) { (void)to; rift_nw_ref(((const RiftBlock *)from)->t); }
static void rift_block_dispose(const void *block) { rift_nw_unref(((const RiftBlock *)block)->t); }
static const struct {
  unsigned long reserved, size;
  void (*copy)(void *, const void *);
  void (*dispose)(const void *);
} rift_block_descriptor = {0, sizeof(RiftBlock), rift_block_copy, rift_block_dispose};
#define RIFT_BLOCK(f, t) \
  (&(RiftBlock){_NSConcreteStackBlock, 1 << 25, 0, (void (*)(void))(f), &rift_block_descriptor, t})

static void rift_nw_reason(void *error, char *to, size_t size) {
  int domain = error ? nw.nw_error_get_error_domain(error) : 0;
  int code = error ? nw.nw_error_get_error_code(error) : 0;
  if (domain == 1) { snprintf(to, size, "%s", strerror(code)); return; }
  void *text = domain == 3 ? nw.SecCopyErrorMessageString(code, NULL) : NULL;
  if (!text || !nw.CFStringGetCString(text, to, (long)size, RIFT_NW_UTF8))
    snprintf(to, size, "error %d", code);
  if (text) nw.CFRelease(text);
}

/* Sends what is encrypted to the TCP socket. The caller holds `lock`. The source goes on
   with what the socket does not take. */
static void rift_nw_flush(RiftNwTls *t) {
  while (t->out_at < t->out_len) {
    ssize_t n = send(t->tcp, t->out + t->out_at, t->out_len - t->out_at, 0);
    if (n > 0) { t->out_at += (size_t)n; continue; }
    if (n < 0 && errno == EINTR) continue;
    if (n < 0 && (errno == EAGAIN || errno == EWOULDBLOCK || errno == ENOBUFS)) {
      if (!t->writing) { t->writing = true; dispatch_resume(t->tcp_write); }
      return;
    }
    t->out_error = n < 0 ? errno : EPIPE;
    break;
  }
  t->out_at = t->out_len = 0;
}

static void rift_nw_cancel_write(RiftNwTls *t) {
  if (!t->writing) { t->writing = true; dispatch_resume(t->tcp_write); }
  dispatch_source_cancel(t->tcp_write);
}

static void rift_nw_on_writable(void *p) {
  RiftNwTls *t = p;
  pthread_mutex_lock(&t->lock);
  rift_nw_flush(t);
  if (!t->out_len) {
    if (t->lingering) dispatch_source_cancel(t->tcp_write);
    else if (t->writing) { t->writing = false; dispatch_suspend(t->tcp_write); }
  }
  pthread_mutex_unlock(&t->lock);
}

/* The framer: what TLS wrote. */
static size_t rift_nw_parsed(RiftBlock *b, uint8_t *bytes, size_t len, bool complete) {
  RiftNwTls *t = b->t;
  (void)complete;
  if (!bytes || !len) return 0;
  if (t->out_error) return len;
  if (t->out_cap - t->out_len < len) {
    size_t cap = (t->out_len + len) * 2;
    uint8_t *out = realloc(t->out, cap);
    if (!out) { t->out_error = ENOMEM; return len; }
    t->out = out;
    t->out_cap = cap;
  }
  memcpy(t->out + t->out_len, bytes, len);
  t->out_len += len;
  return len;
}
static void rift_nw_on_output(RiftBlock *b, void *framer, void *message, size_t len, bool complete) {
  RiftNwTls *t = b->t;
  (void)message; (void)complete;
  pthread_mutex_lock(&t->lock);
  while (len) {
    size_t before = t->out_len;
    if (!nw.nw_framer_parse_output(framer, 1, len, NULL, RIFT_BLOCK(rift_nw_parsed, t))) break;
    size_t taken = t->out_len - before;
    if (!taken || taken >= len) break;
    len -= taken;
  }
  rift_nw_flush(t);
  pthread_mutex_unlock(&t->lock);
}
static size_t rift_nw_on_input(RiftBlock *b, void *framer) { (void)b; (void)framer; return 0; }
static bool rift_nw_on_stop(RiftBlock *b, void *framer) {
  (void)framer;
  pthread_mutex_lock(&b->t->lock);
  b->t->stopped = true;
  pthread_mutex_unlock(&b->t->lock);
  return true;
}
/* Gives TLS what came from the TCP socket, in the framer's own context. */
static void rift_nw_on_deliver(RiftBlock *b) {
  RiftNwTls *t = b->t;
  for (;;) {
    pthread_mutex_lock(&t->lock);
    RiftNwIn *in = t->in;
    if (in && !(t->in = in->next)) t->in_end = &t->in;
    void *framer = in && !t->stopped && t->framer ? nw.nw_retain(t->framer) : NULL;
    pthread_mutex_unlock(&t->lock);
    if (!in) return;
    if (framer) {
      void *message = nw.nw_framer_message_create(framer);
      nw.nw_framer_deliver_input(framer, in->bytes, in->len, message, false);
      nw.nw_release(message);
      nw.nw_release(framer);
    }
    free(in);
  }
}
static void rift_nw_deliver(RiftNwTls *t, RiftNwIn *in) {
  in->next = NULL;
  pthread_mutex_lock(&t->lock);
  bool stopped = t->stopped;
  void *framer = !stopped && t->framer ? nw.nw_retain(t->framer) : NULL;
  if (!stopped) { *t->in_end = in; t->in_end = &in->next; }
  pthread_mutex_unlock(&t->lock);
  if (stopped) free(in);
  if (!framer) return; /* `rift_nw_on_framer` delivers it. */
  nw.nw_framer_async(framer, RIFT_BLOCK(rift_nw_on_deliver, t));
  nw.nw_release(framer);
}

static int rift_nw_on_framer(void *block, void *framer) {
  (void)block;
  /* The options hold an object whose context is a reference to the connection's state. */
  void *options = nw.nw_framer_copy_options(framer);
  dispatch_semaphore_t holder = options ? nw.nw_framer_options_copy_object_value(options, "rift") : NULL;
  if (options) nw.nw_release(options);
  if (!holder) return 2; /* not ready, ever */
  RiftNwTls *t = dispatch_get_context(holder);
  nw.nw_framer_set_output_handler(framer, RIFT_BLOCK(rift_nw_on_output, t));
  nw.nw_framer_set_input_handler(framer, RIFT_BLOCK(rift_nw_on_input, t));
  nw.nw_framer_set_stop_handler(framer, RIFT_BLOCK(rift_nw_on_stop, t));
  pthread_mutex_lock(&t->lock);
  if (!t->framer && !t->stopped) t->framer = nw.nw_retain(framer);
  bool early = t->in != NULL;
  pthread_mutex_unlock(&t->lock);
  if (early) nw.nw_framer_async(framer, RIFT_BLOCK(rift_nw_on_deliver, t));
  dispatch_release(holder);
  return 1; /* ready */
}

/* The rest runs on `q`. */
static void rift_nw_fail(RiftNwTls *t, const char *what, const char *why) {
  pthread_mutex_lock(&t->lock);
  if (!*t->error) snprintf(t->error, sizeof(t->error), "%s: %s", what, why);
  t->broken = true;
  pthread_mutex_unlock(&t->lock);
}
static void rift_nw_end(RiftNwTls *t) {
  t->ended = true;
  shutdown(t->plain[1], SHUT_WR);
}
static void rift_nw_tell(RiftNwTls *t, char status) {
  if (t->told) return;
  t->told = true;
  send(t->plain[1], &status, 1, 0);
  if (status != 'R') rift_nw_end(t);
}

static void rift_nw_read_tcp(RiftNwTls *t, bool on) {
  if (t->reading == on || t->eof) return;
  t->reading = on;
  if (on) dispatch_resume(t->tcp_read);
  else dispatch_suspend(t->tcp_read);
}

static void rift_nw_on_received(RiftBlock *b, dispatch_data_t data, void *context, bool complete, void *error);
static void rift_nw_pull(RiftNwTls *t) {
  if (t->pulling || t->ended || !t->connection) return;
  t->pulling = true;
  t->pulls++;
  nw.nw_connection_receive(t->connection, 1, RIFT_NW_CHUNK, RIFT_BLOCK(rift_nw_on_received, t));
}
static void rift_nw_push(RiftNwTls *t) {
  while (t->held_at < t->held_len) {
    ssize_t n = send(t->plain[1], t->held + t->held_at, t->held_len - t->held_at, 0);
    if (n > 0) { t->held_at += (size_t)n; continue; }
    if (n < 0 && errno == EINTR) continue;
    if (n < 0 && (errno == EAGAIN || errno == EWOULDBLOCK || errno == ENOBUFS)) {
      rift_nw_read_tcp(t, false);
      if (!t->pushing) { t->pushing = true; dispatch_resume(t->plain_write); }
      return;
    }
    break; /* Rift closed its side. */
  }
  free(t->held);
  t->held = NULL;
  t->held_at = t->held_len = 0;
  if (t->pushing) { t->pushing = false; dispatch_suspend(t->plain_write); }
  if (t->last) { rift_nw_end(t); return; }
  rift_nw_read_tcp(t, true);
  rift_nw_pull(t);
}
static void rift_nw_on_pushable(void *p) { rift_nw_push(p); }

static void rift_nw_on_received(RiftBlock *b, dispatch_data_t data, void *context, bool complete, void *error) {
  RiftNwTls *t = b->t;
  (void)context;
  t->pulling = false;
  if (t->ended) return;
  if (data) {
    const void *bytes = NULL;
    size_t len = 0;
    dispatch_data_t map = dispatch_data_create_map(data, &bytes, &len);
    t->held = len ? malloc(len) : NULL;
    if (t->held) { memcpy(t->held, bytes, len); t->held_len = len; }
    else if (len) { rift_nw_fail(t, "TLS read failed", "out of memory"); t->last = true; }
    dispatch_release(map);
  }
  if (error) {
    char why[300];
    rift_nw_reason(error, why, sizeof(why));
    /* After the TCP stream ended, the error is that of the record `rift_nw_on_settled` made up. */
    if (t->checked) snprintf(why, sizeof(why), "%s", t->eof_error ? strerror(t->eof_error) :
                             "the connection was cut before the other side ended it");
    rift_nw_fail(t, "TLS read failed", why);
  }
  if (error || complete) t->last = true;
  rift_nw_push(t);
}

/* The TCP stream ended. The framework does not say whether TLS ended first, so once nothing
   more arrives, a record that cannot be valid asks: TLS reads it only when no end came
   before it, and then the receive ends with an error. */
static void rift_nw_on_settled(void *p) {
  RiftNwTls *t = p;
  if (!t->ended && !t->last && !t->told) {
    rift_nw_fail(t, "TLS handshake failed", t->eof_error ? strerror(t->eof_error) : "the other side closed the connection");
    rift_nw_tell(t, 'F');
  } else if (!t->ended && !t->last && !t->checked) {
    RiftNwIn *in = NULL;
    if (t->pulling && t->pulls == t->pulls_at_check && (in = calloc(1, sizeof(*in) + RIFT_NW_INVALID))) {
      in->len = RIFT_NW_INVALID;
      memcpy(in->bytes, "\x17\x03\x03\x00\x20", 5);
      t->checked = true;
      rift_nw_deliver(t, in);
    } else {
      t->pulls_at_check = t->pulling ? t->pulls : 0;
      rift_nw_ref(t);
      dispatch_after_f(dispatch_time(DISPATCH_TIME_NOW, RIFT_NW_SETTLE_MS * (int64_t)NSEC_PER_MSEC),
                       t->q, t, rift_nw_on_settled);
    }
  }
  rift_nw_unref(t);
}

static void rift_nw_on_readable(void *p) {
  RiftNwTls *t = p;
  if (t->eof || !t->reading) return;
  RiftNwIn *in = malloc(sizeof(*in) + RIFT_NW_CHUNK);
  ssize_t n = in ? recv(t->tcp, in->bytes, RIFT_NW_CHUNK, 0) : -1;
  if (!in) errno = ENOMEM;
  if (n < 0 && (errno == EAGAIN || errno == EWOULDBLOCK || errno == EINTR)) { free(in); return; }
  if (n <= 0) {
    t->eof = true;
    t->eof_error = n < 0 ? errno : 0;
    free(in);
    dispatch_source_cancel(t->tcp_read);
    rift_nw_ref(t);
    dispatch_after_f(dispatch_time(DISPATCH_TIME_NOW, RIFT_NW_SETTLE_MS * (int64_t)NSEC_PER_MSEC),
                     t->q, t, rift_nw_on_settled);
    return;
  }
  in->len = (size_t)n;
  if (!t->told && t->hello && t->hello_len < RIFT_NW_HELLO) {
    size_t len = in->len < RIFT_NW_HELLO - t->hello_len ? in->len : RIFT_NW_HELLO - t->hello_len;
    memcpy(t->hello + t->hello_len, in->bytes, len);
    t->hello_len += len;
  }
  rift_nw_deliver(t, in);
}

/* The key exchange group, which the framework does not tell: the last ServerHello names it
   for TLS 1.3 (RFC 8446, 4.2.8) and ServerKeyExchange for TLS 1.2 (RFC 8422, 5.4). Both are
   sent before encryption starts. The records are joined in place. */
static uint16_t rift_nw_group(uint8_t *p, size_t n) {
  size_t len = 0;
  for (size_t at = 0; at + 5 <= n;) {
    size_t size = (size_t)p[at + 3] << 8 | p[at + 4];
    uint8_t type = p[at];
    if (type == 23 || size > n - at - 5) break;
    if (type == 22) { memmove(p + len, p + at + 5, size); len += size; }
    at += 5 + size;
  }
  uint16_t group = 0;
  for (size_t at = 0; at + 4 <= len;) {
    uint8_t *m = p + at + 4;
    size_t size = (size_t)p[at + 1] << 16 | (size_t)p[at + 2] << 8 | p[at + 3];
    if (size > len - at - 4) break;
    if (p[at] == 12) return size >= 3 && m[0] == 3 ? (uint16_t)(m[1] << 8 | m[2]) : 0;
    if (p[at] == 2 && size > 34) {
      size_t e = 35 + (size_t)m[34] + 3 + 2;
      while (e + 4 <= size) {
        size_t body = (size_t)m[e + 2] << 8 | m[e + 3];
        if (body > size - e - 4) break;
        if (m[e] == 0 && m[e + 1] == 51 && body >= 2) group = (uint16_t)(m[e + 4] << 8 | m[e + 5]);
        e += 4 + body;
      }
    }
    at += 4 + size;
  }
  return group;
}

static void rift_nw_on_linger(void *p) {
  RiftNwTls *t = p;
  pthread_mutex_lock(&t->lock);
  rift_nw_cancel_write(t);
  pthread_mutex_unlock(&t->lock);
  rift_nw_unref(t);
}

/* The connection is over: nothing calls back after this but the sources. */
static void rift_nw_on_cancelled(RiftNwTls *t) {
  if (!t->connection) return;
  t->ended = true;
  if (!t->eof) dispatch_source_cancel(t->tcp_read);
  if (!t->reading) { t->reading = true; dispatch_resume(t->tcp_read); }
  dispatch_source_cancel(t->plain_write);
  if (!t->pushing) { t->pushing = true; dispatch_resume(t->plain_write); }
  pthread_mutex_lock(&t->lock);
  t->stopped = true;
  void *framer = t->framer;
  t->framer = NULL;
  rift_nw_flush(t);
  t->lingering = true;
  if (!t->out_len) rift_nw_cancel_write(t);
  bool lingers = t->out_len != 0;
  pthread_mutex_unlock(&t->lock);
  if (lingers) {
    rift_nw_ref(t);
    dispatch_after_f(dispatch_time(DISPATCH_TIME_NOW, RIFT_NW_LINGER_MS * (int64_t)NSEC_PER_MSEC),
                     t->q, t, rift_nw_on_linger);
  }
  if (framer) nw.nw_release(framer);
  nw.nw_connection_set_state_changed_handler(t->connection, NULL);
  nw.nw_release(t->connection);
  t->connection = NULL;
  dispatch_semaphore_signal(t->gone);
}

static void rift_nw_on_state(RiftBlock *b, int state, void *error) {
  RiftNwTls *t = rift_nw_ref(b->t);
  if (state == RIFT_NW_READY && !t->told) {
    void *definition = nw.nw_protocol_copy_tls_definition();
    void *metadata = nw.nw_connection_copy_protocol_metadata(t->connection, definition);
    void *tls = metadata ? nw.nw_tls_copy_sec_protocol_metadata(metadata) : NULL;
    uint16_t version = tls ? nw.sec_protocol_metadata_get_negotiated_tls_protocol_version(tls) : 0;
    if (tls) nw.nw_release(tls);
    if (metadata) nw.nw_release(metadata);
    nw.nw_release(definition);
    uint16_t group = t->hello ? rift_nw_group(t->hello, t->hello_len) : 0;
    free(t->hello);
    t->hello = NULL;
    pthread_mutex_lock(&t->lock);
    t->version = version;
    t->group = group;
    pthread_mutex_unlock(&t->lock);
    rift_nw_tell(t, 'R');
    rift_nw_pull(t);
  } else if (state == RIFT_NW_WAITING || state == RIFT_NW_FAILED) {
    char why[400];
    pthread_mutex_lock(&t->lock);
    bool distrust = *t->distrust;
    if (distrust) memcpy(why, t->distrust, sizeof(why));
    t->broken = true;
    pthread_mutex_unlock(&t->lock);
    if (!t->told) {
      if (!distrust) rift_nw_reason(error, why, sizeof(why));
      rift_nw_fail(t, distrust ? "TLS certificate verification failed" : "TLS handshake failed", why);
      rift_nw_tell(t, 'F');
    }
  } else if (state == RIFT_NW_CANCELLED) {
    rift_nw_on_cancelled(t);
  }
  rift_nw_unref(t);
}

/* Checks the peer's certificate for the name by the system's rules for a TLS server, with
   the system's roots, or only those of the CA file. */
static void rift_nw_on_verify(RiftBlock *b, void *metadata, void *sec_trust, void *complete) {
  RiftNwTls *t = b->t;
  (void)metadata;
  void *trust = nw.sec_trust_copy_ref(sec_trust), *why = NULL;
  void *name = nw.CFStringCreateWithCString(NULL, t->name, RIFT_NW_UTF8);
  void *policy = name ? nw.SecPolicyCreateSSL(1, name) : NULL;
  bool ok = trust && policy && !nw.SecTrustSetPolicies(trust, policy) &&
      (!t->anchors || (!nw.SecTrustSetAnchorCertificates(trust, t->anchors) &&
                       !nw.SecTrustSetAnchorCertificatesOnly(trust, 1)));
  ok = ok && nw.SecTrustEvaluateWithError(trust, &why);
  if (!ok) {
    void *text = why ? nw.CFErrorCopyDescription(why) : NULL;
    pthread_mutex_lock(&t->lock);
    if (!text || !nw.CFStringGetCString(text, t->distrust, sizeof(t->distrust), RIFT_NW_UTF8))
      snprintf(t->distrust, sizeof(t->distrust), "the certificate is not trusted");
    pthread_mutex_unlock(&t->lock);
    if (text) nw.CFRelease(text);
  }
  if (why) nw.CFRelease(why);
  if (policy) nw.CFRelease(policy);
  if (name) nw.CFRelease(name);
  if (trust) nw.CFRelease(trust);
  ((void (*)(void *, bool))((RiftBlock *)complete)->invoke)(complete, ok);
}

/* The certificates of a PEM file, or NULL when it has none or one that cannot be read. */
static void *rift_nw_certificates(const char *path) {
  FILE *f = fopen(path, "rb");
  if (!f) return NULL;
  size_t len = 0, cap = 0;
  char *text = NULL;
  for (;;) {
    if (cap - len < 4097) {
      char *more = realloc(text, cap = cap * 2 + 8192);
      if (!more) { free(text); fclose(f); return NULL; }
      text = more;
    }
    size_t n = fread(text + len, 1, cap - len - 1, f);
    len += n;
    if (!n) break;
  }
  bool failed = ferror(f) != 0 || strlen((text[len] = 0, text)) != len;
  fclose(f);
  void *all = nw.CFArrayCreateMutable(NULL, 0, nw.array_callbacks);
  static const char begin[] = "-----BEGIN CERTIFICATE-----", end[] = "-----END CERTIFICATE-----";
  for (char *at = text; !failed && (at = strstr(at, begin));) {
    at += sizeof(begin) - 1;
    char *stop = strstr(at, end);
    if (!stop) { failed = true; break; }
    /* Decode base64 in place: whitespace is skipped and `=` only ends it. */
    uint8_t *der = (uint8_t *)at;
    size_t size = 0;
    uint32_t bits = 0;
    int have = 0, pads = 0, digits = 0;
    for (char *c = at; c < stop && !failed; c++) {
      int v = *c >= 'A' && *c <= 'Z' ? *c - 'A' : *c >= 'a' && *c <= 'z' ? *c - 'a' + 26 :
              *c >= '0' && *c <= '9' ? *c - '0' + 52 : *c == '+' ? 62 : *c == '/' ? 63 : -1;
      if (*c == '\n' || *c == '\r' || *c == ' ' || *c == '\t') continue;
      digits++;
      if (*c == '=' && pads < 2) { pads++; continue; }
      if (v < 0 || pads) { failed = true; break; }
      bits = bits << 6 | (uint32_t)v;
      if ((have += 6) >= 8) der[size++] = (uint8_t)(bits >> (have -= 8));
    }
    if (digits % 4) failed = true;
    void *data = failed ? NULL : nw.CFDataCreate(NULL, der, (long)size);
    void *certificate = data ? nw.SecCertificateCreateWithData(NULL, data) : NULL;
    if (certificate) { nw.CFArrayAppendValue(all, certificate); nw.CFRelease(certificate); }
    else failed = true;
    if (data) nw.CFRelease(data);
    at = stop + sizeof(end) - 1;
  }
  free(text);
  if (failed || !nw.CFArrayGetCount(all)) { nw.CFRelease(all); return NULL; }
  return all;
}

static dispatch_source_t rift_nw_source(RiftNwTls *t, dispatch_source_type_t type, int fd, dispatch_function_t f) {
  dispatch_source_t s = dispatch_source_create(type, (uintptr_t)fd, 0, t->q);
  if (!s) return NULL;
  dispatch_set_context(s, rift_nw_ref(t));
  dispatch_source_set_event_handler_f(s, f);
  dispatch_source_set_cancel_handler_f(s, rift_nw_unref);
  return s;
}

/* Starts a client on the TCP socket `fd`, which stays the caller's. NULL and `error` when it
   cannot start. `ca` is a PEM file or NULL. */
static RiftNwTls *rift_nw_client(int fd, const char *name, const char *ca, const char **error) {
  pthread_once(&rift_nw_once, rift_nw_load);
  if ((*error = rift_nw_load_error)) return NULL;
  if (!ca || !*ca) ca = getenv("SSL_CERT_FILE");
  void *anchors = ca && *ca ? rift_nw_certificates(ca) : NULL;
  if (ca && *ca && !anchors) { *error = "cannot load CA file: it has no certificate that can be read"; return NULL; }
  *error = "cannot start TLS: the system is out of memory or descriptors";
  RiftNwTls *t = calloc(1, sizeof(*t));
  if (!t) { if (anchors) nw.CFRelease(anchors); return NULL; }
  /* A thread of the framework can be the next to change the count, with no lock of this file
     in between. */
  __atomic_store_n(&t->refs, 1, __ATOMIC_RELEASE);
  t->anchors = anchors;
  t->in_end = &t->in;
  t->tcp = fcntl(fd, F_DUPFD_CLOEXEC, 0);
  t->name = strdup(name);
  t->hello = malloc(RIFT_NW_HELLO);
  int room = 262144, one = 1;
  bool ok = t->tcp >= 0 && t->name && t->hello && !socketpair(AF_UNIX, SOCK_STREAM, 0, t->plain);
  for (int i = 0; ok && i < 2; i++) {
    ok = fcntl(t->plain[i], F_SETFL, O_NONBLOCK) >= 0 && fcntl(t->plain[i], F_SETFD, FD_CLOEXEC) >= 0 &&
        !setsockopt(t->plain[i], SOL_SOCKET, SO_NOSIGPIPE, &one, sizeof(one));
    setsockopt(t->plain[i], SOL_SOCKET, i ? SO_SNDBUF : SO_RCVBUF, &room, sizeof(room));
  }
  if (!ok) {
    if (t->tcp >= 0) close(t->tcp);
    if (t->plain[1]) { close(t->plain[0]); close(t->plain[1]); }
    if (anchors) nw.CFRelease(anchors);
    free(t->name);
    free(t->hello);
    free(t);
    return NULL;
  }
  pthread_mutex_init(&t->lock, NULL);
  t->q = dispatch_queue_create("rift.tls", DISPATCH_QUEUE_SERIAL);
  t->sent = dispatch_semaphore_create(0);
  t->gone = dispatch_semaphore_create(0);
  t->tcp_read = rift_nw_source(t, DISPATCH_SOURCE_TYPE_READ, t->tcp, rift_nw_on_readable);
  t->tcp_write = rift_nw_source(t, DISPATCH_SOURCE_TYPE_WRITE, t->tcp, rift_nw_on_writable);
  t->plain_write = rift_nw_source(t, DISPATCH_SOURCE_TYPE_WRITE, t->plain[1], rift_nw_on_pushable);

  void *framer = nw.nw_framer_create_options(nw.framer);
  dispatch_semaphore_t holder = dispatch_semaphore_create(0);
  dispatch_set_context(holder, rift_nw_ref(t));
  dispatch_set_finalizer_f(holder, rift_nw_unref);
  nw.nw_framer_options_set_object_value(framer, "rift", holder);
  dispatch_release(holder);
  void *tls = nw.nw_tls_create_options();
  void *options = nw.nw_tls_copy_sec_protocol_options(tls);
  struct in6_addr ip;
  /* RFC 6066: only a host name is sent, never an address. */
  if (!inet_pton(AF_INET, name, &ip) && !inet_pton(AF_INET6, name, &ip))
    nw.sec_protocol_options_set_tls_server_name(options, name);
  nw.sec_protocol_options_set_min_tls_protocol_version(options, 0x0303);
  /* Every connection has the endpoint below, so none may resume the session of another:
     that would skip the check of the certificate. */
  nw.sec_protocol_options_set_tls_resumption_enabled(options, false);
  nw.sec_protocol_options_set_tls_tickets_enabled(options, false);
  nw.sec_protocol_options_set_verify_block(options, RIFT_BLOCK(rift_nw_on_verify, t),
                                           dispatch_get_global_queue(QOS_CLASS_DEFAULT, 0));
  /* The endpoint is never used: the framer sends nothing to the protocol below it. */
  void *parameters = nw.nw_parameters_create_secure_udp(nw.no_dtls, nw.default_udp);
  void *stack = nw.nw_parameters_copy_default_protocol_stack(parameters);
  nw.nw_protocol_stack_prepend_application_protocol(stack, framer);
  nw.nw_protocol_stack_prepend_application_protocol(stack, tls);
  void *endpoint = nw.nw_endpoint_create_host("127.0.0.1", "9");
  t->connection = nw.nw_connection_create(endpoint, parameters);
  nw.nw_connection_set_queue(t->connection, t->q);
  nw.nw_connection_set_state_changed_handler(t->connection, RIFT_BLOCK(rift_nw_on_state, t));
  void *made[] = {framer, tls, options, parameters, stack, endpoint};
  for (int i = 0; i < 6; i++) nw.nw_release(made[i]);
  t->reading = true;
  dispatch_resume(t->tcp_read);
  nw.nw_connection_start(t->connection);
  *error = NULL;
  return t;
}

static void rift_nw_on_sent(RiftBlock *b, void *error) {
  RiftNwTls *t = b->t;
  pthread_mutex_lock(&t->lock);
  if (error) t->send_error = nw.nw_error_get_error_domain(error) == 1 ? nw.nw_error_get_error_code(error) : EPIPE;
  pthread_mutex_unlock(&t->lock);
  dispatch_semaphore_signal(t->sent);
}

/* The steps that Rift calls, one at a time in each direction. Each returns a count, or -1
   with `errno`: EAGAIN to wait for the descriptor of the direction, or 0 with `why`. */
static ssize_t rift_nw_failed(RiftNwTls *t, const char *fallback, char *why, size_t size) {
  pthread_mutex_lock(&t->lock);
  if (*t->error) snprintf(why, size, "%s", t->error);
  else snprintf(why, size, "%s: %s", fallback, strerror(t->out_error ? t->out_error : t->send_error ? t->send_error : EPIPE));
  pthread_mutex_unlock(&t->lock);
  errno = 0;
  return -1;
}
static ssize_t rift_nw_read(RiftNwTls *t, void *to, size_t max, char *why, size_t size) {
  ssize_t n;
  do n = recv(t->plain[0], to, max, 0); while (n < 0 && errno == EINTR);
  if (n) return n;
  pthread_mutex_lock(&t->lock);
  bool failed = *t->error;
  pthread_mutex_unlock(&t->lock);
  return failed ? rift_nw_failed(t, "TLS read failed", why, size) : 0;
}
static ssize_t rift_nw_handshake(RiftNwTls *t, char *why, size_t size) {
  char status = 0;
  ssize_t n;
  do n = recv(t->plain[0], &status, 1, 0); while (n < 0 && errno == EINTR);
  if (n < 0) return n;
  return status == 'R' ? 1 : rift_nw_failed(t, "TLS handshake failed", why, size);
}
/* Whether what was written is in the TCP socket. */
static bool rift_nw_flushed(RiftNwTls *t) {
  pthread_mutex_lock(&t->lock);
  rift_nw_flush(t);
  bool done = !t->out_len;
  pthread_mutex_unlock(&t->lock);
  return done;
}
static ssize_t rift_nw_write(RiftNwTls *t, const void *from, size_t len, char *why, size_t size) {
  if (!rift_nw_flushed(t)) { errno = EAGAIN; return -1; }
  pthread_mutex_lock(&t->lock);
  bool broken = t->broken || t->out_error || t->send_error;
  pthread_mutex_unlock(&t->lock);
  if (broken) return rift_nw_failed(t, "TLS write failed", why, size);
  if (len > RIFT_NW_CHUNK) len = RIFT_NW_CHUNK;
  if (!len) return 0;
  dispatch_data_t data = dispatch_data_create(from, len, NULL, DISPATCH_DATA_DESTRUCTOR_DEFAULT);
  nw.nw_connection_send(t->connection, data, nw.default_message, false, RIFT_BLOCK(rift_nw_on_sent, t));
  dispatch_release(data);
  /* The framework only encrypts here, so this is short. */
  bool stalled = dispatch_semaphore_wait(t->sent, dispatch_time(DISPATCH_TIME_NOW, RIFT_NW_STALL_MS * (int64_t)NSEC_PER_MSEC));
  pthread_mutex_lock(&t->lock);
  if (stalled) t->send_error = ETIMEDOUT;
  broken = t->out_error || t->send_error;
  pthread_mutex_unlock(&t->lock);
  return broken ? rift_nw_failed(t, "TLS write failed", why, size) : (ssize_t)len;
}

static const char *rift_nw_info(RiftNwTls *t, bool want_group) {
  pthread_mutex_lock(&t->lock);
  uint16_t version = t->version, group = t->group;
  pthread_mutex_unlock(&t->lock);
  if (!want_group) return version == 0x0304 ? "TLSv1.3" : version == 0x0303 ? "TLSv1.2" : "";
  switch (group) {
    case 0x11ec: return "X25519MLKEM768";
    case 0x001d: return "x25519";
    case 0x001e: return "x448";
    case 0x0017: return "secp256r1";
    case 0x0018: return "secp384r1";
    case 0x0019: return "secp521r1";
    default: return "";
  }
}

/* Ends the connection: tells the other side when `notify`, and gives up Rift's reference. */
static void rift_nw_close(RiftNwTls *t, bool notify) {
  nw.nw_connection_cancel(t->connection);
  if (notify) dispatch_semaphore_wait(t->gone, dispatch_time(DISPATCH_TIME_NOW, RIFT_NW_CLOSE_MS * (int64_t)NSEC_PER_MSEC));
  rift_nw_unref(t);
}
#endif
