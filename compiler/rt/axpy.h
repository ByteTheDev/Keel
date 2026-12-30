/* Vectorized prefix of `dst[d + i] += src[s + i] * factor` loops. Separate from keel.h because
 * arm_neon.h alone would double the time it takes to compile a small program. */
#ifndef KEEL_AXPY_H
#define KEEL_AXPY_H
#include "keel.h"

/* Speculate only on a non-overlapping, in-bounds prefix. Unprocessed elements
   run through the original scalar loop, preserving trap order and locations. */
static inline int64_t k_try_offset(int64_t a, int64_t b) {
  int64_t off;
  return __builtin_mul_overflow(a, b, &off) ? -1 : off;
}

#if defined(__aarch64__) && defined(__ARM_NEON)
#include <arm_neon.h>
static inline int64_t k_axpy_prefix(KSlice dst, int64_t d, KSlice src, int64_t s, int64_t factor, int64_t n) {
  if (n < 8 || d < 0 || s < 0 || n > dst.n - d || n > src.n - s ||
      src.p == dst.p || factor < INT32_MIN || factor > INT32_MAX) return 0;
  int64_t *out = (int64_t *)dst.p + d;
  const int64_t *in = (const int64_t *)src.p + s;
  int64_t i = 0;
  for (; i <= n - 8; i += 8) {
    uint64x2_t bad = vdupq_n_u64(0);
    int64x2_t sums[4];
    for (int j = 0; j < 4; j++) {
      int64x2_t x = vld1q_s64(in + i + 2 * j);
      int64x2_t y = vld1q_s64(out + i + 2 * j);
      // Products of two signed 32-bit operands fit exactly in 64 bits.
      int32x2_t narrow = vmovn_s64(x);
      int64x2_t product = vmull_n_s32(narrow, (int32_t)factor);
      int64x2_t z = vaddq_s64(y, product);
      bad = vorrq_u64(bad, veorq_u64(vceqq_s64(x, vmovl_s32(narrow)), vdupq_n_u64(UINT64_MAX)));
      // Signed addition overflows iff both input signs differ from the sum.
      bad = vorrq_u64(bad, vreinterpretq_u64_s64(vandq_s64(veorq_s64(z, y), veorq_s64(z, product))));
      sums[j] = z;
    }
    if ((vgetq_lane_u64(bad, 0) | vgetq_lane_u64(bad, 1)) >> 63) break;
    for (int j = 0; j < 4; j++) vst1q_s64(out + i + 2 * j, sums[j]);
  }
  return i;
}
#else
#define k_axpy_prefix(dst, d, src, s, factor, n) INT64_C(0)
#endif
#endif
