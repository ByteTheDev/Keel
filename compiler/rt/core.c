/* Keel runtime: core (panics, strings, Vec, Map/Set, boxes, concurrency, io, fs, os, time,
 * fmt, math, test harness). */
#define _GNU_SOURCE
#include "keel.h"

#include <dirent.h>
#include <errno.h>
#include <math.h>
#include <pthread.h>
#include <stdarg.h>
#include <stdio.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <time.h>
#include <unistd.h>
#ifdef _WIN32
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <shellapi.h>
#include <fcntl.h>
#include <io.h>
#include <direct.h>
#include <process.h>
#include <wchar.h>
#else
#include <sys/wait.h>
#endif

const KType k_type_unit0 = {0, 1, NULL, NULL, NULL, NULL, NULL, NULL, "()"};

static int k_argc;
static char **k_argv;
static bool k_tty_out;

/* ------------------------------------------------------------------ panics and memory */

static void k_panic_write(const char *msg, int64_t n, KLoc loc) {
  fflush(stdout);
  fputs("panic: ", stderr);
  fwrite(msg, 1, (size_t)n, stderr);
  if (loc && *loc) {
    fputs(" at ", stderr);
    fputs(loc, stderr);
  }
  fputc('\n', stderr);
  fflush(stderr);
  _exit(101);
}

_Noreturn void k_panic(const char *msg, KLoc loc) { k_panic_write(msg, (int64_t)strlen(msg), loc); for (;;) {} }

_Noreturn void k_panicf(KLoc loc, const char *fmt, ...) {
  char buf[512];
  va_list ap;
  va_start(ap, fmt);
  vsnprintf(buf, sizeof buf, fmt, ap);
  va_end(ap);
  k_panic(buf, loc);
}

_Noreturn void rt_panic(KStr msg, KLoc loc) { k_panic_write((const char *)msg.p, msg.n, loc); for (;;) {} }

void *k_alloc(int64_t n) {
  void *p = malloc(n > 0 ? (size_t)n : 1);
  if (!p) k_panic("out of memory", "");
  return p;
}

void *k_realloc(void *p, int64_t n) {
  p = realloc(p, n > 0 ? (size_t)n : 1);
  if (!p) k_panic("out of memory", "");
  return p;
}

#ifdef _WIN32
static wchar_t *k_wide(const char *s) {
  int n = MultiByteToWideChar(CP_UTF8, 0, s, -1, NULL, 0);
  wchar_t *w = k_alloc((int64_t)(n + 1) * (int64_t)sizeof(wchar_t));
  w[0] = 0;
  MultiByteToWideChar(CP_UTF8, 0, s, -1, w, n);
  return w;
}
static char *k_narrow(const wchar_t *w) {
  int n = WideCharToMultiByte(CP_UTF8, 0, w, -1, NULL, 0, NULL, NULL);
  char *s = k_alloc(n + 1);
  s[0] = 0;
  WideCharToMultiByte(CP_UTF8, 0, w, -1, s, n, NULL, NULL);
  return s;
}
#endif

void k_init(int argc, char **argv) {
#ifdef _WIN32
  /* Strings are UTF-8 and streams are bytes, as on every other platform. */
  _setmode(0, _O_BINARY);
  _setmode(1, _O_BINARY);
  _setmode(2, _O_BINARY);
  SetConsoleOutputCP(CP_UTF8);
  SetConsoleCP(CP_UTF8);
  int wargc = 0;
  wchar_t **wargv = CommandLineToArgvW(GetCommandLineW(), &wargc);
  if (wargv) {
    argc = wargc;
    argv = k_alloc((int64_t)(wargc + 1) * (int64_t)sizeof(char *));
    for (int i = 0; i < wargc; i++) argv[i] = k_narrow(wargv[i]);
    argv[wargc] = NULL;
    LocalFree(wargv);
  }
#endif
  k_argc = argc;
  k_argv = argv;
  k_tty_out = isatty(1);
  /* stdout is line-buffered on a terminal and block-buffered otherwise (pipes, files), so
     output-heavy programs do not pay a write(2) per line. It is flushed at exit, before a
     panic message, before any stderr write, and by io.flush(). */
  setvbuf(stdout, NULL, k_tty_out ? _IOLBF : _IOFBF, 1 << 16);
}

int k_finish(int code) {
  fflush(stdout);
  fflush(stderr);
  return code;
}

static inline void k_drop_elem(const KType *t, void *p) {
  if (t->drop) t->drop(p);
}
static inline void k_copy_elem(const KType *t, void *dst, const void *src) {
  if (t->copy) t->copy(dst, src);
  else memcpy(dst, src, (size_t)t->size);
}

#ifdef _WIN32
/* the Windows C library has no memmem */
static void *memmem(const void *h, size_t hn, const void *n, size_t nn) {
  const uint8_t *p = h, *q = n;
  if (nn == 0) return (void *)p;
  while (hn >= nn) {
    const uint8_t *c = memchr(p, q[0], hn - nn + 1);
    if (!c) return NULL;
    if (memcmp(c, q, nn) == 0) return (void *)c;
    hn -= (size_t)(c + 1 - p);
    p = c + 1;
  }
  return NULL;
}
#endif

/* ------------------------------------------------------------------ strings */

KStr k_str_with_cap(int64_t cap) {
  if (cap < 16) cap = 16;
  KStrB *b = k_alloc((int64_t)sizeof(KStrB) + cap);
  atomic_init(&b->rc, 1);
  b->len = 0;
  b->cap = cap;
  return (KStr){b, b->data, 0};
}

static KStr k_str_from(const void *p, int64_t n) {
  if (n == 0) return (KStr){0};
  KStr s = k_str_with_cap(n);
  memcpy(s.b->data, p, (size_t)n);
  s.b->len = n;
  s.n = n;
  return s;
}

KStr k_str_from_c(const char *c) { return k_str_from(c, (int64_t)strlen(c)); }
KStr k_str_from_c0(const char *c) { return c ? k_str_from_c(c) : (KStr){0}; }

bool k_str_eq(KStr a, KStr b) { return a.n == b.n && (a.p == b.p || a.n == 0 || memcmp(a.p, b.p, (size_t)a.n) == 0); }

bool k_str_eq_lit(KStr s, const char *lit, int64_t n) { return s.n == n && (n == 0 || memcmp(s.p, lit, (size_t)n) == 0); }

int k_str_cmp(KStr a, KStr b) {
  int64_t n = a.n < b.n ? a.n : b.n;
  int c = n ? memcmp(a.p, b.p, (size_t)n) : 0;
  if (c) return c < 0 ? -1 : 1;
  return a.n < b.n ? -1 : a.n > b.n ? 1 : 0;
}

uint64_t k_str_hash(KStr s) {
  uint64_t h = 0xcbf29ce484222325ULL;
  for (int64_t i = 0; i < s.n; i++) {
    h ^= s.p[i];
    h *= 0x100000001b3ULL;
  }
  return k_hash_u64(h);
}

void k_str_append(KStr *s, const void *p, int64_t n) {
  if (n == 0) return;
  KStrB *b = s->b;
  /* append in place when the buffer is ours and the string ends at its end */
  if (b && atomic_load_explicit(&b->rc, memory_order_acquire) == 1 && s->p + s->n == b->data + b->len) {
    if (b->len + n > b->cap) {
      int64_t off = s->p - b->data;
      int64_t cap = b->cap * 2;
      if (cap < b->len + n) cap = b->len + n;
      b = k_realloc(b, (int64_t)sizeof(KStrB) + cap);
      b->cap = cap;
      s->b = b;
      s->p = b->data + off;
    }
    memcpy(b->data + b->len, p, (size_t)n);
    b->len += n;
    s->n += n;
    return;
  }
  int64_t cap = (s->n + n) * 2;
  KStr t = k_str_with_cap(cap);
  if (s->n) memcpy(t.b->data, s->p, (size_t)s->n);
  memcpy(t.b->data + s->n, p, (size_t)n);
  t.b->len = s->n + n;
  t.n = s->n + n;
  k_str_drop(*s);
  *s = t;
}

KStr k_str_concat(KStr a, KStr b) {
  if (a.n + b.n == 0) return (KStr){0};
  KStr t = k_str_with_cap(a.n + b.n);
  if (a.n) memcpy(t.b->data, a.p, (size_t)a.n);
  if (b.n) memcpy(t.b->data + a.n, b.p, (size_t)b.n);
  t.b->len = t.n = a.n + b.n;
  return t;
}

KStr k_str_slice(KStr s, int64_t a, int64_t b, KLoc loc) {
  if (a < 0 || b < a || b > s.n) k_panicf(loc, "range %lld..%lld out of range for Str of length %lld", (long long)a, (long long)b, (long long)s.n);
  KStr r = {s.b, s.p + a, b - a};
  return k_str_copy(r);
}

char *k_cstr(KStr s) {
  char *c = k_alloc(s.n + 1);
  if (s.n) memcpy(c, s.p, (size_t)s.n);
  c[s.n] = 0;
  return c;
}

void k_show_lit(KStr *out, const char *s) { k_str_append(out, s, (int64_t)strlen(s)); }

void k_show_i64(KStr *out, int64_t v) {
  char buf[32];
  int n = snprintf(buf, sizeof buf, "%lld", (long long)v);
  k_str_append(out, buf, n);
}

void k_show_u64(KStr *out, uint64_t v) {
  char buf[32];
  int n = snprintf(buf, sizeof buf, "%llu", (unsigned long long)v);
  k_str_append(out, buf, n);
}

static int k_fmt_double(char *buf, size_t cap, double v) {
  if (isnan(v)) return snprintf(buf, cap, "nan");
  if (isinf(v)) return snprintf(buf, cap, v < 0 ? "-inf" : "inf");
  int n = 0;
  for (int prec = 1; prec <= 17; prec++) {
    n = snprintf(buf, cap, "%.*g", prec, v);
    if (strtod(buf, NULL) == v) break;
  }
  bool plain = true;
  for (int i = 0; i < n; i++)
    if (buf[i] == '.' || buf[i] == 'e' || buf[i] == 'n' || buf[i] == 'i') plain = false;
  if (plain && n + 2 < (int)cap) {
    buf[n++] = '.';
    buf[n++] = '0';
    buf[n] = 0;
  }
  return n;
}

void k_show_f64(KStr *out, double v) {
  char buf[64];
  int n = k_fmt_double(buf, sizeof buf, v);
  k_str_append(out, buf, n);
}

void k_show_bool(KStr *out, bool v) { k_show_lit(out, v ? "true" : "false"); }

void k_show_str(KStr *out, KStr s, bool top) {
  if (top) {
    k_str_append(out, s.p, s.n);
    return;
  }
  k_str_append(out, "\"", 1);
  int64_t start = 0;
  for (int64_t i = 0; i < s.n; i++) {
    uint8_t c = s.p[i];
    const char *esc = NULL;
    char hex[8];
    switch (c) {
    case '"': esc = "\\\""; break;
    case '\\': esc = "\\\\"; break;
    case '\n': esc = "\\n"; break;
    case '\t': esc = "\\t"; break;
    case '\r': esc = "\\r"; break;
    default:
      if (c < 0x20 || c == 0x7f) {
        snprintf(hex, sizeof hex, "\\x%02x", c);
        esc = hex;
      }
    }
    if (esc) {
      k_str_append(out, s.p + start, i - start);
      k_show_lit(out, esc);
      start = i + 1;
    }
  }
  k_str_append(out, s.p + start, s.n - start);
  k_str_append(out, "\"", 1);
}

/* ------------------------------------------------------------------ boxes */

KBox *k_box_new(const void *val, int64_t size) {
  KBox *b = k_alloc((int64_t)sizeof(KBox) + size);
  atomic_init(&b->rc, 1);
  memcpy(b->data, val, (size_t)size);
  return b;
}

void *k_box_mut(KBox **bp, const KType *t) {
  KBox *b = *bp;
  if (!b) {
    b = k_alloc((int64_t)sizeof(KBox) + t->size);
    atomic_init(&b->rc, 1);
    memset(b->data, 0, (size_t)t->size);
    *bp = b;
    return b->data;
  }
  if (atomic_load_explicit(&b->rc, memory_order_acquire) == 1) return b->data;
  KBox *n = k_alloc((int64_t)sizeof(KBox) + t->size);
  atomic_init(&n->rc, 1);
  k_copy_elem(t, n->data, b->data);
  k_box_drop(b, t);
  *bp = n;
  return n->data;
}

void k_box_take(KBox **bp, void *out, const KType *t) {
  KBox *b = *bp;
  *bp = NULL;
  if (!b) {
    memset(out, 0, (size_t)t->size);
    return;
  }
  if (atomic_load_explicit(&b->rc, memory_order_acquire) == 1) {
    memcpy(out, b->data, (size_t)t->size);
    free(b);
    return;
  }
  k_copy_elem(t, out, b->data);
  k_box_drop(b, t);
}

void k_box_drop(KBox *b, const KType *t) {
  if (b && k_rc_release(&b->rc)) {
    k_drop_elem(t, b->data);
    free(b);
  }
}

/* ------------------------------------------------------------------ Vec */

static KVec k_vec_alloc(int64_t cap, int64_t size) {
  if (cap < 4) cap = 4;
  KVec v = k_alloc((int64_t)sizeof(KVecB) + cap * (size ? size : 1));
  atomic_init(&v->rc, 1);
  v->len = 0;
  v->cap = cap;
  return v;
}

KVec k_vec_new(int64_t cap, const KType *t) { return k_vec_alloc(cap, t->size); }

KVec k_vec_unique_slow(KVec v, const KType *t) {
  KVec n = k_vec_alloc(v->len, t->size);
  for (int64_t i = 0; i < v->len; i++) k_copy_elem(t, n->data + i * t->size, v->data + i * t->size);
  n->len = v->len;
  k_vec_drop(v, t);
  return n;
}


static void k_vec_reserve(KVec *vp, int64_t extra, const KType *t) {
  if (!*vp) {
    *vp = k_vec_alloc(extra, t->size);
    return;
  }
  k_vec_unique(vp, t);
  KVec v = *vp;
  if (v->len + extra > v->cap) {
    int64_t cap = v->cap * 2;
    if (cap < v->len + extra) cap = v->len + extra;
    v = k_realloc(v, (int64_t)sizeof(KVecB) + cap * (t->size ? t->size : 1));
    v->cap = cap;
    *vp = v;
  }
}

void k_vec_push(KVec *vp, const void *elem, const KType *t) {
  k_vec_reserve(vp, 1, t);
  KVec v = *vp;
  memcpy(v->data + v->len * t->size, elem, (size_t)t->size);
  v->len++;
}

void k_vec_drop(KVec v, const KType *t) {
  if (v && k_rc_release(&v->rc)) {
    if (t->drop)
      for (int64_t i = 0; i < v->len; i++) t->drop(v->data + i * t->size);
    free(v);
  }
}

bool k_vec_eq(KVec a, KVec b, const KType *t) { return k_slice_eq(k_vec_as_slice(a), k_vec_as_slice(b), t); }
uint64_t k_vec_hash(KVec v, const KType *t) { return k_slice_hash(k_vec_as_slice(v), t); }
void k_vec_show(KStr *out, KVec v, const KType *t) { k_slice_show(out, k_vec_as_slice(v), t); }

KVec k_vec_take(KVec *vp, const KType *t) {
  k_vec_unique(vp, t);
  KVec v = *vp;
  *vp = NULL;
  return v;
}

KSlice k_vec_as_slice_mut(KVec *v, const KType *t) {
  k_vec_unique(v, t);
  return k_vec_as_slice(*v);
}

KSlice k_vec_slice(KVec v, int64_t a, int64_t b, int64_t size, KLoc l) { return k_slice_range(k_vec_as_slice(v), a, b, size, l); }

KSlice k_vec_slice_mut(KVec *v, int64_t a, int64_t b, const KType *t, KLoc l) {
  int64_t n = k_vec_len(*v);
  if (a < 0 || b < a || b > n) k_panicf(l, "range %lld..%lld out of range for length %lld", (long long)a, (long long)b, (long long)n);
  k_vec_unique(v, t);
  return k_slice_range(k_vec_as_slice(*v), a, b, t->size, l);
}

KSlice k_slice_range(KSlice s, int64_t a, int64_t b, int64_t size, KLoc l) {
  if (a < 0 || b < a || b > s.n) k_panicf(l, "range %lld..%lld out of range for length %lld", (long long)a, (long long)b, (long long)s.n);
  return (KSlice){(uint8_t *)s.p + a * size, b - a};
}

KVec k_slice_to_vec(KSlice s, const KType *t) {
  if (s.n == 0) return NULL;
  KVec v = k_vec_alloc(s.n, t->size);
  for (int64_t i = 0; i < s.n; i++) k_copy_elem(t, v->data + i * t->size, (uint8_t *)s.p + i * t->size);
  v->len = s.n;
  return v;
}

bool k_slice_eq(KSlice a, KSlice b, const KType *t) {
  if (a.n != b.n) return false;
  for (int64_t i = 0; i < a.n; i++)
    if (!t->eq((uint8_t *)a.p + i * t->size, (uint8_t *)b.p + i * t->size)) return false;
  return true;
}

uint64_t k_slice_hash(KSlice s, const KType *t) {
  uint64_t h = k_hash_u64((uint64_t)s.n);
  for (int64_t i = 0; i < s.n; i++) h = k_hash_mix(h, t->hash((uint8_t *)s.p + i * t->size));
  return h;
}

void k_slice_show(KStr *out, KSlice s, const KType *t) {
  k_str_append(out, "[", 1);
  for (int64_t i = 0; i < s.n; i++) {
    if (i) k_str_append(out, ", ", 2);
    t->show(out, (uint8_t *)s.p + i * t->size, false);
  }
  k_str_append(out, "]", 1);
}

KVec k_vec_push_slow(KVec v, const void *elem, const KType *t) {
  k_vec_push(&v, elem, t);
  return v;
}

void rt_Vec_pop(void *out, KVec *self, const KType *T, KLoc l) {
  (void)l;
  int64_t off = T->align > 1 ? T->align : 1;
  memset(out, 0, (size_t)(off + T->size));
  if (k_vec_len(*self) == 0) return;
  k_vec_unique(self, T);
  KVec v = *self;
  v->len--;
  *(bool *)out = true;
  memcpy((uint8_t *)out + off, v->data + v->len * T->size, (size_t)T->size);
}

void rt_Vec_insert(KVec *self, int64_t i, void *x, const KType *T, KLoc l) {
  int64_t n = k_vec_len(*self);
  if (i < 0 || i > n) k_panicf(l, "insert index %lld out of range for length %lld", (long long)i, (long long)n);
  k_vec_reserve(self, 1, T);
  KVec v = *self;
  memmove(v->data + (i + 1) * T->size, v->data + i * T->size, (size_t)((n - i) * T->size));
  memcpy(v->data + i * T->size, x, (size_t)T->size);
  v->len++;
}

void rt_Vec_remove(void *out, KVec *self, int64_t i, const KType *T, KLoc l) {
  int64_t n = k_vec_len(*self);
  k_idx(i, n, l);
  k_vec_unique(self, T);
  KVec v = *self;
  memcpy(out, v->data + i * T->size, (size_t)T->size);
  memmove(v->data + i * T->size, v->data + (i + 1) * T->size, (size_t)((n - i - 1) * T->size));
  v->len--;
}

void rt_Vec_clear(KVec *self, const KType *T, KLoc l) { rt_Vec_truncate(self, 0, T, l); }

void rt_Vec_truncate(KVec *self, int64_t n, const KType *T, KLoc l) {
  (void)l;
  if (n < 0) n = 0;
  if (n >= k_vec_len(*self)) return;
  if (atomic_load_explicit(&(*self)->rc, memory_order_acquire) != 1) {
    KVec old = *self;
    KVec v = k_vec_alloc(n, T->size);
    for (int64_t i = 0; i < n; i++) k_copy_elem(T, v->data + i * T->size, old->data + i * T->size);
    v->len = n;
    k_vec_drop(old, T);
    *self = v;
    return;
  }
  KVec v = *self;
  if (T->drop)
    for (int64_t i = n; i < v->len; i++) T->drop(v->data + i * T->size);
  v->len = n;
}

void rt_Vec_extend(KVec *self, KVec other, const KType *T, KLoc l) {
  (void)l;
  int64_t n = k_vec_len(other);
  if (n == 0) {
    k_vec_drop(other, T);
    return;
  }
  k_vec_reserve(self, n, T);
  KVec v = *self;
  if (atomic_load_explicit(&other->rc, memory_order_acquire) == 1) {
    memcpy(v->data + v->len * T->size, other->data, (size_t)(n * T->size));
    free(other);
  } else {
    for (int64_t i = 0; i < n; i++) k_copy_elem(T, v->data + (v->len + i) * T->size, other->data + i * T->size);
    k_vec_drop(other, T);
  }
  v->len += n;
}

int64_t rt_Slice_len(KSlice self, const KType *T, KLoc l) {
  (void)T;
  (void)l;
  return self.n;
}

void k_slice_swap_big(KSlice self, int64_t i, int64_t j, const KType *T) {
  uint8_t tmp[256];
  uint8_t *a = (uint8_t *)self.p + i * T->size, *b = (uint8_t *)self.p + j * T->size;
  int64_t left = T->size;
  while (left > 0) {
    int64_t k = left < 256 ? left : 256;
    memcpy(tmp, a, (size_t)k);
    memcpy(a, b, (size_t)k);
    memcpy(b, tmp, (size_t)k);
    a += k;
    b += k;
    left -= k;
  }
}

/* ------------------------------------------------------------------ Map / Set */

#define K_ENT_HDR 16
static inline int64_t k_al(int64_t x, int64_t a) { return a > 1 ? (x + a - 1) / a * a : x; }
static inline int64_t k_koff(void) { return K_ENT_HDR; }
static inline int64_t k_voff(const KType *K, const KType *V) { return k_al(K_ENT_HDR + K->size, V->align); }
static inline int64_t k_esz(const KType *K, const KType *V) { return k_al(k_voff(K, V) + V->size, 8); }
static inline uint8_t *k_ent(KMap m, int64_t i, const KType *K, const KType *V) { return m->ent + i * k_esz(K, V); }

static KMap k_map_alloc(int64_t cap, const KType *K, const KType *V) {
  KMap m = k_alloc((int64_t)sizeof(KMapB));
  atomic_init(&m->rc, 1);
  if (cap < 4) cap = 4;
  m->len = m->used = 0;
  m->cap = cap;
  int64_t nidx = 8;
  while (nidx < cap * 2) nidx *= 2;
  m->nidx = nidx;
  m->idx = calloc((size_t)nidx, sizeof(int64_t));
  m->ent = k_alloc(cap * k_esz(K, V));
  if (!m->idx) k_panic("out of memory", "");
  return m;
}

static void k_map_reindex(KMap m, int64_t nidx, const KType *K, const KType *V) {
  free(m->idx);
  m->nidx = nidx;
  m->idx = calloc((size_t)nidx, sizeof(int64_t));
  if (!m->idx) k_panic("out of memory", "");
  for (int64_t i = 0; i < m->used; i++) {
    uint8_t *e = k_ent(m, i, K, V);
    if (!*(uint64_t *)(e + 8)) continue;
    uint64_t h = *(uint64_t *)e;
    int64_t s = (int64_t)(h & (uint64_t)(nidx - 1));
    while (m->idx[s]) s = (s + 1) & (nidx - 1);
    m->idx[s] = i + 1;
  }
}

static void k_map_compact(KMap m, const KType *K, const KType *V) {
  int64_t esz = k_esz(K, V), j = 0;
  for (int64_t i = 0; i < m->used; i++) {
    uint8_t *e = m->ent + i * esz;
    if (!*(uint64_t *)(e + 8)) continue;
    if (i != j) memcpy(m->ent + j * esz, e, (size_t)esz);
    j++;
  }
  m->used = j;
}

static int64_t k_map_slot(KMap m, const void *k, uint64_t h, const KType *K, const KType *V) {
  if (!m) return -1;
  int64_t s = (int64_t)(h & (uint64_t)(m->nidx - 1));
  for (;;) {
    int64_t e = m->idx[s];
    if (!e) return -1;
    uint8_t *p = k_ent(m, e - 1, K, V);
    if (*(uint64_t *)(p + 8) && *(uint64_t *)p == h && K->eq(p + k_koff(), k)) return e - 1;
    s = (s + 1) & (m->nidx - 1);
  }
}

void *k_map_find(KMap m, const void *k, const KType *K, const KType *V) {
  if (!m || m->len == 0) return NULL;
  int64_t i = k_map_slot(m, k, K->hash(k), K, V);
  return i < 0 ? NULL : k_ent(m, i, K, V) + k_voff(K, V);
}

void *k_map_at(KMap m, const void *k, const KType *K, const KType *V, KLoc l) {
  void *v = k_map_find(m, k, K, V);
  if (!v) {
    KStr s = {0};
    k_show_lit(&s, "key not found: ");
    K->show(&s, k, false);
    rt_panic(s, l);
  }
  return v;
}

static void k_map_unique(KMap *mp, const KType *K, const KType *V) {
  KMap m = *mp;
  if (!m || atomic_load_explicit(&m->rc, memory_order_acquire) == 1) return;
  KMap n = k_map_alloc(m->len, K, V);
  int64_t esz = k_esz(K, V), voff = k_voff(K, V);
  for (int64_t i = 0; i < m->used; i++) {
    uint8_t *e = m->ent + i * esz;
    if (!*(uint64_t *)(e + 8)) continue;
    uint8_t *d = n->ent + n->used * esz;
    memcpy(d, e, K_ENT_HDR);
    k_copy_elem(K, d + k_koff(), e + k_koff());
    k_copy_elem(V, d + voff, e + voff);
    n->used++;
  }
  n->len = n->used;
  k_map_reindex(n, n->nidx, K, V);
  k_map_drop(m, K, V);
  *mp = n;
}

void *k_map_at_mut(KMap *m, const void *k, const KType *K, const KType *V, KLoc l) {
  k_map_at(*m, k, K, V, l);
  k_map_unique(m, K, V);
  return k_map_find(*m, k, K, V);
}

void *k_map_entry(KMap *mp, const void *k, const KType *K, const KType *V) {
  uint64_t h = K->hash(k);
  if (*mp) {
    k_map_unique(mp, K, V);
    int64_t i = k_map_slot(*mp, k, h, K, V);
    if (i >= 0) return k_ent(*mp, i, K, V) + k_voff(K, V);
  } else {
    *mp = k_map_alloc(4, K, V);
  }
  KMap m = *mp;
  if (m->used == m->cap) {
    if (m->len < m->used / 2) {
      k_map_compact(m, K, V);
    } else {
      m->cap *= 2;
      m->ent = k_realloc(m->ent, m->cap * k_esz(K, V));
    }
    int64_t nidx = m->nidx;
    while (nidx < m->cap * 2) nidx *= 2;
    k_map_reindex(m, nidx, K, V);
  }
  int64_t i = m->used++;
  uint8_t *e = k_ent(m, i, K, V);
  *(uint64_t *)e = h;
  *(uint64_t *)(e + 8) = 1;
  k_copy_elem(K, e + k_koff(), k);
  memset(e + k_voff(K, V), 0, (size_t)V->size);
  int64_t s = (int64_t)(h & (uint64_t)(m->nidx - 1));
  while (m->idx[s]) s = (s + 1) & (m->nidx - 1);
  m->idx[s] = i + 1;
  m->len++;
  return e + k_voff(K, V);
}

int64_t k_map_next(KMap m, int64_t i, const KType *K, const KType *V) {
  if (!m) return -1;
  for (; i < m->used; i++)
    if (*(uint64_t *)(k_ent(m, i, K, V) + 8)) return i;
  return -1;
}

void *k_map_key(KMap m, int64_t i, const KType *K, const KType *V) { return k_ent(m, i, K, V) + k_koff(); }
void *k_map_val(KMap m, int64_t i, const KType *K, const KType *V) { return k_ent(m, i, K, V) + k_voff(K, V); }

void k_map_drop(KMap m, const KType *K, const KType *V) {
  if (!m || !k_rc_release(&m->rc)) return;
  int64_t esz = k_esz(K, V), voff = k_voff(K, V);
  for (int64_t i = 0; i < m->used; i++) {
    uint8_t *e = m->ent + i * esz;
    if (!*(uint64_t *)(e + 8)) continue;
    k_drop_elem(K, e + k_koff());
    k_drop_elem(V, e + voff);
  }
  free(m->idx);
  free(m->ent);
  free(m);
}

bool k_map_eq(KMap a, KMap b, const KType *K, const KType *V) {
  if (k_map_len(a) != k_map_len(b)) return false;
  for (int64_t i = k_map_next(a, 0, K, V); i >= 0; i = k_map_next(a, i + 1, K, V)) {
    void *bv = k_map_find(b, k_map_key(a, i, K, V), K, V);
    if (!bv) return false;
    if (V->size && !V->eq(k_map_val(a, i, K, V), bv)) return false;
  }
  return true;
}

uint64_t k_map_hash(KMap m, const KType *K, const KType *V) {
  uint64_t h = 0;
  for (int64_t i = k_map_next(m, 0, K, V); i >= 0; i = k_map_next(m, i + 1, K, V)) {
    uint64_t x = K->hash(k_map_key(m, i, K, V));
    if (V->size) x = k_hash_mix(x, V->hash(k_map_val(m, i, K, V)));
    h += k_hash_u64(x);
  }
  return k_hash_mix(h, (uint64_t)k_map_len(m));
}

void k_map_show(KStr *out, KMap m, const KType *K, const KType *V, bool set) {
  k_str_append(out, "{", 1);
  bool first = true;
  for (int64_t i = k_map_next(m, 0, K, V); i >= 0; i = k_map_next(m, i + 1, K, V)) {
    if (!first) k_str_append(out, ", ", 2);
    first = false;
    K->show(out, k_map_key(m, i, K, V), false);
    if (!set) {
      k_str_append(out, ": ", 2);
      V->show(out, k_map_val(m, i, K, V), false);
    }
  }
  k_str_append(out, "}", 1);
}

static void k_map_remove_at(KMap m, int64_t i, const KType *K, const KType *V, void *vout) {
  uint8_t *e = k_ent(m, i, K, V);
  *(uint64_t *)(e + 8) = 0;
  k_drop_elem(K, e + k_koff());
  if (vout) memcpy(vout, e + k_voff(K, V), (size_t)V->size);
  else k_drop_elem(V, e + k_voff(K, V));
  m->len--;
  /* the index slot keeps pointing at the dead entry; it is skipped by lookups */
}

KMap rt_Map_new(const KType *K, const KType *V, KLoc l) {
  (void)K; (void)V; (void)l;
  return NULL;
}
int64_t rt_Map_len(KMap self, const KType *K, const KType *V, KLoc l) {
  (void)K; (void)V; (void)l;
  return k_map_len(self);
}
bool rt_Map_contains(KMap self, const void *k, const KType *K, const KType *V, KLoc l) {
  (void)l;
  return k_map_find(self, k, K, V) != NULL;
}
void rt_Map_remove(void *out, KMap *self, const void *k, const KType *K, const KType *V, KLoc l) {
  (void)l;
  int64_t off = V->align > 1 ? V->align : 1;
  memset(out, 0, (size_t)(off + V->size));
  if (!k_map_find(*self, k, K, V)) return;
  k_map_unique(self, K, V);
  int64_t i = k_map_slot(*self, k, K->hash(k), K, V);
  *(bool *)out = true;
  k_map_remove_at(*self, i, K, V, (uint8_t *)out + off);
}
KVec rt_Map_keys(KMap self, const KType *K, const KType *V, KLoc l) {
  (void)l;
  KVec v = NULL;
  for (int64_t i = k_map_next(self, 0, K, V); i >= 0; i = k_map_next(self, i + 1, K, V)) {
    uint8_t tmp[K->size > 0 ? K->size : 1];
    k_copy_elem(K, tmp, k_map_key(self, i, K, V));
    k_vec_push(&v, tmp, K);
  }
  return v;
}
KVec rt_Map_values(KMap self, const KType *K, const KType *V, KLoc l) {
  (void)l;
  KVec v = NULL;
  for (int64_t i = k_map_next(self, 0, K, V); i >= 0; i = k_map_next(self, i + 1, K, V)) {
    uint8_t tmp[V->size > 0 ? V->size : 1];
    k_copy_elem(V, tmp, k_map_val(self, i, K, V));
    k_vec_push(&v, tmp, V);
  }
  return v;
}
void rt_Map_clear(KMap *self, const KType *K, const KType *V, KLoc l) {
  (void)l;
  k_map_drop(*self, K, V);
  *self = NULL;
}
KMap rt_Set_new(const KType *T, KLoc l) {
  (void)T; (void)l;
  return NULL;
}
int64_t rt_Set_len(KMap self, const KType *T, KLoc l) {
  (void)T; (void)l;
  return k_map_len(self);
}
bool rt_Set_insert(KMap *self, void *x, const KType *T, KLoc l) {
  (void)l;
  bool had = k_map_find(*self, x, T, &k_type_unit0) != NULL;
  if (!had) k_map_entry(self, x, T, &k_type_unit0);
  k_drop_elem(T, x);
  return !had;
}
bool rt_Set_contains(KMap self, const void *x, const KType *T, KLoc l) {
  (void)l;
  return k_map_find(self, x, T, &k_type_unit0) != NULL;
}
bool rt_Set_remove(KMap *self, const void *x, const KType *T, KLoc l) {
  (void)l;
  if (!k_map_find(*self, x, T, &k_type_unit0)) return false;
  k_map_unique(self, T, &k_type_unit0);
  int64_t i = k_map_slot(*self, x, T->hash(x), T, &k_type_unit0);
  k_map_remove_at(*self, i, T, &k_type_unit0, NULL);
  return true;
}
KVec rt_Set_items(KMap self, const KType *T, KLoc l) { return rt_Map_keys(self, T, &k_type_unit0, l); }

/* ------------------------------------------------------------------ Str functions */

int64_t rt_Str_len(KStr self, KLoc l) {
  (void)l;
  return self.n;
}

static int64_t k_find(const uint8_t *h, int64_t hn, const uint8_t *n, int64_t nn) {
  if (nn == 0) return 0;
  if (nn > hn) return -1;
  const void *r = memmem(h, (size_t)hn, n, (size_t)nn);
  return r ? (const uint8_t *)r - h : -1;
}

int64_t rt__str_find(KStr s, KStr sub, KLoc l) {
  (void)l;
  return k_find(s.p, s.n, sub.p, sub.n);
}
int64_t rt_Str_count(KStr self, KStr sub, KLoc l) {
  if (sub.n == 0) k_panic("count of an empty string", l);
  int64_t c = 0, i = 0;
  for (int64_t k; (k = k_find(self.p + i, self.n - i, sub.p, sub.n)) >= 0; i += k + sub.n) c++;
  return c;
}
bool rt_Str_starts_with(KStr self, KStr p, KLoc l) {
  (void)l;
  return p.n <= self.n && (p.n == 0 || memcmp(self.p, p.p, (size_t)p.n) == 0);
}
bool rt_Str_ends_with(KStr self, KStr p, KLoc l) {
  (void)l;
  return p.n <= self.n && (p.n == 0 || memcmp(self.p + self.n - p.n, p.p, (size_t)p.n) == 0);
}
static bool k_space(uint8_t c) { return c == ' ' || c == '\t' || c == '\n' || c == '\r' || c == 11 || c == 12; }
KStr rt_Str_trim(KStr self, KLoc l) {
  int64_t a = 0, b = self.n;
  while (a < b && k_space(self.p[a])) a++;
  while (b > a && k_space(self.p[b - 1])) b--;
  return k_str_slice(self, a, b, l);
}

static const KType k_type_str_rt = {sizeof(KStr), 8, NULL, NULL, NULL, NULL, NULL, NULL, "Str"};

KVec rt_Str_split(KStr self, KStr sep, KLoc l) {
  KVec v = NULL;
  if (sep.n == 0) {
    for (int64_t i = 0; i < self.n; i++) {
      KStr part = k_str_slice(self, i, i + 1, l);
      k_vec_push(&v, &part, &k_type_str_rt);
    }
    return v;
  }
  int64_t start = 0;
  for (;;) {
    int64_t i = k_find(self.p + start, self.n - start, sep.p, sep.n);
    int64_t end = i < 0 ? self.n : start + i;
    KStr part = k_str_slice(self, start, end, l);
    k_vec_push(&v, &part, &k_type_str_rt);
    if (i < 0) break;
    start = end + sep.n;
  }
  return v;
}

KVec rt_Str_lines(KStr self, KLoc l) {
  KVec v = NULL;
  int64_t start = 0;
  while (start < self.n) {
    int64_t end = start;
    while (end < self.n && self.p[end] != '\n') end++;
    int64_t e2 = end;
    if (e2 > start && self.p[e2 - 1] == '\r') e2--;
    KStr part = k_str_slice(self, start, e2, l);
    k_vec_push(&v, &part, &k_type_str_rt);
    start = end + 1;
  }
  return v;
}

KStr rt_Str_upper(KStr self, KLoc l) {
  (void)l;
  KStr r = k_str_from(self.p, self.n);
  for (int64_t i = 0; i < r.n; i++)
    if (r.b->data[i] >= 'a' && r.b->data[i] <= 'z') r.b->data[i] -= 32;
  return r;
}
KStr rt_Str_lower(KStr self, KLoc l) {
  (void)l;
  KStr r = k_str_from(self.p, self.n);
  for (int64_t i = 0; i < r.n; i++)
    if (r.b->data[i] >= 'A' && r.b->data[i] <= 'Z') r.b->data[i] += 32;
  return r;
}
KStr rt_Str_replace(KStr self, KStr from, KStr to, KLoc l) {
  if (from.n == 0) return k_str_copy(self);
  KStr r = {0};
  int64_t start = 0;
  for (;;) {
    int64_t i = k_find(self.p + start, self.n - start, from.p, from.n);
    if (i < 0) break;
    k_str_append(&r, self.p + start, i);
    k_str_append(&r, to.p, to.n);
    start += i + from.n;
  }
  if (start == 0) return k_str_copy(self);
  k_str_append(&r, self.p + start, self.n - start);
  (void)l;
  return r;
}
KStr rt_Str_repeat(KStr self, int64_t n, KLoc l) {
  if (n < 0) k_panic("repeat count is negative", l);
  KStr r = {0};
  for (int64_t i = 0; i < n; i++) k_str_append(&r, self.p, self.n);
  return r;
}
/* Spaces and newlines around a number are ignored, as in input().int(). */
static KStr k_trim_num(KStr s) {
  while (s.n > 0 && k_space(s.p[s.n - 1])) s.n--;
  while (s.n > 0 && k_space(s.p[0])) s.p++, s.n--;
  return s;
}

int64_t rt__str_int(KStr s, bool *ok, KLoc l) {
  (void)l;
  *ok = false;
  s = k_trim_num(s);
  int64_t i = 0, n = s.n;
  bool neg = false;
  if (i < n && (s.p[i] == '-' || s.p[i] == '+')) {
    neg = s.p[i] == '-';
    i++;
  }
  if (i == n) return 0;
  uint64_t v = 0;
  for (; i < n; i++) {
    uint8_t c = s.p[i];
    if (c == '_' && i > 0 && i + 1 < n) continue;
    if (c < '0' || c > '9') return 0;
    if (v > (UINT64_MAX - 9) / 10) return 0;
    v = v * 10 + (c - '0');
  }
  if (neg) {
    if (v > (uint64_t)INT64_MAX + 1) return 0;
    *ok = true;
    return (int64_t)(0 - v);
  }
  if (v > (uint64_t)INT64_MAX) return 0;
  *ok = true;
  return (int64_t)v;
}
double rt__str_float(KStr s, bool *ok, KLoc l) {
  (void)l;
  *ok = false;
  s = k_trim_num(s);
  if (s.n == 0 || s.n > 400) return 0;
  char buf[402];
  memcpy(buf, s.p, (size_t)s.n);
  buf[s.n] = 0;
  if (k_space((uint8_t)buf[0])) return 0;
  char *end;
  double v = strtod(buf, &end);
  if (end != buf + s.n) return 0;
  *ok = true;
  return v;
}
static const KType k_type_u8_rt = {1, 1, NULL, NULL, NULL, NULL, NULL, NULL, "u8"};
KVec rt_Str_bytes(KStr self, KLoc l) {
  (void)l;
  if (self.n == 0) return NULL;
  KVec v = k_vec_new(self.n, &k_type_u8_rt);
  memcpy(v->data, self.p, (size_t)self.n);
  v->len = self.n;
  return v;
}

static bool k_utf8_valid(const uint8_t *p, int64_t n) {
  int64_t i = 0;
  while (i < n) {
    uint8_t c = p[i];
    int k;
    uint32_t cp;
    if (c < 0x80) { i++; continue; }
    else if ((c & 0xe0) == 0xc0) { k = 1; cp = c & 0x1f; }
    else if ((c & 0xf0) == 0xe0) { k = 2; cp = c & 0x0f; }
    else if ((c & 0xf8) == 0xf0) { k = 3; cp = c & 0x07; }
    else return false;
    for (int j = 1; j <= k; j++) {
      if (i + j >= n || (p[i + j] & 0xc0) != 0x80) return false;
      cp = (cp << 6) | (p[i + j] & 0x3f);
    }
    if ((k == 1 && cp < 0x80) || (k == 2 && cp < 0x800) || (k == 3 && cp < 0x10000) || cp > 0x10ffff || (cp >= 0xd800 && cp <= 0xdfff)) return false;
    i += k + 1;
  }
  return true;
}
KStr rt__utf8(KSlice b, bool *ok, KLoc l) {
  (void)l;
  *ok = k_utf8_valid(b.p, b.n);
  if (!*ok) return (KStr){0};
  return k_str_from(b.p, b.n);
}

/* ------------------------------------------------------------------ concurrency */

static _Atomic uint64_t k_thread_counter = 1;
static _Thread_local uint64_t k_thread_id;
static uint64_t k_tid(void) {
  if (!k_thread_id) k_thread_id = atomic_fetch_add(&k_thread_counter, 1);
  return k_thread_id;
}

/* Lock-order checker. Every lock gets a unique id. When a thread takes a lock while it
 * already holds others, the edge held -> taken is recorded in a global graph together with
 * the call site. Taking a lock that can already reach a held lock through the graph means
 * two code paths take the same locks in opposite orders (a potential deadlock): panic,
 * naming the site that recorded the opposite order. Unnested locking never touches the graph. */
typedef struct { uint64_t from, to; KLoc at; } KLockEdge;
static pthread_mutex_t k_lo_mu = PTHREAD_MUTEX_INITIALIZER;
static KLockEdge *k_lo_edges;
static int64_t k_lo_n, k_lo_cap;
static _Atomic uint64_t k_lock_ids = 1;
/* The locks this thread holds, innermost last. Nesting is shallow, so the stack lives in a
   small inline array and only spills to the heap beyond 16 levels. */
static _Thread_local struct KLockB *k_held_inline[16];
static _Thread_local struct KLockB **k_held; /* NULL until first use, then k_held_inline */
static _Thread_local int64_t k_held_n, k_held_cap;

struct KLockB {
  _Atomic int64_t rc;
  pthread_mutex_t mu;
  _Atomic uint64_t owner;
  uint64_t id;
  _Atomic bool ordered; /* appears in the order graph */
  _Alignas(16) uint8_t data[];
};

KLock rt_Lock_new(void *v, const KType *T, KLoc l) {
  (void)l;
  KLock k = k_alloc((int64_t)sizeof(struct KLockB) + T->size);
  atomic_init(&k->rc, 1);
  pthread_mutex_init(&k->mu, NULL);
  atomic_init(&k->owner, 0);
  k->id = atomic_fetch_add(&k_lock_ids, 1);
  atomic_init(&k->ordered, false);
  memcpy(k->data, v, (size_t)T->size);
  return k;
}

static bool k_lo_has(uint64_t a, uint64_t b) {
  for (int64_t i = 0; i < k_lo_n; i++)
    if (k_lo_edges[i].from == a && k_lo_edges[i].to == b) return true;
  return false;
}
/* is there a path from -> ... -> to? returns the first edge of it, or NULL */
static KLockEdge *k_lo_path(uint64_t from, uint64_t to) {
  int64_t cap = 16, n = 0;
  uint64_t *stack = k_alloc(cap * 8), *seen = k_alloc(cap * 8);
  KLockEdge **first = k_alloc(cap * 8);
  int64_t ns = 0;
  KLockEdge *found = NULL;
  for (int64_t i = 0; i < k_lo_n; i++)
    if (k_lo_edges[i].from == from) {
      if (n == cap) { cap *= 2; stack = k_realloc(stack, cap * 8); first = k_realloc(first, cap * 8); }
      stack[n] = k_lo_edges[i].to; first[n] = &k_lo_edges[i]; n++;
    }
  int64_t scap = 16;
  while (n > 0 && !found) {
    n--;
    uint64_t x = stack[n];
    KLockEdge *f = first[n];
    if (x == to) { found = f; break; }
    bool dup = false;
    for (int64_t i = 0; i < ns; i++) if (seen[i] == x) { dup = true; break; }
    if (dup) continue;
    if (ns == scap) { scap *= 2; seen = k_realloc(seen, scap * 8); }
    seen[ns++] = x;
    for (int64_t i = 0; i < k_lo_n; i++)
      if (k_lo_edges[i].from == x) {
        if (n == cap) { cap *= 2; stack = k_realloc(stack, cap * 8); first = k_realloc(first, cap * 8); }
        stack[n] = k_lo_edges[i].to; first[n] = f; n++;
      }
  }
  free(stack); free(seen); free(first);
  return found;
}
static void k_lo_check(KLock k, KLoc l) {
  pthread_mutex_lock(&k_lo_mu);
  for (int64_t i = 0; i < k_held_n; i++) {
    KLock h = k_held[i];
    if (k_lo_has(h->id, k->id)) continue;
    KLockEdge *rev = k_lo_path(k->id, h->id);
    if (rev) {
      KLoc at = rev->at;
      pthread_mutex_unlock(&k_lo_mu);
      k_panicf(l, "lock order inversion (potential deadlock): taking lock #%llu while holding lock #%llu, but lock #%llu was taken before lock #%llu at %s",
               (unsigned long long)k->id, (unsigned long long)h->id, (unsigned long long)k->id, (unsigned long long)h->id, at);
    }
    if (k_lo_n == k_lo_cap) { k_lo_cap = k_lo_cap ? k_lo_cap * 2 : 16; k_lo_edges = k_realloc(k_lo_edges, k_lo_cap * (int64_t)sizeof(KLockEdge)); }
    k_lo_edges[k_lo_n++] = (KLockEdge){h->id, k->id, l};
    atomic_store(&h->ordered, true);
    atomic_store(&k->ordered, true);
  }
  pthread_mutex_unlock(&k_lo_mu);
}
static void k_lo_forget(KLock k) {
  pthread_mutex_lock(&k_lo_mu);
  int64_t j = 0;
  for (int64_t i = 0; i < k_lo_n; i++)
    if (k_lo_edges[i].from != k->id && k_lo_edges[i].to != k->id) k_lo_edges[j++] = k_lo_edges[i];
  k_lo_n = j;
  if (k_lo_n == 0) { free(k_lo_edges); k_lo_edges = NULL; k_lo_cap = 0; }
  pthread_mutex_unlock(&k_lo_mu);
}

void *k_lock_acquire(KLock k, KLoc l) {
  uint64_t me = k_tid();
  if (atomic_load(&k->owner) == me) k_panic("lock is already held by this thread", l);
  if (k_held_n > 0) k_lo_check(k, l);
  pthread_mutex_lock(&k->mu);
  atomic_store(&k->owner, me);
  if (!k_held) {
    k_held = k_held_inline;
    k_held_cap = 16;
  }
  if (k_held_n == k_held_cap) {
    struct KLockB **grown = k_alloc(k_held_cap * 2 * (int64_t)sizeof *k_held);
    memcpy(grown, k_held, (size_t)k_held_n * sizeof *k_held);
    if (k_held != k_held_inline) free(k_held);
    k_held = grown;
    k_held_cap *= 2;
  }
  k_held[k_held_n++] = k;
  return k->data;
}
void k_lock_release(KLock k) {
  for (int64_t i = k_held_n - 1; i >= 0; i--)
    if (k_held[i] == k) { memmove(&k_held[i], &k_held[i + 1], (size_t)(k_held_n - i - 1) * sizeof *k_held); k_held_n--; break; }
  if (k_held_n == 0 && k_held != k_held_inline) {
    free(k_held);
    k_held = k_held_inline;
    k_held_cap = 16;
  }
  atomic_store(&k->owner, 0);
  pthread_mutex_unlock(&k->mu);
}
KLock k_lock_copy(KLock k) {
  if (k) atomic_fetch_add_explicit(&k->rc, 1, memory_order_relaxed);
  return k;
}
void k_lock_drop(KLock k, const KType *t) {
  if (k && k_rc_release(&k->rc)) {
    if (atomic_load(&k->ordered)) k_lo_forget(k);
    k_drop_elem(t, k->data);
    pthread_mutex_destroy(&k->mu);
    free(k);
  }
}

/* A channel has one shared buffer. Tx<T> handles send; Chan<T> handles receive.
 * Tx<T>.new creates the channel with one sender, and new senders only come from copying a
 * live sender, so once the last sender is dropped the channel is closed for good: recv drains
 * the buffer and then returns None. Once every receiver has been dropped (and at least one
 * existed), send drops its value and returns false instead of blocking forever. */
struct KChanB {
  _Atomic int64_t rc;
  pthread_mutex_t mu;
  pthread_cond_t not_empty, not_full;
  int64_t cap, head, count;
  int64_t senders, receivers;
  bool closed, rx_gone;
  uint8_t *buf;
};

KChan rt_Tx_new(int64_t cap, const KType *T, KLoc l) {
  if (cap < 0) k_panic("channel capacity is negative", l);
  if (cap == 0) cap = 1;
  KChan c = k_alloc((int64_t)sizeof(struct KChanB));
  atomic_init(&c->rc, 1);
  pthread_mutex_init(&c->mu, NULL);
  pthread_cond_init(&c->not_empty, NULL);
  pthread_cond_init(&c->not_full, NULL);
  c->cap = cap;
  c->head = c->count = 0;
  c->senders = 1;
  c->receivers = 0;
  c->closed = c->rx_gone = false;
  c->buf = k_alloc(cap * (T->size ? T->size : 1));
  return c;
}
static void k_chan_release(KChan c, const KType *T) {
  if (k_rc_release(&c->rc)) {
    for (int64_t i = 0; i < c->count; i++) k_drop_elem(T, c->buf + ((c->head + i) % c->cap) * T->size);
    pthread_mutex_destroy(&c->mu);
    pthread_cond_destroy(&c->not_empty);
    pthread_cond_destroy(&c->not_full);
    free(c->buf);
    free(c);
  }
}
KChan rt_Tx_receiver(KChan c, const KType *T, KLoc l) {
  (void)T;
  (void)l;
  return k_chan_copy(c);
}
void rt_Chan_recv(void *out, KChan c, const KType *T, KLoc l) {
  (void)l;
  int64_t off = T->align > 1 ? T->align : 1;
  memset(out, 0, (size_t)(off + T->size));
  pthread_mutex_lock(&c->mu);
  if (c->count == 0 && !c->closed) {
    pthread_mutex_unlock(&c->mu);
    k_before_block();
    pthread_mutex_lock(&c->mu);
  }
  while (c->count == 0 && !c->closed) pthread_cond_wait(&c->not_empty, &c->mu);
  if (c->count > 0) {
    *(bool *)out = true;
    memcpy((uint8_t *)out + off, c->buf + c->head * T->size, (size_t)T->size);
    c->head = (c->head + 1) % c->cap;
    c->count--;
    pthread_cond_signal(&c->not_full);
  }
  pthread_mutex_unlock(&c->mu);
}
bool rt_Tx_send(KChan c, void *v, const KType *T, KLoc l) {
  (void)l;
  pthread_mutex_lock(&c->mu);
  if (c->count == c->cap && !c->rx_gone) {
    pthread_mutex_unlock(&c->mu);
    k_before_block();
    pthread_mutex_lock(&c->mu);
  }
  while (c->count == c->cap && !c->rx_gone) pthread_cond_wait(&c->not_full, &c->mu);
  if (c->rx_gone) {
    pthread_mutex_unlock(&c->mu);
    k_drop_elem(T, v);
    return false;
  }
  memcpy(c->buf + ((c->head + c->count) % c->cap) * T->size, v, (size_t)T->size);
  c->count++;
  pthread_cond_signal(&c->not_empty);
  pthread_mutex_unlock(&c->mu);
  return true;
}
void rt_Tx_close(KChan self, const KType *T, KLoc l) {
  (void)l;
  k_tx_drop(self, T);
}
KChan k_chan_copy(KChan c) {
  if (!c) return c;
  atomic_fetch_add_explicit(&c->rc, 1, memory_order_relaxed);
  pthread_mutex_lock(&c->mu);
  c->receivers++;
  pthread_mutex_unlock(&c->mu);
  return c;
}
void k_chan_drop(KChan c, const KType *T) {
  if (!c) return;
  pthread_mutex_lock(&c->mu);
  if (--c->receivers == 0) {
    c->rx_gone = true;
    pthread_cond_broadcast(&c->not_full);
  }
  pthread_mutex_unlock(&c->mu);
  k_chan_release(c, T);
}
KChan k_tx_copy(KChan c) {
  if (!c) return c;
  atomic_fetch_add_explicit(&c->rc, 1, memory_order_relaxed);
  pthread_mutex_lock(&c->mu);
  c->senders++;
  pthread_mutex_unlock(&c->mu);
  return c;
}
void k_tx_drop(KChan c, const KType *T) {
  if (!c) return;
  pthread_mutex_lock(&c->mu);
  if (--c->senders == 0) {
    c->closed = true;
    pthread_cond_broadcast(&c->not_empty);
  }
  pthread_mutex_unlock(&c->mu);
  k_chan_release(c, T);
}

struct KTaskB {
  _Atomic int64_t rc; /* handle + thread */
  pthread_t th;
  void (*fn)(void *, void *);
  void *arg;
  const KType *r;
  bool joined;
  int64_t pad_;
  uint8_t out[];
};

static void k_task_release(KTask t) {
  if (k_rc_release(&t->rc)) {
    if (!t->joined) k_drop_elem(t->r, t->out);
    free(t);
  }
}

static void *k_task_main(void *p) {
  KTask t = p;
  t->fn(t->arg, t->out);
  k_task_release(t);
  return NULL;
}

KTask k_spawn(void (*fn)(void *, void *), void *arg, const KType *r) {
  KTask t = k_alloc((int64_t)sizeof(struct KTaskB) + (r->size ? r->size : 1));
  atomic_init(&t->rc, 2);
  t->fn = fn;
  t->arg = arg;
  t->r = r;
  t->joined = false;
  memset(t->out, 0, (size_t)(r->size ? r->size : 1));
  pthread_attr_t at;
  pthread_attr_init(&at);
  pthread_attr_setstacksize(&at, 8 << 20);
  if (pthread_create(&t->th, &at, k_task_main, t) != 0) k_panic("cannot start thread", "");
  pthread_attr_destroy(&at);
  return t;
}

void rt_Task_join(void *out, KTask t, const KType *T, KLoc l) {
  (void)l;
  k_before_block();
  pthread_join(t->th, NULL);
  memcpy(out, t->out, (size_t)T->size);
  t->joined = true;
  k_task_release(t);
}

void k_task_drop(KTask t, const KType *r) {
  (void)r;
  if (!t) return;
  pthread_detach(t->th);
  k_task_release(t);
}

/* ------------------------------------------------------------------ io, os, fs, time */

void rt__out(int64_t fd, KStr s, KLoc l) {
  (void)l;
  FILE *f = fd == 2 ? stderr : stdout;
  if (fd == 2) fflush(stdout);
  fwrite(s.p, 1, (size_t)s.n, f);
#ifdef _WIN32
  /* the Windows C library has no line buffering */
  if (fd != 2 && k_tty_out) fflush(stdout);
#endif
}

KStr rt__strerror(int64_t code, KLoc l) {
  (void)l;
#ifdef _WIN32
  if (code >= 10000) { /* Winsock */
    wchar_t *w = NULL;
    DWORD n = FormatMessageW(FORMAT_MESSAGE_ALLOCATE_BUFFER | FORMAT_MESSAGE_FROM_SYSTEM | FORMAT_MESSAGE_IGNORE_INSERTS, NULL, (DWORD)code, 0, (wchar_t *)&w, 0, NULL);
    if (n) {
      while (n && (w[n - 1] == L'\n' || w[n - 1] == L'\r' || w[n - 1] == L'.')) w[--n] = 0;
      char *u = k_narrow(w);
      LocalFree(w);
      KStr s = k_str_from_c(u);
      free(u);
      return s;
    }
  }
#endif
  return k_str_from_c(strerror((int)code));
}

KStr rt_io__read_line(bool *ok, KLoc l) {
  (void)l;
  KStr s = {0};
  int c;
  *ok = false;
  k_before_block();
  while ((c = getchar()) != EOF) {
    *ok = true;
    if (c == '\n') break;
    uint8_t b = (uint8_t)c;
    k_str_append(&s, &b, 1);
  }
  if (s.n > 0 && s.p[s.n - 1] == '\r') s.n--;
  return s;
}

KStr rt_io_read_all(KLoc l) {
  (void)l;
  KStr s = {0};
  char buf[65536];
  size_t n;
  k_before_block();
  while ((n = fread(buf, 1, sizeof buf, stdin)) > 0) k_str_append(&s, buf, (int64_t)n);
  return s;
}

void rt_io_write(KStr s, KLoc l) { rt__out(1, s, l); }
/* Called before the program may block (stdin, network, sleep, channel waits, join), so
   block-buffered stdout never holds back output a reader is waiting for. */
void k_before_block(void) { fflush(stdout); }

void rt_io_flush(KLoc l) {
  (void)l;
  fflush(stdout);
}

KVec rt_os_args(KLoc l) {
  (void)l;
  KVec v = NULL;
  for (int i = 0; i < k_argc; i++) {
    KStr s = k_str_from_c(k_argv[i]);
    k_vec_push(&v, &s, &k_type_str_rt);
  }
  return v;
}

KStr rt_os__env(KStr k, bool *ok, KLoc l) {
  (void)l;
  char *c = k_cstr(k);
#ifdef _WIN32
  wchar_t *wc = k_wide(c);
  const wchar_t *wv = _wgetenv(wc);
  free(wc);
  free(c);
  *ok = wv != NULL;
  if (!wv) return (KStr){0};
  char *u = k_narrow(wv);
  KStr r = k_str_from_c(u);
  free(u);
  return r;
#endif
  const char *v = getenv(c);
  free(c);
  *ok = v != NULL;
  return v ? k_str_from_c(v) : (KStr){0};
}

_Noreturn void rt_os_exit(int64_t code, KLoc l) {
  (void)l;
  fflush(stdout);
  fflush(stderr);
  _exit((int)code);
}

/* File calls that take a UTF-8 path. */
#ifdef _WIN32
static FILE *k_fopen(const char *path, const char *mode) {
  wchar_t *w = k_wide(path), *m = k_wide(mode);
  FILE *f = _wfopen(w, m);
  int e = errno;
  free(w);
  free(m);
  errno = e;
  return f;
}
static int k_remove(const char *path) {
  wchar_t *w = k_wide(path);
  DWORD a = GetFileAttributesW(w);
  int r = a != INVALID_FILE_ATTRIBUTES && (a & FILE_ATTRIBUTE_DIRECTORY) ? (RemoveDirectoryW(w) ? 0 : (errno = EACCES, -1)) : _wremove(w);
  int e = errno;
  free(w);
  errno = e;
  return r;
}
#else
#define k_fopen fopen
#define k_remove remove
#endif

static KStr k_read_file(KStr path, int64_t *err) {
  char *c = k_cstr(path);
  FILE *f = k_fopen(c, "rb");
  free(c);
  *err = 0;
  if (!f) {
    *err = errno;
    return (KStr){0};
  }
  KStr s = {0};
  char buf[65536];
  size_t n;
  while ((n = fread(buf, 1, sizeof buf, f)) > 0) k_str_append(&s, buf, (int64_t)n);
  if (ferror(f)) *err = errno ? errno : EIO;
  fclose(f);
  return s;
}

KStr rt_fs__read(KStr path, int64_t *err, KLoc l) {
  (void)l;
  KStr s = k_read_file(path, err);
  if (!*err && !k_utf8_valid(s.p, s.n)) {
    k_str_drop(s);
    *err = EILSEQ;
    return (KStr){0};
  }
  return s;
}

static void k_write_file(KStr path, const void *p, int64_t n, const char *mode, int64_t *err) {
  char *c = k_cstr(path);
  FILE *f = k_fopen(c, mode);
  free(c);
  *err = 0;
  if (!f) {
    *err = errno;
    return;
  }
  if (n && fwrite(p, 1, (size_t)n, f) != (size_t)n) *err = errno ? errno : EIO;
  if (fclose(f) != 0 && !*err) *err = errno;
}

void rt_fs__write(KStr path, KStr data, bool append, int64_t *err, KLoc l) {
  (void)l;
  k_write_file(path, data.p, data.n, append ? "ab" : "wb", err);
}

KVec rt_fs__read_bytes(KStr path, int64_t *err, KLoc l) {
  (void)l;
  KStr s = k_read_file(path, err);
  KVec v = NULL;
  if (!*err && s.n) {
    v = k_vec_new(s.n, &k_type_u8_rt);
    memcpy(v->data, s.p, (size_t)s.n);
    v->len = s.n;
  }
  k_str_drop(s);
  return v;
}

void rt_fs__write_bytes(KStr path, KSlice data, int64_t *err, KLoc l) {
  (void)l;
  k_write_file(path, data.p, data.n, "wb", err);
}

void rt_fs__remove(KStr path, int64_t *err, KLoc l) {
  (void)l;
  char *c = k_cstr(path);
  *err = k_remove(c) == 0 ? 0 : errno;
  free(c);
}

static int k_cmp_str_ptr(const void *a, const void *b) { return k_str_cmp(*(const KStr *)a, *(const KStr *)b); }

KVec rt_fs__list(KStr dir, int64_t *err, KLoc l) {
  (void)l;
  char *c = k_cstr(dir);
#ifdef _WIN32
  wchar_t *wc = k_wide(c);
  _WDIR *d = _wopendir(wc);
  free(wc);
#else
  DIR *d = opendir(c);
#endif
  free(c);
  *err = 0;
  if (!d) {
    *err = errno;
    return NULL;
  }
  KVec v = NULL;
#ifdef _WIN32
  struct _wdirent *e;
  while ((e = _wreaddir(d))) {
    if (!wcscmp(e->d_name, L".") || !wcscmp(e->d_name, L"..")) continue;
    char *u = k_narrow(e->d_name);
    KStr s = k_str_from_c(u);
    free(u);
    k_vec_push(&v, &s, &k_type_str_rt);
  }
  _wclosedir(d);
#else
  struct dirent *e;
  while ((e = readdir(d))) {
    if (!strcmp(e->d_name, ".") || !strcmp(e->d_name, "..")) continue;
    KStr s = k_str_from_c(e->d_name);
    k_vec_push(&v, &s, &k_type_str_rt);
  }
  closedir(d);
#endif
  if (v) qsort(v->data, (size_t)v->len, sizeof(KStr), k_cmp_str_ptr);
  return v;
}

bool rt_fs_exists(KStr path, KLoc l) {
  (void)l;
  char *c = k_cstr(path);
#ifdef _WIN32
  wchar_t *w = k_wide(c);
  bool r = GetFileAttributesW(w) != INVALID_FILE_ATTRIBUTES;
  free(w);
#else
  struct stat st;
  bool r = stat(c, &st) == 0;
#endif
  free(c);
  return r;
}

int64_t rt_time_now(KLoc l) {
  (void)l;
  struct timespec ts;
  clock_gettime(CLOCK_REALTIME, &ts);
  return (int64_t)ts.tv_sec * 1000 + ts.tv_nsec / 1000000;
}

int64_t rt_time_mono(KLoc l) {
  (void)l;
  struct timespec ts;
  clock_gettime(CLOCK_MONOTONIC, &ts);
  return (int64_t)ts.tv_sec * 1000000000 + ts.tv_nsec;
}

void rt_time_sleep(int64_t ms, KLoc l) {
  (void)l;
  if (ms <= 0) return;
  struct timespec ts = {ms / 1000, (ms % 1000) * 1000000};
  k_before_block();
  while (nanosleep(&ts, &ts) != 0 && errno == EINTR) {}
}

/* ------------------------------------------------------------------ fmt, math */

KStr rt_fmt_fixed(double x, int64_t digits, KLoc l) {
  if (digits < 0 || digits > 30) k_panic("fmt.fixed: digits must be 0..30", l);
  char buf[400];
  int n = snprintf(buf, sizeof buf, "%.*f", (int)digits, x);
  if (n < 0 || n >= (int)sizeof buf) k_panic("fmt.fixed: value too large", l);
  return k_str_from(buf, n);
}

KStr rt_fmt_hex(int64_t n, KLoc l) {
  (void)l;
  char buf[32];
  int k = n < 0 ? snprintf(buf, sizeof buf, "-%llx", (unsigned long long)(0 - (uint64_t)n)) : snprintf(buf, sizeof buf, "%llx", (unsigned long long)n);
  return k_str_from(buf, k);
}

double rt_math_sqrt(double x, KLoc l) { (void)l; return sqrt(x); }
double rt_math_floor(double x, KLoc l) { (void)l; return floor(x); }
double rt_math_ceil(double x, KLoc l) { (void)l; return ceil(x); }
double rt_math_round(double x, KLoc l) { (void)l; return round(x); }
double rt_math_pow(double x, double y, KLoc l) { (void)l; return pow(x, y); }
double rt_math_ln(double x, KLoc l) { (void)l; return log(x); }
double rt_math_exp(double x, KLoc l) { (void)l; return exp(x); }
double rt_math_sin(double x, KLoc l) { (void)l; return sin(x); }
double rt_math_cos(double x, KLoc l) { (void)l; return cos(x); }

/* ------------------------------------------------------------------ tests */

/* Runs one test in a child process; true if it passed. */
static bool k_run_test(int i, void (**fns)(void)) {
#ifdef _WIN32
  /* no fork: start this program again with the test's index in the environment */
  (void)fns;
  wchar_t exe[32768], val[16], cmd[] = L"keel-test";
  GetModuleFileNameW(NULL, exe, 32768);
  _snwprintf(val, 16, L"%d", i);
  SetEnvironmentVariableW(L"KEEL_TEST_INDEX", val);
  STARTUPINFOW si = {.cb = sizeof si};
  PROCESS_INFORMATION pi;
  if (!CreateProcessW(exe, cmd, NULL, NULL, TRUE, 0, NULL, NULL, &si, &pi)) k_panic("cannot start test process", "");
  WaitForSingleObject(pi.hProcess, INFINITE);
  DWORD code = 1;
  GetExitCodeProcess(pi.hProcess, &code);
  CloseHandle(pi.hThread);
  CloseHandle(pi.hProcess);
  return code == 0;
#else
  pid_t pid = fork();
  if (pid == 0) {
    fns[i]();
    fflush(stdout);
    _exit(0);
  }
  int st = 0;
  waitpid(pid, &st, 0);
  return WIFEXITED(st) && WEXITSTATUS(st) == 0;
#endif
}

/* Runs each test in a child process so a panic fails only that test. With an argument, runs
 * only tests whose name contains it. */
int k_run_tests(int n, const char **names, void (**fns)(void), int argc, char **argv) {
#ifdef _WIN32
  const char *child = getenv("KEEL_TEST_INDEX");
  if (child && atoi(child) >= 0 && atoi(child) < n) {
    fns[atoi(child)]();
    fflush(stdout);
    _exit(0);
  }
#endif
  const char *filter = argc > 1 ? argv[1] : NULL;
  int passed = 0, failed = 0;
  for (int i = 0; i < n; i++) {
    if (filter && !strstr(names[i], filter)) continue;
    fflush(stdout);
    fflush(stderr);
    if (k_run_test(i, fns)) {
      printf("ok   %s\n", names[i]);
      passed++;
    } else {
      printf("FAIL %s\n", names[i]);
      failed++;
    }
    fflush(stdout);
  }
  printf("%d passed, %d failed\n", passed, failed);
  fflush(stdout);
  return failed ? 1 : 0;
}
