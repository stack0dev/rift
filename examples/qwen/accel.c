// Optional BLAS/Accelerate FFI shim for examples/qwen (--accel).
//
// Build on macOS (uses Apple Silicon AMX via Accelerate.framework):
//   cc -O3 -shared -framework Accelerate examples/qwen/accel.c -o /tmp/qwen-weights/libqwen_accel.dylib
//
// Build on Linux (OpenBLAS):
//   cc -O3 -shared -fPIC examples/qwen/accel.c -lopenblas -o /tmp/qwen-weights/libqwen_accel.so

#include <math.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#ifdef __APPLE__
#define ACCELERATE_NEW_LAPACK
#include <Accelerate/Accelerate.h>
#else
#include <cblas.h>
#endif

// Decodes BF16 (0), F16 (1), or F32 (2) tensor bytes into a newly allocated float32 buffer.
uint64_t qwen_load_f32(const uint8_t *raw, int64_t byte_offset, int64_t count, int64_t dtype_code) {
  float *out = (float *)malloc((size_t)count * sizeof(float));
  if (!out) return 0;
  const uint8_t *src = raw + byte_offset;
  if (dtype_code == 0) {
    const uint16_t *p = (const uint16_t *)src;
    uint32_t *dst = (uint32_t *)out;
    for (int64_t i = 0; i < count; i++) {
      dst[i] = ((uint32_t)p[i]) << 16;
    }
  } else if (dtype_code == 1) {
    const uint16_t *p = (const uint16_t *)src;
    for (int64_t i = 0; i < count; i++) {
      uint16_t h = p[i];
      uint32_t sign = ((uint32_t)(h & 0x8000u)) << 16;
      uint32_t exp = (h >> 10) & 0x1fu;
      uint32_t frac = h & 0x3ffu;
      uint32_t f;
      if (exp == 0) {
        if (frac == 0) {
          f = sign;
        } else {
          int shift = 0;
          while ((frac & 0x400u) == 0) { frac <<= 1; shift++; }
          frac &= 0x3ffu;
          f = sign | ((uint32_t)(127 - 14 - shift) << 23) | (frac << 13);
        }
      } else if (exp == 31) {
        f = sign | (0xffu << 23) | (frac << 13);
      } else {
        f = sign | ((exp + 112u) << 23) | (frac << 13);
      }
      memcpy(&out[i], &f, sizeof(float));
    }
  } else {
    memcpy(out, src, (size_t)count * sizeof(float));
  }
  return (uint64_t)(uintptr_t)out;
}

void qwen_copy_row(uint64_t table_ptr, int64_t row_idx, uint64_t dst_ptr, int64_t cols) {
  const float *src = ((const float *)(uintptr_t)table_ptr) + row_idx * cols;
  memcpy((void *)(uintptr_t)dst_ptr, src, (size_t)cols * sizeof(float));
}

void qwen_rmsnorm(uint64_t x_ptr, uint64_t w_ptr, uint64_t out_ptr, int64_t n, double eps) {
  const float *x = (const float *)(uintptr_t)x_ptr;
  const float *w = (const float *)(uintptr_t)w_ptr;
  float *out = (float *)(uintptr_t)out_ptr;
  double ss = 0.0;
  for (int64_t i = 0; i < n; i++) ss += (double)x[i] * (double)x[i];
  float inv = (float)(1.0 / sqrt(ss / (double)n + eps));
  for (int64_t i = 0; i < n; i++) out[i] = x[i] * inv * w[i];
}

// Matrix-vector multiply: y[rows] = W[rows, cols] @ x[cols] (+ bias if bias_ptr != 0).
void qwen_gemv(uint64_t w_ptr, uint64_t x_ptr, uint64_t y_ptr, int64_t rows, int64_t cols, uint64_t bias_ptr) {
  const float *w = (const float *)(uintptr_t)w_ptr;
  const float *x = (const float *)(uintptr_t)x_ptr;
  float *y = (float *)(uintptr_t)y_ptr;
  cblas_sgemv(CblasRowMajor, CblasNoTrans, (int)rows, (int)cols, 1.0f, w, (int)cols, x, 1, 0.0f, y, 1);
  if (bias_ptr != 0) {
    const float *b = (const float *)(uintptr_t)bias_ptr;
    for (int64_t i = 0; i < rows; i++) y[i] += b[i];
  }
}

void qwen_add_inplace(uint64_t dst_ptr, uint64_t add_ptr, int64_t n) {
  float *dst = (float *)(uintptr_t)dst_ptr;
  const float *add = (const float *)(uintptr_t)add_ptr;
  for (int64_t i = 0; i < n; i++) dst[i] += add[i];
}

// SwiGLU activation in place: gate[i] = silu(gate[i]) * up[i]
void qwen_silu_mul(uint64_t gate_ptr, uint64_t up_ptr, int64_t n) {
  float *g = (float *)(uintptr_t)gate_ptr;
  const float *u = (const float *)(uintptr_t)up_ptr;
  for (int64_t i = 0; i < n; i++) {
    float x = g[i];
    g[i] = (x / (1.0f + expf(-x))) * u[i];
  }
}

// Half-split RoPE (HuggingFace Qwen2 convention: pairs (i, i + head_dim/2))
void qwen_rope_inplace(uint64_t vec_ptr, int64_t n_heads, int64_t head_dim, int64_t pos, double theta) {
  float *v = (float *)(uintptr_t)vec_ptr;
  int64_t half = head_dim / 2;
  for (int64_t i = 0; i < half; i++) {
    double freq = 1.0 / pow(theta, (double)(2 * i) / (double)head_dim);
    double angle = (double)pos * freq;
    float c = (float)cos(angle);
    float s = (float)sin(angle);
    for (int64_t h = 0; h < n_heads; h++) {
      float *vh = v + h * head_dim;
      float x0 = vh[i];
      float x1 = vh[i + half];
      vh[i] = x0 * c - x1 * s;
      vh[i + half] = x1 * c + x0 * s;
    }
  }
}

// Appends K/V at `pos` into cache and runs Grouped-Query Attention (GQA) into `out_ptr`.
// packed_dims encodes (n_q_heads << 32) | (n_kv_heads << 16) | head_dim to stay within 6 int args.
void qwen_gqa_step(
    uint64_t q_ptr,
    uint64_t k_cache_ptr,
    uint64_t v_cache_ptr,
    uint64_t out_ptr,
    int64_t pos,
    int64_t packed_dims) {
  int64_t n_q = (packed_dims >> 32) & 0xffff;
  int64_t n_kv = (packed_dims >> 16) & 0xffff;
  int64_t hd = packed_dims & 0xffff;
  int64_t kv_dim = n_kv * hd;
  int64_t group = n_q / n_kv;
  int64_t seq_len = pos + 1;

  const float *q = (const float *)(uintptr_t)q_ptr;
  const float *kc = (const float *)(uintptr_t)k_cache_ptr;
  const float *vc = (const float *)(uintptr_t)v_cache_ptr;
  float *out = (float *)(uintptr_t)out_ptr;
  float scale = 1.0f / sqrtf((float)hd);
  float *scores = (float *)malloc((size_t)seq_len * sizeof(float));

  for (int64_t h = 0; h < n_q; h++) {
    int64_t kvh = h / group;
    const float *qh = q + h * hd;
    float max_sc = -1e30f;
    for (int64_t t = 0; t < seq_len; t++) {
      const float *kh = kc + t * kv_dim + kvh * hd;
      float dot = 0.0f;
      for (int64_t d = 0; d < hd; d++) dot += qh[d] * kh[d];
      float sc = dot * scale;
      scores[t] = sc;
      if (sc > max_sc) max_sc = sc;
    }
    float sum = 0.0f;
    for (int64_t t = 0; t < seq_len; t++) {
      scores[t] = expf(scores[t] - max_sc);
      sum += scores[t];
    }
    float inv = 1.0f / sum;
    float *oh = out + h * hd;
    memset(oh, 0, (size_t)hd * sizeof(float));
    for (int64_t t = 0; t < seq_len; t++) {
      float w = scores[t] * inv;
      const float *vh = vc + t * kv_dim + kvh * hd;
      for (int64_t d = 0; d < hd; d++) oh[d] += w * vh[d];
    }
  }
  free(scores);
}

int64_t qwen_argmax_f32(uint64_t ptr, int64_t n) {
  const float *p = (const float *)(uintptr_t)ptr;
  int64_t best = 0;
  float best_v = p[0];
  for (int64_t i = 1; i < n; i++) {
    if (p[i] > best_v) {
      best_v = p[i];
      best = i;
    }
  }
  return best;
}

void qwen_topk_f32(uint64_t logits_ptr, int64_t n, int64_t k, uint64_t out_ids_ptr, uint64_t out_vals_ptr) {
  const float *p = (const float *)(uintptr_t)logits_ptr;
  int64_t *ids = (int64_t *)(uintptr_t)out_ids_ptr;
  float *vals = (float *)(uintptr_t)out_vals_ptr;
  for (int64_t i = 0; i < k; i++) {
    ids[i] = -1;
    vals[i] = -1e30f;
  }
  for (int64_t i = 0; i < n; i++) {
    float v = p[i];
    if (v > vals[k - 1]) {
      int64_t pos = k - 1;
      while (pos > 0 && v > vals[pos - 1]) {
        vals[pos] = vals[pos - 1];
        ids[pos] = ids[pos - 1];
        pos--;
      }
      vals[pos] = v;
      ids[pos] = i;
    }
  }
}

double qwen_get_f32(uint64_t ptr, int64_t idx) {
  return (double)((const float *)(uintptr_t)ptr)[idx];
}
