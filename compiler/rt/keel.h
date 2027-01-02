/* Keel runtime: the C side of the language. Generated programs include this header and link
 * core.c (plus net.c and db.c as needed).
 *
 * Conventions
 *  - Every value has a valid all-zero representation (empty string/vec/map, None, variant 0 with
 *    zero payload). Moves copy the bits and zero the source, so dropping a moved value is a no-op.
 *  - Str, Vec, Map/Set, boxes, Lock, Chan and Task point to heap blocks with an atomic refcount.
 *    `copy` increments it; writes first make the block unique (clone when shared).
 *  - `extern "rt"` functions declared in the std sources are named rt_<Owner>_<name> or
 *    rt_<module>_<name> (prelude: rt_<name>). Parameters whose layout depends on a type
 *    parameter are passed as void*; such results are written through an out pointer passed
 *    first. One `const KType*` per type parameter and a KLoc follow the declared parameters.
 */
#ifndef KEEL_H
#define KEEL_H
#include <stdatomic.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

typedef uint8_t KUnit;
typedef const char *KLoc;

/* ------------------------------------------------------------------ strings */

typedef struct KStrB {
  _Atomic int64_t rc;
  int64_t len; /* bytes in use */
  int64_t cap;
  int64_t pad_;
  uint8_t data[];
} KStrB;

/* A null external pointer selects inline storage, including the zero value.
   Inline data moves with the value: never retain a pointer into a temporary. */
#define K_SMALL 8
typedef struct KStr {
  union { KStrB *b; uint8_t small[K_SMALL]; };
  const uint8_t *external; /* literals have an external pointer but no buffer */
  int64_t n;
} KStr;

static inline const uint8_t *k_str_data(const KStr *s) {
  return s->external ? s->external : s->small;
}
static inline KStrB *k_str_buf(const KStr *s) {
  return s->external ? s->b : NULL;
}

// Binds an extern declaration to a C symbol. An asm label is used verbatim, so it
// needs the platform's own symbol prefix ("_" on macOS, nothing on ELF and Win64).
#define K_SYM_STR2(x) #x
#define K_SYM_STR(x) K_SYM_STR2(x)
#define K_SYM(name) __asm__(K_SYM_STR(__USER_LABEL_PREFIX__) name)

#define K_STR(lit, len) ((KStr){.external = (const uint8_t *)(lit), .n = (len)})

typedef struct KType KType;
struct KType {
  int64_t size;
  int64_t align;
  void (*drop)(void *p);                        /* NULL: nothing to release */
  void (*copy)(void *dst, const void *src);     /* NULL: bitwise copy */
  bool (*eq)(const void *a, const void *b);
  uint64_t (*hash)(const void *a);
  void (*show)(KStr *out, const void *a, bool top);
  int (*cmp)(const void *a, const void *b);
  const char *name;
};

extern const KType k_type_unit0; /* zero-size value type used by Set */

#if defined(__GNUC__)
#define K_COLD __attribute__((cold))
#else
#define K_COLD
#endif
_Noreturn K_COLD void k_panic(const char *msg, KLoc loc);
_Noreturn K_COLD void k_panicf(KLoc loc, const char *fmt, ...);
_Noreturn void rt_panic(KStr msg, KLoc loc);
void *k_alloc(int64_t n);
void *k_realloc(void *p, int64_t n);
void k_init(int argc, char **argv);
int k_finish(int code);

/* Release one reference; true if it was the last. A count of 1 seen by a holder of that
   reference cannot change concurrently (no one else can reach the object to copy or drop it),
   so the common unshared case skips the atomic read-modify-write. */
static inline bool k_rc_release(_Atomic int64_t *rc) {
  if (atomic_load_explicit(rc, memory_order_acquire) == 1) return true;
  return atomic_fetch_sub_explicit(rc, 1, memory_order_acq_rel) == 1;
}

static inline void k_str_drop(KStr s) {
  if (s.external && s.b && k_rc_release(&s.b->rc)) free(s.b);
}
static inline KStr k_str_copy(KStr s) {
  if (s.external && s.b) atomic_fetch_add_explicit(&s.b->rc, 1, memory_order_relaxed);
  return s;
}
void k_str_drop_elem(void *p);
bool k_str_eq(KStr a, KStr b);
int k_str_cmp(KStr a, KStr b);
uint64_t k_str_hash(KStr s);
bool k_str_eq_lit(KStr s, const char *lit, int64_t n);
void k_str_append(KStr *s, const void *p, int64_t n);
static inline void k_str_append_str(KStr *s, KStr t) { k_str_append(s, k_str_data(&t), t.n); }
KStr k_str_concat(KStr a, KStr b);
KStr k_str_slice(KStr s, int64_t a, int64_t b, KLoc loc);
/* Valid only while the borrowed string remains in place and unchanged. */
typedef struct { const uint8_t *data; int64_t n; } KStrView;
static inline KStrView k_str_bytes(const KStr *s) { return (KStrView){k_str_data(s), s->n}; }
static inline uint8_t k_str_at(KStrView s, int64_t i, KLoc loc) {
  if ((uint64_t)i >= (uint64_t)s.n) k_panicf(loc, "index %lld out of range for Str of length %lld", (long long)i, (long long)s.n);
  return s.data[i];
}
char *k_cstr(KStr s); /* malloc'd NUL-terminated copy, for C FFI */
KStr k_str_from_c(const char *c);
KStr k_str_from_c0(const char *c); /* NULL is "" */
KStr k_str_with_cap(int64_t cap);

/* formatting (append to out) */
void k_show_lit(KStr *out, const char *s);
void k_show_i64(KStr *out, int64_t v);
void k_show_u64(KStr *out, uint64_t v);
void k_show_f64(KStr *out, double v);
void k_show_bool(KStr *out, bool v);
void k_show_str(KStr *out, KStr s, bool top);

/* hashing */
static inline uint64_t k_hash_u64(uint64_t x) {
  x ^= x >> 30; x *= 0xbf58476d1ce4e5b9ULL;
  x ^= x >> 27; x *= 0x94d049bb133111ebULL;
  x ^= x >> 31;
  return x;
}
/* Integer map keys. Folding both halves of the full product keeps the low bits, which
   pick the slot, dependent on every key bit (packed keys often vary only in high bits). */
static inline uint64_t k_hash_int(uint64_t x) {
#if defined(__SIZEOF_INT128__) && !defined(__wasm__)
  unsigned __int128 product = (unsigned __int128)x * UINT64_C(0x9e3779b97f4a7c15);
  return (uint64_t)product ^ (uint64_t)(product >> 64);
#else
  return k_hash_u64(x);
#endif
}
static inline uint64_t k_hash_mix(uint64_t h, uint64_t x) { return k_hash_u64(h ^ (x + 0x9e3779b97f4a7c15ULL + (h << 6) + (h >> 2))); }

/* ------------------------------------------------------------------ integers */

static inline int64_t k_idx(int64_t i, int64_t n, KLoc loc) {
  if ((uint64_t)i >= (uint64_t)n) k_panicf(loc, "index %lld out of range for length %lld", (long long)i, (long long)n);
  return i;
}

#define K_INT_OPS(T, N, MIN, SIGNED)                                                              \
  static inline T k_add_##N(T a, T b, KLoc l) { T r; if (__builtin_add_overflow(a, b, &r)) k_panic("integer overflow", l); return r; } \
  static inline T k_sub_##N(T a, T b, KLoc l) { T r; if (__builtin_sub_overflow(a, b, &r)) k_panic("integer overflow", l); return r; } \
  static inline T k_mul_##N(T a, T b, KLoc l) { T r; if (__builtin_mul_overflow(a, b, &r)) k_panic("integer overflow", l); return r; } \
  static inline T k_div_##N(T a, T b, KLoc l) {                                                    \
    if (b == 0) k_panic("division by zero", l);                                                    \
    if (SIGNED && a == (T)(MIN) && b == (T)-1) k_panic("integer overflow", l);                     \
    return (T)(a / b);                                                                             \
  }                                                                                                \
  static inline T k_rem_##N(T a, T b, KLoc l) {                                                    \
    if (b == 0) k_panic("division by zero", l);                                                    \
    if (SIGNED && b == (T)-1) return 0;                                                            \
    return (T)(a % b);                                                                             \
  }                                                                                                \
  static inline T k_neg_##N(T a, KLoc l) { T r; if (__builtin_sub_overflow((T)0, a, &r)) k_panic("integer overflow", l); return r; } \
  static inline T k_shl_##N(T a, T b, KLoc l) {                                                    \
    if (b < 0 || (uint64_t)b >= sizeof(T) * 8) k_panic("shift amount out of range", l);            \
    return (T)((uint64_t)a << b);                                                                  \
  }                                                                                                \
  static inline T k_shr_##N(T a, T b, KLoc l) {                                                    \
    if (b < 0 || (uint64_t)b >= sizeof(T) * 8) k_panic("shift amount out of range", l);            \
    return (T)(a >> b);                                                                            \
  }                                                                                                \
  static inline T k_abs_##N(T a, KLoc l) { return a < 0 ? k_neg_##N(a, l) : a; }                   \
  static inline T k_pow_##N(T a, int64_t b, KLoc l) {                                                    \
    if (b < 0) k_panic("negative exponent", l);                                                    \
    T r = 1;                                                                                       \
    while (b > 0) {                                                                                \
      if (b & 1) r = k_mul_##N(r, a, l);                                                           \
      b >>= 1;                                                                                     \
      if (b > 0) a = k_mul_##N(a, a, l);                                                           \
    }                                                                                              \
    return r;                                                                                      \
  }

#if defined(__GNUC__)
#pragma GCC diagnostic push
#pragma GCC diagnostic ignored "-Wtype-limits"
#pragma GCC diagnostic ignored "-Wsign-compare"
#endif
K_INT_OPS(int8_t, i8, INT8_MIN, 1)
K_INT_OPS(int16_t, i16, INT16_MIN, 1)
K_INT_OPS(int32_t, i32, INT32_MIN, 1)
K_INT_OPS(int64_t, i64, INT64_MIN, 1)
K_INT_OPS(uint8_t, u8, 0, 0)
K_INT_OPS(uint16_t, u16, 0, 0)
K_INT_OPS(uint32_t, u32, 0, 0)
K_INT_OPS(uint64_t, u64, 0, 0)
#if defined(__GNUC__)
#pragma GCC diagnostic pop
#endif

/* narrowing / sign-changing conversion check */
static inline __int128 k_conv_chk(__int128 v, __int128 lo, __int128 hi, KLoc l) {
  if (v < lo || v > hi) k_panic("conversion out of range", l);
  return v;
}
/* float -> integer: the value must be finite and within [lo, hi] */
static inline double k_f2i_chk(double v, double lo, double hi, KLoc l) {
  if (!(v >= lo && v <= hi)) k_panic("conversion out of range", l);
  return v;
}

/* ------------------------------------------------------------------ boxes (recursive fields) */

/* Payload follows the header. A negative count marks a static, immutable
   payloadless variant shared by all occurrences of that leaf. */
typedef struct KBox {
  _Atomic int64_t rc;
} KBox;

KBox *k_box_new(const void *val, int64_t size); /* moves val in */
static inline void *k_box_get(KBox *b, KLoc l) {
  if (!b) k_panic("internal: empty box", l);
  return b + 1;
}
void *k_box_mut(KBox **b, const KType *t);
void k_box_drop(KBox *b, const KType *t);
void k_box_take(KBox **b, void *out, const KType *t); /* move out: steal if unique, else copy */
static inline KBox *k_box_copy(KBox *b) {
  if (b && atomic_load_explicit(&b->rc, memory_order_relaxed) >= 0) atomic_fetch_add_explicit(&b->rc, 1, memory_order_relaxed);
  return b;
}

/* ------------------------------------------------------------------ Vec and slices */

typedef struct KVecB {
  _Atomic int64_t rc;
  int64_t len;
  int64_t cap;
  int64_t pad_;
  uint8_t data[];
} KVecB;
typedef KVecB *KVec;

typedef struct KSlice {
  void *p;
  int64_t n;
} KSlice;

static inline int64_t k_vec_len(KVec v) { return v ? v->len : 0; }
static inline void *k_vec_at(KVec v, int64_t i, int64_t size, KLoc l) {
  k_idx(i, k_vec_len(v), l);
  return v->data + i * size;
}
static inline KVec k_vec_copy(KVec v) {
  if (v) atomic_fetch_add_explicit(&v->rc, 1, memory_order_relaxed);
  return v;
}
/* The slow paths take and return the Vec by value, so a Vec variable whose address is only
   taken by these inline helpers can stay in a register (element stores cannot alias it). */
KVec k_vec_unique_slow(KVec v, const KType *t);
/* make *v's buffer unique (copy-on-write); the common unique case stays inline */
static inline void k_vec_unique(KVec *v, const KType *t) {
  if (*v && atomic_load_explicit(&(*v)->rc, memory_order_acquire) != 1) *v = k_vec_unique_slow(*v, t);
}
static inline void *k_vec_at_mut(KVec *v, int64_t i, const KType *t, KLoc l) {
  k_idx(i, k_vec_len(*v), l);
  k_vec_unique(v, t);
  return (*v)->data + i * t->size;
}
KVec k_vec_new(int64_t cap, const KType *t);
void k_vec_push(KVec *v, const void *elem, const KType *t); /* moves elem in */
void k_vec_drop(KVec v, const KType *t);
bool k_vec_eq(KVec a, KVec b, const KType *t);
uint64_t k_vec_hash(KVec v, const KType *t);
void k_vec_show(KStr *out, KVec v, const KType *t);
KVec k_vec_take(KVec *v, const KType *t); /* unique buffer for consuming iteration */
static inline KSlice k_vec_as_slice(KVec v) { return (KSlice){v ? (void *)v->data : NULL, k_vec_len(v)}; }
KSlice k_vec_as_slice_mut(KVec *v, const KType *t);
KSlice k_vec_slice(KVec v, int64_t a, int64_t b, int64_t size, KLoc l);
KSlice k_vec_slice_mut(KVec *v, int64_t a, int64_t b, const KType *t, KLoc l);

static inline void *k_slice_at(KSlice s, int64_t i, int64_t size, KLoc l) {
  k_idx(i, s.n, l);
  return (uint8_t *)s.p + i * size;
}
KSlice k_slice_range(KSlice s, int64_t a, int64_t b, int64_t size, KLoc l);
KVec k_slice_to_vec(KSlice s, const KType *t);
bool k_slice_eq(KSlice a, KSlice b, const KType *t);
uint64_t k_slice_hash(KSlice s, const KType *t);
void k_slice_show(KStr *out, KSlice s, const KType *t);

/* ------------------------------------------------------------------ Map and Set */

typedef struct KMapB {
  _Atomic int64_t rc;
  int64_t len;  /* live entries */
  int64_t used; /* entries used, including removed ones */
  int64_t cap;  /* entry capacity */
  int64_t nidx; /* index slots, power of two */
  void *idx;    /* entry index + 1, 0 = empty; 32 or 64 bits */
  uint8_t *ent; /* entries: {uint64_t hash; K; V}, zero hash = removed */
} KMapB;
typedef KMapB *KMap;

static inline KMap k_map_copy(KMap m) {
  if (m) atomic_fetch_add_explicit(&m->rc, 1, memory_order_relaxed);
  return m;
}
static inline int64_t k_map_len(KMap m) { return m ? m->len : 0; }
void *k_map_find(KMap m, const void *k, const KType *K, const KType *V);
void *k_map_at(KMap m, const void *k, const KType *K, const KType *V, KLoc l);
void *k_map_at_mut(KMap *m, const void *k, const KType *K, const KType *V, KLoc l);
void *k_map_entry(KMap *m, const void *k, const KType *K, const KType *V);
#define K_ENT_HDR 8
static inline int64_t k_index_get(KMap m, int64_t s) {
  return m->nidx <= UINT32_MAX ? ((uint32_t *)m->idx)[s] : ((int64_t *)m->idx)[s];
}
/* Integer counters commonly update an existing entry. Keep allocation, growth,
   deleted slots and copy-on-write in the general insertion path. */
static inline int64_t *k_map_i64_entry(KMap *mp, int64_t key, const KType *t) {
  KMap m = *mp;
  if (m && atomic_load_explicit(&m->rc, memory_order_acquire) == 1) {
    int64_t mask = m->nidx - 1;
    int64_t slot = (int64_t)(k_hash_int((uint64_t)key) & (uint64_t)mask);
    for (int64_t i; (i = k_index_get(m, slot)) != 0; slot = (slot + 1) & mask) {
      uint8_t *entry = m->ent + (i - 1) * (K_ENT_HDR + 2 * sizeof(int64_t));
      int64_t *pair = (int64_t *)(entry + K_ENT_HDR);
      if (pair[0] == key && *(uint64_t *)entry) return &pair[1];
    }
  }
  return k_map_entry(mp, &key, t, t);
}

int64_t k_map_next(KMap m, int64_t i, const KType *K, const KType *V); /* next live entry >= i, or -1 */
void *k_map_key(KMap m, int64_t i, const KType *K, const KType *V);
void *k_map_val(KMap m, int64_t i, const KType *K, const KType *V);
void k_map_drop(KMap m, const KType *K, const KType *V);
bool k_map_eq(KMap a, KMap b, const KType *K, const KType *V);
uint64_t k_map_hash(KMap m, const KType *K, const KType *V);
void k_map_show(KStr *out, KMap m, const KType *K, const KType *V, bool set);

/* ------------------------------------------------------------------ concurrency */

typedef struct KLockB *KLock;
typedef struct KChanB *KChan;
typedef struct KTaskB *KTask;

void *k_lock_acquire(KLock l, KLoc loc);
void k_lock_release(KLock l);
KLock k_lock_copy(KLock l);
void k_lock_drop(KLock l, const KType *t);
KChan k_chan_copy(KChan c);
void k_chan_drop(KChan c, const KType *t);
KChan k_tx_copy(KChan c);
void k_tx_drop(KChan c, const KType *t);
KTask k_spawn(void (*fn)(void *arg, void *out), void *arg, const KType *r);
void k_task_drop(KTask t, const KType *r);

/* ------------------------------------------------------------------ resources */

typedef struct KConn { int64_t fd1; } KConn;         /* fd + 1; 0 = closed */
typedef struct KListener { int64_t fd1; } KListener;
typedef struct KDbB *KDb;
void k_conn_drop(KConn c);
void k_listener_drop(KListener l);
void k_db_drop(KDb d);

/* ------------------------------------------------------------------ runtime functions (std) */

void rt__out(int64_t fd, KStr s, KLoc l);
void k_print_str(int64_t fd, KStr s);
KStr rt__strerror(int64_t code, KLoc l);
static inline int64_t rt_Str_len(KStr self, KLoc l) {
  (void)l;
  return self.n;
}
int64_t rt__str_find(KStr s, KStr sub, KLoc l);
int64_t rt_Str_edit_distance(KStr a, KStr b, KLoc l);
int64_t rt_Str_count(KStr self, KStr sub, KLoc l);
bool rt_Str_starts_with(KStr self, KStr p, KLoc l);
bool rt_Str_ends_with(KStr self, KStr p, KLoc l);
KStr rt_Str_trim(KStr self, KLoc l);
KVec rt_Str_split(KStr self, KStr sep, KLoc l);
KVec rt_Str_lines(KStr self, KLoc l);
KVec rt_Str_words(KStr self, KLoc l);
/* The iterator returns a borrowed slice of self, valid while self is held. */
bool k_next_word(KStr self, int64_t *pos, KStr *part);
bool k_next_line(KStr self, int64_t *pos, KStr *part);
int64_t k_count_words(KStr self);
int64_t k_count_lines(KStr self);
KStr rt_Str_upper(KStr self, KLoc l);
KStr rt_Str_lower(KStr self, KLoc l);
KStr rt_Str_replace(KStr self, KStr from, KStr to, KLoc l);
KStr rt_Str_repeat(KStr self, int64_t n, KLoc l);
int64_t rt__str_int(KStr s, bool *ok, KLoc l);
double rt__str_float(KStr s, bool *ok, KLoc l);
KVec rt_Str_bytes(KStr self, KLoc l);
void k_str_append(KStr *s, const void *p, int64_t n);
/* append fast path: the buffer is ours, the string ends at its end and there is room */
static inline bool k_str_append_fast(KStr *s, const void *p, int64_t n) {
  if (!s->external && n <= K_SMALL - s->n) {
    if (n) memcpy(s->small + s->n, p, (size_t)n);
    s->n += n;
    return true;
  }
  KStrB *b = k_str_buf(s);
  if (b && b->len + n <= b->cap && s->external + s->n == b->data + b->len &&
      atomic_load_explicit(&b->rc, memory_order_acquire) == 1) {
    memcpy(b->data + b->len, p, (size_t)n);
    b->len += n;
    s->n += n;
    return true;
  }
  return false;
}
static inline void rt_Str_push(KStr *self, KStr s, KLoc l) {
  (void)l;
  if (!k_str_append_fast(self, k_str_data(&s), s.n)) k_str_append(self, k_str_data(&s), s.n);
}
static inline void rt_Str_push_byte(KStr *self, uint8_t b, KLoc l) {
  (void)l;
  if (!k_str_append_fast(self, &b, 1)) k_str_append(self, &b, 1);
}

KVec rt_Vec_fill(int64_t n, const void *x, const KType *T, KLoc l);
KVec k_vec_push_slow(KVec v, const void *elem, const KType *t);
/* push: the common case (unique buffer with spare capacity) stays inline */
static inline void rt_Vec_push(KVec *self, void *x, const KType *T, KLoc l) {
  (void)l;
  KVec v = *self;
  if (v && v->len < v->cap && atomic_load_explicit(&v->rc, memory_order_acquire) == 1) {
    memcpy(v->data + v->len * T->size, x, (size_t)T->size);
    v->len++;
  } else {
    *self = k_vec_push_slow(v, x, T);
  }
}
void rt_Vec_pop(void *out, KVec *self, const KType *T, KLoc l);
void rt_Vec_insert(KVec *self, int64_t i, void *x, const KType *T, KLoc l);
void rt_Vec_remove(void *out, KVec *self, int64_t i, const KType *T, KLoc l);
void rt_Vec_clear(KVec *self, const KType *T, KLoc l);
void rt_Vec_truncate(KVec *self, int64_t n, const KType *T, KLoc l);
void rt_Vec_extend(KVec *self, KVec other, const KType *T, KLoc l);
static inline int64_t rt_Slice_len(KSlice self, const KType *T, KLoc l) {
  (void)T;
  (void)l;
  return self.n;
}
void k_sort_i64(KSlice s);
void k_slice_swap_big(KSlice self, int64_t i, int64_t j, const KType *T);
static inline void rt_Slice_swap(KSlice self, int64_t i, int64_t j, const KType *T, KLoc l) {
  k_idx(i, self.n, l);
  k_idx(j, self.n, l);
  if (i == j) return;
  if (T->size <= 64) {
    uint8_t tmp[64];
    uint8_t *a = (uint8_t *)self.p + i * T->size, *b = (uint8_t *)self.p + j * T->size;
    memcpy(tmp, a, (size_t)T->size);
    memcpy(a, b, (size_t)T->size);
    memcpy(b, tmp, (size_t)T->size);
  } else {
    k_slice_swap_big(self, i, j, T);
  }
}
KStr rt__utf8(KSlice b, bool *ok, KLoc l);

KMap rt_Map_new(const KType *K, const KType *V, KLoc l);
static inline int64_t rt_Map_len(KMap self, const KType *K, const KType *V, KLoc l) {
  (void)K; (void)V; (void)l;
  return k_map_len(self);
}
bool rt_Map_contains(KMap self, const void *k, const KType *K, const KType *V, KLoc l);
void rt_Map_remove(void *out, KMap *self, const void *k, const KType *K, const KType *V, KLoc l);
KVec rt_Map_keys(KMap self, const KType *K, const KType *V, KLoc l);
KVec rt_Map_values(KMap self, const KType *K, const KType *V, KLoc l);
void rt_Map_clear(KMap *self, const KType *K, const KType *V, KLoc l);
KMap rt_Set_new(const KType *T, KLoc l);
static inline int64_t rt_Set_len(KMap self, const KType *T, KLoc l) {
  (void)T; (void)l;
  return k_map_len(self);
}
bool rt_Set_insert(KMap *self, void *x, const KType *T, KLoc l);
bool rt_Set_contains(KMap self, const void *x, const KType *T, KLoc l);
bool rt_Set_remove(KMap *self, const void *x, const KType *T, KLoc l);
KVec rt_Set_items(KMap self, const KType *T, KLoc l);

KLock rt_Lock_new(void *v, const KType *T, KLoc l);
KChan rt_Tx_new(int64_t cap, const KType *T, KLoc l);
KChan rt_Tx_receiver(KChan self, const KType *T, KLoc l);
void rt_Chan_recv(void *out, KChan self, const KType *T, KLoc l);
bool rt_Tx_send(KChan self, void *v, const KType *T, KLoc l);
void rt_Tx_close(KChan self, const KType *T, KLoc l);
void rt_Task_join(void *out, KTask self, const KType *T, KLoc l);

KStr rt_io__read_line(bool *ok, KLoc l);
KStr rt_io_read_all(KLoc l);
void rt_io_write(KStr s, KLoc l);
void rt_io_flush(KLoc l);
void k_before_block(void); /* flushes stdout before a potentially blocking call */
KVec rt_os_args(KLoc l);
KStr rt_os__env(KStr k, bool *ok, KLoc l);
_Noreturn void rt_os_exit(int64_t code, KLoc l);
KStr rt_fs__read(KStr path, int64_t *err, KLoc l);
void rt_fs__write(KStr path, KStr data, bool append, int64_t *err, KLoc l);
KVec rt_fs__read_bytes(KStr path, int64_t *err, KLoc l);
void rt_fs__write_bytes(KStr path, KSlice data, int64_t *err, KLoc l);
void rt_fs__remove(KStr path, int64_t *err, KLoc l);
KVec rt_fs__list(KStr dir, int64_t *err, KLoc l);
bool rt_fs_exists(KStr path, KLoc l);
int64_t rt_time_now(KLoc l);
int64_t rt_time_mono(KLoc l);
void rt_time_sleep(int64_t ms, KLoc l);
KStr rt_fmt_fixed(double x, int64_t digits, KLoc l);
KStr rt_fmt_base64(KStr s, KLoc l);
KStr rt_fmt_pad(KStr s, int64_t width, KLoc l);
KStr rt_fmt_lpad(KStr s, int64_t width, KLoc l);
KStr rt_fmt_zpad(KStr s, int64_t width, KLoc l);
KStr rt_fmt_hex(int64_t n, KLoc l);
double rt_math_sqrt(double x, KLoc l);
double rt_math_floor(double x, KLoc l);
double rt_math_ceil(double x, KLoc l);
double rt_math_round(double x, KLoc l);
double rt_math_pow(double x, double y, KLoc l);
double rt_math_ln(double x, KLoc l);
double rt_math_exp(double x, KLoc l);
double rt_math_sin(double x, KLoc l);
double rt_math_cos(double x, KLoc l);
double rt_math_tan(double x, KLoc l);
double rt_math_asin(double x, KLoc l);
double rt_math_acos(double x, KLoc l);
double rt_math_atan(double x, KLoc l);
double rt_math_log2(double x, KLoc l);
double rt_math_log10(double x, KLoc l);
double rt_math_atan2(double y, double x, KLoc l);

KListener rt_tcp__listen(int64_t port, int64_t *err, KLoc l);
KListener rt_tcp__listen_local(int64_t port, int64_t *err, KLoc l);
KListener rt_tcp__listen_opts(int64_t port, int64_t local, int64_t backlog, int64_t *err, KLoc l);
KConn rt_tcp__connect(KStr host, int64_t port, int64_t *err, KLoc l);
KConn rt_Listener__accept(KListener *self, int64_t *err, KLoc l);
KStr rt_Conn__read(KConn *self, int64_t max, int64_t *err, KLoc l);
void rt_Conn__write(KConn *self, KStr data, int64_t *err, KLoc l);
void rt_Conn__set_timeout(KConn *self, int64_t read_ms, int64_t write_ms, int64_t *err, KLoc l);

KDb rt_db__open(KStr path, KStr *err, KLoc l);
bool rt_Db__prepare(KDb *self, KStr sql, KStr *err, KLoc l);
void rt_Db__bind_null(KDb *self, int64_t i, KLoc l);
void rt_Db__bind_int(KDb *self, int64_t i, int64_t v, KLoc l);
void rt_Db__bind_real(KDb *self, int64_t i, double v, KLoc l);
void rt_Db__bind_text(KDb *self, int64_t i, KStr v, KLoc l);
int64_t rt_Db__step(KDb *self, KStr *err, KLoc l);
int64_t rt_Db__ncols(KDb self, KLoc l);
KStr rt_Db__col_name(KDb self, int64_t i, KLoc l);
int64_t rt_Db__col_type(KDb self, int64_t i, KLoc l);
int64_t rt_Db__col_int(KDb self, int64_t i, KLoc l);
double rt_Db__col_real(KDb self, int64_t i, KLoc l);
KStr rt_Db__col_text(KDb self, int64_t i, KLoc l);
void rt_Db__finish(KDb *self, KLoc l);
int64_t rt_Db__changes(KDb self, KLoc l);
int64_t rt_Db_last_id(KDb self, KLoc l);

/* ------------------------------------------------------------------ state text */
/* What `to_state` writes and `restored` reads: JSON, produced and consumed by generated code. */
typedef struct { const uint8_t *p, *end; int depth; } KState;
bool k_st_peek(KState *s, char c); /* is `c` next? */
bool k_st_eat(KState *s, char c);  /* consume `c` if it is next */
bool k_st_skip(KState *s);         /* pass over one value */
bool k_st_str(KState *s, KStr *out);
bool k_st_word(KState *s, const char *word);
bool k_st_i64(KState *s, int64_t *out);
bool k_st_u64(KState *s, uint64_t *out);
bool k_st_f64(KState *s, double *out);
void k_st_put_str(KStr *o, KStr v);
void k_st_put_f64(KStr *o, double v);

/* test harness */
int k_run_tests(int n, const char **names, void (**fns)(void), int argc, char **argv);

#endif
