/* SHA-256 and HMAC-SHA256, after CORE_RUNTIME. The library of the system makes them, as
   src/crypto.rs says for `rift run`: CommonCrypto on Apple, CNG on Windows, and else libcrypto,
   loaded at the first use. The code below is for a system without one, and for a call that
   fails. */

#ifndef _WIN32
#ifdef __APPLE__
#define RIFT_LIBS(n) "/opt/homebrew/opt/openssl@4/lib/" n ".4.dylib", \
  "/opt/homebrew/lib/" n ".4.dylib", "/opt/homebrew/opt/openssl@3/lib/" n ".3.dylib", \
  "/opt/homebrew/opt/openssl/lib/" n ".dylib", "/opt/homebrew/lib/" n ".3.dylib", \
  "/opt/homebrew/lib/" n ".dylib", "/usr/local/opt/openssl@4/lib/" n ".4.dylib", \
  "/usr/local/lib/" n ".4.dylib", "/usr/local/opt/openssl@3/lib/" n ".3.dylib", \
  "/usr/local/opt/openssl/lib/" n ".dylib", "/usr/local/lib/" n ".dylib", \
  n ".4.dylib", n ".3.dylib", NULL /* macOS ends a program that loads n ".dylib" of its own */
#else
#define RIFT_LIBS(n) n ".so.4", n ".so.3", n ".so.1.1", n ".so", NULL
#endif

/* The library that `override` names, or else the first of `names` that opens. */
static void *rift_library(const char *override, const char **names) {
  void *h = override && *override ? dlopen(override, RTLD_LAZY | RTLD_LOCAL) : NULL;
  for (; !h && *names; names++) h = dlopen(*names, RTLD_LAZY | RTLD_LOCAL);
  return h;
}
#endif

typedef struct {
  uint32_t h[8];
  uint8_t buf[64];
  size_t buf_len;
  uint64_t total_len;
} RiftSha256;

static inline uint32_t rift_rotr32(uint32_t x, unsigned n) {
  return (x >> n) | (x << (32u - n));
}

static void rift_sha256_init(RiftSha256 *s) {
  s->h[0] = 0x6a09e667u; s->h[1] = 0xbb67ae85u; s->h[2] = 0x3c6ef372u; s->h[3] = 0xa54ff53au;
  s->h[4] = 0x510e527fu; s->h[5] = 0x9b05688cu; s->h[6] = 0x1f83d9abu; s->h[7] = 0x5be0cd19u;
  s->buf_len = 0;
  s->total_len = 0;
}

static void rift_sha256_compress(uint32_t h[8], const uint8_t block[64]) {
  static const uint32_t K[64] = {
    0x428a2f98u, 0x71374491u, 0xb5c0fbcfu, 0xe9b5dba5u, 0x3956c25bu, 0x59f111f1u, 0x923f82a4u, 0xab1c5ed5u,
    0xd807aa98u, 0x12835b01u, 0x243185beu, 0x550c7dc3u, 0x72be5d74u, 0x80deb1feu, 0x9bdc06a7u, 0xc19bf174u,
    0xe49b69c1u, 0xefbe4786u, 0x0fc19dc6u, 0x240ca1ccu, 0x2de92c6fu, 0x4a7484aau, 0x5cb0a9dcu, 0x76f988dau,
    0x983e5152u, 0xa831c66du, 0xb00327c8u, 0xbf597fc7u, 0xc6e00bf3u, 0xd5a79147u, 0x06ca6351u, 0x14292967u,
    0x27b70a85u, 0x2e1b2138u, 0x4d2c6dfcu, 0x53380d13u, 0x650a7354u, 0x766a0abbu, 0x81c2c92eu, 0x92722c85u,
    0xa2bfe8a1u, 0xa81a664bu, 0xc24b8b70u, 0xc76c51a3u, 0xd192e819u, 0xd6990624u, 0xf40e3585u, 0x106aa070u,
    0x19a4c116u, 0x1e376c08u, 0x2748774cu, 0x34b0bcb5u, 0x391c0cb3u, 0x4ed8aa4au, 0x5b9cca4fu, 0x682e6ff3u,
    0x748f82eeu, 0x78a5636fu, 0x84c87814u, 0x8cc70208u, 0x90befffau, 0xa4506cebu, 0xbef9a3f7u, 0xc67178f2u
  };
  uint32_t w[64];
  for (int i = 0; i < 16; i++) {
    w[i] = ((uint32_t)block[i * 4] << 24) | ((uint32_t)block[i * 4 + 1] << 16)
         | ((uint32_t)block[i * 4 + 2] << 8) | (uint32_t)block[i * 4 + 3];
  }
  for (int i = 16; i < 64; i++) {
    uint32_t s0 = rift_rotr32(w[i - 15], 7) ^ rift_rotr32(w[i - 15], 18) ^ (w[i - 15] >> 3);
    uint32_t s1 = rift_rotr32(w[i - 2], 17) ^ rift_rotr32(w[i - 2], 19) ^ (w[i - 2] >> 10);
    w[i] = w[i - 16] + s0 + w[i - 7] + s1;
  }
  uint32_t a = h[0], b = h[1], c = h[2], d = h[3], e = h[4], f = h[5], g = h[6], hh = h[7];
  for (int i = 0; i < 64; i++) {
    uint32_t s1 = rift_rotr32(e, 6) ^ rift_rotr32(e, 11) ^ rift_rotr32(e, 25);
    uint32_t ch = (e & f) ^ ((~e) & g);
    uint32_t t1 = hh + s1 + ch + K[i] + w[i];
    uint32_t s0 = rift_rotr32(a, 2) ^ rift_rotr32(a, 13) ^ rift_rotr32(a, 22);
    uint32_t maj = (a & b) ^ (a & c) ^ (b & c);
    uint32_t t2 = s0 + maj;
    hh = g; g = f; f = e; e = d + t1;
    d = c; c = b; b = a; a = t1 + t2;
  }
  h[0] += a; h[1] += b; h[2] += c; h[3] += d;
  h[4] += e; h[5] += f; h[6] += g; h[7] += hh;
}

static void rift_sha256_update(RiftSha256 *s, const uint8_t *data, size_t len) {
  s->total_len += (uint64_t)len;
  size_t off = 0;
  if (s->buf_len > 0) {
    size_t take = 64 - s->buf_len;
    if (take > len) take = len;
    if (take > 0) memcpy(s->buf + s->buf_len, data, take);
    s->buf_len += take;
    off += take;
    if (s->buf_len == 64) {
      rift_sha256_compress(s->h, s->buf);
      s->buf_len = 0;
    }
  }
  while (off + 64 <= len) {
    rift_sha256_compress(s->h, data + off);
    off += 64;
  }
  if (off < len) {
    memcpy(s->buf, data + off, len - off);
    s->buf_len = len - off;
  }
}

static void rift_sha256_final(RiftSha256 *s, uint8_t out[32]) {
  uint64_t bit_len = s->total_len * 8ULL;
  s->buf[s->buf_len++] = 0x80;
  if (s->buf_len > 56) {
    memset(s->buf + s->buf_len, 0, 64 - s->buf_len);
    rift_sha256_compress(s->h, s->buf);
    s->buf_len = 0;
  }
  memset(s->buf + s->buf_len, 0, 56 - s->buf_len);
  for (int i = 0; i < 8; i++) {
    s->buf[56 + i] = (uint8_t)(bit_len >> (56 - i * 8));
  }
  rift_sha256_compress(s->h, s->buf);
  for (int i = 0; i < 8; i++) {
    out[i * 4] = (uint8_t)(s->h[i] >> 24);
    out[i * 4 + 1] = (uint8_t)(s->h[i] >> 16);
    out[i * 4 + 2] = (uint8_t)(s->h[i] >> 8);
    out[i * 4 + 3] = (uint8_t)(s->h[i]);
  }
}

static void rift_own_sha256(const uint8_t *data, size_t len, uint8_t out[32]) {
  RiftSha256 s;
  rift_sha256_init(&s);
  rift_sha256_update(&s, data, len);
  rift_sha256_final(&s, out);
}

static void rift_own_hmac_sha256(const uint8_t *key, size_t key_len, const uint8_t *data,
                                 size_t len, uint8_t out[32]) {
  uint8_t block[64] = {0};
  if (key_len > 64) rift_own_sha256(key, key_len, block);
  else if (key_len > 0) memcpy(block, key, key_len);
  RiftSha256 s;
  for (int i = 0; i < 64; i++) block[i] ^= 0x36;
  rift_sha256_init(&s);
  rift_sha256_update(&s, block, 64);
  rift_sha256_update(&s, data, len);
  rift_sha256_final(&s, out);
  for (int i = 0; i < 64; i++) block[i] ^= 0x36 ^ 0x5c;
  rift_sha256_init(&s);
  rift_sha256_update(&s, block, 64);
  rift_sha256_update(&s, out, 32);
  rift_sha256_final(&s, out);
}

#ifdef _WIN32
typedef long (__stdcall *RiftCreateHash)(void *, void **, unsigned char *, unsigned long,
                                         unsigned char *, unsigned long, unsigned long);
typedef long (__stdcall *RiftHashData)(void *, unsigned char *, unsigned long, unsigned long);
typedef long (__stdcall *RiftDestroyHash)(void *);
static struct {
  RiftCreateHash create;
  RiftHashData data, finish;
  RiftDestroyHash destroy;
} rift_cng;
static INIT_ONCE rift_cng_once = INIT_ONCE_STATIC_INIT;

static BOOL CALLBACK rift_load_cng(PINIT_ONCE once, PVOID unused, PVOID *context) {
  (void)once; (void)unused; (void)context;
  HMODULE lib = LoadLibraryA("bcrypt.dll");
  if (!lib) return TRUE;
  rift_cng.create = (RiftCreateHash)(void *)GetProcAddress(lib, "BCryptCreateHash");
  rift_cng.data = (RiftHashData)(void *)GetProcAddress(lib, "BCryptHashData");
  rift_cng.finish = (RiftHashData)(void *)GetProcAddress(lib, "BCryptFinishHash");
  rift_cng.destroy = (RiftDestroyHash)(void *)GetProcAddress(lib, "BCryptDestroyHash");
  return TRUE;
}

/* `algorithm` is a handle of bcrypt.h that needs no opening. */
static bool rift_cng_hash(uintptr_t algorithm, const uint8_t *key, size_t key_len,
                          const uint8_t *data, size_t len, uint8_t out[32]) {
  InitOnceExecuteOnce(&rift_cng_once, rift_load_cng, NULL, NULL);
  if (!rift_cng.create || !rift_cng.data || !rift_cng.finish || !rift_cng.destroy) return false;
  if (key_len > 0x7fffffff) return false;
  void *hash = NULL;
  if (rift_cng.create((void *)algorithm, &hash, NULL, 0, (unsigned char *)key,
                      (unsigned long)key_len, 0) < 0) return false;
  bool made = true;
  while (made && len > 0) {
    unsigned long part = len > (1ul << 30) ? 1ul << 30 : (unsigned long)len;
    made = rift_cng.data(hash, (unsigned char *)data, part, 0) >= 0;
    data += part;
    len -= part;
  }
  made = made && rift_cng.finish(hash, out, 32, 0) >= 0;
  rift_cng.destroy(hash);
  return made;
}

static bool rift_system_sha256(const uint8_t *data, size_t len, uint8_t out[32]) {
  return rift_cng_hash(0x41, NULL, 0, data, len, out);
}

static bool rift_system_hmac_sha256(const uint8_t *key, size_t key_len, const uint8_t *data,
                                    size_t len, uint8_t out[32]) {
  return rift_cng_hash(0xb1, key, key_len, data, len, out);
}
#else
/* BoringSSL and aws-lc have `size_t` where OpenSSL has `int key_len`, so a key length is passed
   as `size_t` and never above INT_MAX, which both read alike. */
static struct {
  const void *sha256;
  int (*digest)(const void *, size_t, unsigned char *, unsigned *, const void *, void *);
  unsigned char *(*hmac)(const void *, const void *, size_t, const unsigned char *, size_t,
                         unsigned char *, unsigned *);
} rift_libcrypto;
static pthread_once_t rift_libcrypto_once = PTHREAD_ONCE_INIT;

static void rift_load_libcrypto(void) {
  const char *override = getenv("RIFT_LIBCRYPTO");
#ifdef __APPLE__
  if (!override || !*override) return; /* CommonCrypto */
#endif
#ifndef RIFT_STATIC
  /* A program without shared libraries cannot open one that needs another C library. */
  const char *names[] = {RIFT_LIBS("libcrypto")};
  void *lib = rift_library(override, names);
  if (!lib) return;
  int (*init)(uint64_t, const void *) =
      (int (*)(uint64_t, const void *))dlsym(lib, "OPENSSL_init_crypto");
  if (init) init(0x80000 /* OPENSSL_INIT_NO_ATEXIT */, NULL);
  const void *(*fetch)(void *, const char *, const char *) =
      (const void *(*)(void *, const char *, const char *))dlsym(lib, "EVP_MD_fetch");
  const void *(*built_in)(void) = (const void *(*)(void))dlsym(lib, "EVP_sha256");
  const void *sha256 = fetch ? fetch(NULL, "SHA256", NULL) : NULL;
  if (!sha256 && built_in) sha256 = built_in();
  rift_libcrypto.digest = (int (*)(const void *, size_t, unsigned char *, unsigned *, const void *,
                                   void *))dlsym(lib, "EVP_Digest");
  rift_libcrypto.hmac = (unsigned char *(*)(const void *, const void *, size_t,
                                            const unsigned char *, size_t, unsigned char *,
                                            unsigned *))dlsym(lib, "HMAC");
  if (rift_libcrypto.digest && rift_libcrypto.hmac) rift_libcrypto.sha256 = sha256;
#endif
}

#ifdef __APPLE__
/* libSystem has these. `RiftCCSha256` is `CC_SHA256_CTX`. */
typedef struct { uint32_t words[26]; } RiftCCSha256;
extern int CC_SHA256_Init(RiftCCSha256 *);
extern int CC_SHA256_Update(RiftCCSha256 *, const void *, uint32_t);
extern int CC_SHA256_Final(unsigned char *, RiftCCSha256 *);
extern void CCHmac(uint32_t, const void *, size_t, const void *, size_t, void *);
#endif

static bool rift_system_sha256(const uint8_t *data, size_t len, uint8_t out[32]) {
  pthread_once(&rift_libcrypto_once, rift_load_libcrypto);
  if (rift_libcrypto.sha256) {
    unsigned made = 0;
    return rift_libcrypto.digest(data, len, out, &made, rift_libcrypto.sha256, NULL) == 1
        && made == 32;
  }
#ifdef __APPLE__
  RiftCCSha256 s;
  bool made = CC_SHA256_Init(&s) == 1;
  while (made && len > 0) {
    uint32_t part = len > (1u << 30) ? 1u << 30 : (uint32_t)len;
    made = CC_SHA256_Update(&s, data, part) == 1;
    data += part;
    len -= part;
  }
  return made && CC_SHA256_Final(out, &s) == 1;
#else
  return false;
#endif
}

static bool rift_system_hmac_sha256(const uint8_t *key, size_t key_len, const uint8_t *data,
                                    size_t len, uint8_t out[32]) {
  pthread_once(&rift_libcrypto_once, rift_load_libcrypto);
  if (rift_libcrypto.sha256) {
    unsigned made = 0;
    return key_len <= INT_MAX
        && rift_libcrypto.hmac(rift_libcrypto.sha256, key, key_len, data, len, out, &made)
        && made == 32;
  }
#ifdef __APPLE__
  CCHmac(2 /* kCCHmacAlgSHA256 */, key, key_len, data, len, out);
  return true;
#else
  return false;
#endif
}
#endif

/* The bytes of `v`. libcrypto refuses a null key, which an empty `Bytes` can have. */
static const uint8_t *rift_hashed(RiftVal v, size_t *len) {
  *len = (size_t)rift_bytes_len(v);
  return *len > 0 ? rift_bytes_ptr(v) : (const uint8_t *)"";
}

static RiftVal rift_sha256(RiftVal bytes) {
  size_t len;
  const uint8_t *data = rift_hashed(bytes, &len);
  uint8_t out[32];
  if (!rift_system_sha256(data, len, out)) rift_own_sha256(data, len, out);
  return rift_bytes_from_slice(out, 32);
}

static RiftVal rift_hmac_sha256(RiftVal key_v, RiftVal data_v) {
  size_t key_len, len;
  const uint8_t *key = rift_hashed(key_v, &key_len), *data = rift_hashed(data_v, &len);
  uint8_t out[32];
  if (!rift_system_hmac_sha256(key, key_len, data, len, out))
    rift_own_hmac_sha256(key, key_len, data, len, out);
  return rift_bytes_from_slice(out, 32);
}
