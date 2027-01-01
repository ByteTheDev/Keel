/* Keel runtime: core (panics, strings, Vec, Map/Set, boxes, concurrency, io, fs, os, time,
 * fmt, math, test harness). */
#define _GNU_SOURCE
#include "keel.h"

#if defined(__aarch64__) && defined(__ARM_NEON)
#include <arm_neon.h>
#endif
#include <dirent.h>
#include <errno.h>
#include <math.h>
#ifndef __wasi__
#include <pthread.h>
#endif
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
#elif defined(__wasi__)
#include "wasi.h"
#else
#include <sys/wait.h>
#endif
#ifndef __wasi__
#define k_errno(e) (e)
#define k_native_errno(e) ((int)(e))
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

static inline char *k_digits(char *end, uint64_t v, unsigned base, bool negative);

_Noreturn void k_panicf(KLoc loc, const char *fmt, ...) {
  char buf[512];
  va_list ap;
  va_start(ap, fmt);
#ifdef __wasi__
  // The single-threaded runtime only formats signed bounds here. Avoid pulling
  // floating-point printf into integer-only WebAssembly programs.
  size_t used = 0;
  while (*fmt && used < sizeof buf - 1) {
    if (strncmp(fmt, "%lld", 4) != 0) {
      buf[used++] = *fmt++;
      continue;
    }
    fmt += 4;
    long long n = va_arg(ap, long long);
    char digits[21], *end = digits + sizeof digits;
    char *p = k_digits(end, n < 0 ? 0 - (uint64_t)n : (uint64_t)n, 10, n < 0);
    while (p < end && used < sizeof buf - 1) buf[used++] = *p++;
  }
  buf[used] = 0;
#else
  vsnprintf(buf, sizeof buf, fmt, ap);
#endif
  va_end(ap);
  k_panic(buf, loc);
}

_Noreturn void rt_panic(KStr msg, KLoc loc) { k_panic_write((const char *)k_str_data(&msg), msg.n, loc); for (;;) {} }

void *k_alloc(int64_t n) {
  if (n < 0 || (uint64_t)n > SIZE_MAX) k_panic("allocation too large", "");
  void *p = malloc(n > 0 ? (size_t)n : 1);
  if (!p) k_panic("out of memory", "");
  return p;
}

void *k_realloc(void *p, int64_t n) {
  if (n < 0 || (uint64_t)n > SIZE_MAX) k_panic("allocation too large", "");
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
#ifdef __wasi__
  stdout->line = k_tty_out;
#else
  setvbuf(stdout, NULL, k_tty_out ? _IOLBF : _IOFBF, 1 << 16);
#endif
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

/* Repeat a bitwise-copyable pattern into an already size-checked allocation. */
static void k_fill_bytes(uint8_t *dst, const void *src, int64_t size, int64_t n) {
  if (size == 1) {
    memset(dst, *(const uint8_t *)src, (size_t)n);
    return;
  }
  memcpy(dst, src, (size_t)size);
  for (int64_t filled = 1; filled < n;) {
    int64_t take = filled < n - filled ? filled : n - filled;
    memcpy(dst + filled * size, dst, (size_t)(take * size));
    filled += take;
  }
}

/* ------------------------------------------------------------------ strings */

KStr k_str_with_cap(int64_t cap) {
  if (cap < 16) cap = 16;
  KStrB *b = k_alloc((int64_t)sizeof(KStrB) + cap);
  atomic_init(&b->rc, 1);
  b->len = 0;
  b->cap = cap;
  return (KStr){.b = b, .external = b->data};
}

/* Only for fresh values. No shared data or literals are writable. */
static uint8_t *k_str_fresh_data(KStr *s) {
  return s->external ? s->b->data : s->small;
}

static KStr k_str_uninit(int64_t n) {
  if (n <= K_SMALL) return (KStr){.n = n};
  KStr s = k_str_with_cap(n);
  s.b->len = s.n = n;
  return s;
}

static KStr k_str_from(const void *p, int64_t n) {
  KStr s = k_str_uninit(n);
  if (n) memcpy(k_str_fresh_data(&s), p, (size_t)n);
  return s;
}

/* A borrowed range of an inline value must itself be inline. */
static KStr k_str_view(KStr s, int64_t start, int64_t n) {
  if (!s.external) return k_str_from(s.small + start, n);
  return (KStr){.b = s.b, .external = s.external + start, .n = n};
}

KStr k_str_from_c(const char *c) { return k_str_from(c, (int64_t)strlen(c)); }
KStr k_str_from_c0(const char *c) { return c ? k_str_from_c(c) : (KStr){0}; }

bool k_str_eq(KStr a, KStr b) { return a.n == b.n && ((a.external && a.external == b.external) || a.n == 0 || memcmp(k_str_data(&a), k_str_data(&b), (size_t)a.n) == 0); }

bool k_str_eq_lit(KStr s, const char *lit, int64_t n) { return s.n == n && (n == 0 || memcmp(k_str_data(&s), lit, (size_t)n) == 0); }

int k_str_cmp(KStr a, KStr b) {
  int64_t n = a.n < b.n ? a.n : b.n;
  int c = n ? memcmp(k_str_data(&a), k_str_data(&b), (size_t)n) : 0;
  if (c) return c < 0 ? -1 : 1;
  return a.n < b.n ? -1 : a.n > b.n ? 1 : 0;
}

uint64_t k_str_hash(KStr s) {
  uint64_t h = 0xcbf29ce484222325ULL;
  for (int64_t i = 0; i < s.n; i++) {
    h ^= k_str_data(&s)[i];
    h *= 0x100000001b3ULL;
  }
  return k_hash_u64(h);
}

void k_str_append(KStr *s, const void *p, int64_t n) {
  if (n == 0) return;
  if (n <= K_SMALL - s->n) {
    KStr t = {.n = s->n + n};
    memcpy(t.small, k_str_data(s), (size_t)s->n);
    memcpy(t.small + s->n, p, (size_t)n);
    k_str_drop(*s);
    *s = t;
    return;
  }
  KStrB *b = k_str_buf(s);
  /* append in place when the buffer is ours and the string ends at its end */
  if (b && atomic_load_explicit(&b->rc, memory_order_acquire) == 1 && s->external + s->n == b->data + b->len) {
    if (b->len + n > b->cap) {
      int64_t off = s->external - b->data;
      int64_t cap = b->cap * 2;
      if (cap < b->len + n) cap = b->len + n;
      b = k_realloc(b, (int64_t)sizeof(KStrB) + cap);
      b->cap = cap;
      s->b = b;
      s->external = b->data + off;
    }
    memcpy(b->data + b->len, p, (size_t)n);
    b->len += n;
    s->n += n;
    return;
  }
  int64_t cap = (s->n + n) * 2;
  KStr t = k_str_with_cap(cap);
  if (s->n) memcpy(t.b->data, k_str_data(s), (size_t)s->n);
  memcpy(t.b->data + s->n, p, (size_t)n);
  t.b->len = s->n + n;
  t.n = s->n + n;
  k_str_drop(*s);
  *s = t;
}

KStr k_str_concat(KStr a, KStr b) {
  if (a.n + b.n == 0) return (KStr){0};
  KStr t = k_str_uninit(a.n + b.n);
  if (a.n) memcpy(k_str_fresh_data(&t), k_str_data(&a), (size_t)a.n);
  if (b.n) memcpy(k_str_fresh_data(&t) + a.n, k_str_data(&b), (size_t)b.n);
  return t;
}

KStr k_str_slice(KStr s, int64_t a, int64_t b, KLoc loc) {
  if (a < 0 || b < a || b > s.n) k_panicf(loc, "range %lld..%lld out of range for Str of length %lld", (long long)a, (long long)b, (long long)s.n);
  return k_str_copy(k_str_view(s, a, b - a));
}

char *k_cstr(KStr s) {
  char *c = k_alloc(s.n + 1);
  if (s.n) memcpy(c, k_str_data(&s), (size_t)s.n);
  c[s.n] = 0;
  return c;
}

void k_show_lit(KStr *out, const char *s) { k_str_append(out, s, (int64_t)strlen(s)); }

/* Write digits backwards. Unsigned negation also handles INT64_MIN. */
static inline char *k_digits(char *end, uint64_t v, unsigned base, bool negative) {
  // Emit decimal digits in pairs to shorten the chain of dependent divisions.
  if (base == 10) {
    static const char pairs[] =
        "0001020304050607080910111213141516171819202122232425262728293031323334353637383940414243444546474849"
        "5051525354555657585960616263646566676869707172737475767778798081828384858687888990919293949596979899";
    while (v >= 100) {
      end -= 2;
      memcpy(end, pairs + 2 * (v % 100), 2);
      v /= 100;
    }
  }
  do {
    *--end = "0123456789abcdef"[v % base];
    v /= base;
  } while (v);
  if (negative) *--end = '-';
  return end;
}

void k_show_i64(KStr *out, int64_t v) {
  char buf[20], *end = buf + sizeof buf;
  char *p = k_digits(end, v < 0 ? 0 - (uint64_t)v : (uint64_t)v, 10, v < 0);
  k_str_append(out, p, end - p);
}

void k_show_u64(KStr *out, uint64_t v) {
  char buf[20], *end = buf + sizeof buf;
  char *p = k_digits(end, v, 10, false);
  k_str_append(out, p, end - p);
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

static void k_st_space(KState *s) {
  while (s->p < s->end && (*s->p == ' ' || *s->p == '\n' || *s->p == '\t' || *s->p == '\r')) s->p++;
}
bool k_st_peek(KState *s, char c) {
  k_st_space(s);
  return s->p < s->end && *s->p == (uint8_t)c;
}
bool k_st_eat(KState *s, char c) {
  if (!k_st_peek(s, c)) return false;
  s->p++;
  return true;
}
bool k_st_word(KState *s, const char *word) {
  k_st_space(s);
  size_t n = strlen(word);
  if ((size_t)(s->end - s->p) < n || memcmp(s->p, word, n)) return false;
  s->p += n;
  return true;
}
static int k_st_hex(uint8_t c) {
  if (c >= '0' && c <= '9') return c - '0';
  if (c >= 'a' && c <= 'f') return c - 'a' + 10;
  return -1;
}
/* `out` NULL only passes over the string; otherwise it is appended to. */
bool k_st_str(KState *s, KStr *out) {
  if (!k_st_eat(s, '"')) return false;
  while (s->p < s->end) {
    uint8_t c = *s->p++;
    if (c == '"') return true;
    if (c == '\\') {
      if (s->p >= s->end) return false;
      c = *s->p++;
      if (c == 'u') { /* only control characters are written this way */
        if (s->end - s->p < 4 || k_st_hex(s->p[2]) < 0 || k_st_hex(s->p[3]) < 0) return false;
        c = (uint8_t)(k_st_hex(s->p[2]) * 16 + k_st_hex(s->p[3]));
        s->p += 4;
      }
    }
    if (out) k_str_append(out, &c, 1);
  }
  return false;
}
/* The text of the number that comes next. */
static bool k_st_number(KState *s, char *buf, size_t cap) {
  k_st_space(s);
  size_t n = 0;
  while (s->p < s->end && n + 1 < cap && *s->p && strchr("+-.0123456789einfa", *s->p)) buf[n++] = (char)*s->p++;
  buf[n] = 0;
  return n > 0;
}
bool k_st_i64(KState *s, int64_t *out) {
  char buf[64], *end;
  if (!k_st_number(s, buf, sizeof buf)) return false;
  errno = 0;
  *out = strtoll(buf, &end, 10);
  return !*end && !errno;
}
bool k_st_u64(KState *s, uint64_t *out) {
  char buf[64], *end;
  if (!k_st_number(s, buf, sizeof buf) || buf[0] == '-') return false;
  errno = 0;
  *out = strtoull(buf, &end, 10);
  return !*end && !errno;
}
bool k_st_f64(KState *s, double *out) {
  char buf[64], *end;
  if (!k_st_number(s, buf, sizeof buf)) return false;
  *out = strtod(buf, &end);
  return !*end;
}
bool k_st_skip(KState *s) {
  k_st_space(s);
  if (s->p >= s->end) return false;
  if (*s->p == '"') return k_st_str(s, NULL);
  if (*s->p == '[' || *s->p == '{') {
    char close = *s->p++ == '[' ? ']' : '}';
    if (++s->depth > 500) return false;
    while (!k_st_eat(s, close)) {
      if (!k_st_skip(s)) return false;
      if (!k_st_eat(s, ',')) k_st_eat(s, ':');
    }
    s->depth--;
    return true;
  }
  const uint8_t *start = s->p;
  while (s->p < s->end && *s->p != ',' && *s->p != ']' && *s->p != '}' && *s->p != ':') s->p++;
  return s->p > start;
}
void k_st_put_str(KStr *o, KStr v) {
  const uint8_t *p = k_str_data(&v);
  k_str_append(o, "\"", 1);
  for (int64_t i = 0; i < v.n; i++) {
    uint8_t c = p[i];
    if (c < 0x20) {
      char hex[8];
      snprintf(hex, sizeof hex, "\\u%04x", c);
      k_str_append(o, hex, 6);
    } else {
      if (c == '"' || c == '\\') k_str_append(o, "\\", 1);
      k_str_append(o, &c, 1);
    }
  }
  k_str_append(o, "\"", 1);
}
void k_st_put_f64(KStr *o, double v) {
  char buf[64];
  int n = snprintf(buf, sizeof buf, "%.17g", v);
  k_str_append(o, buf, n);
}

void k_show_bool(KStr *out, bool v) { k_show_lit(out, v ? "true" : "false"); }

void k_show_str(KStr *out, KStr s, bool top) {
  if (top) {
    k_str_append(out, k_str_data(&s), s.n);
    return;
  }
  k_str_append(out, "\"", 1);
  int64_t start = 0;
  for (int64_t i = 0; i < s.n; i++) {
    uint8_t c = k_str_data(&s)[i];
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
      k_str_append(out, k_str_data(&s) + start, i - start);
      k_show_lit(out, esc);
      start = i + 1;
    }
  }
  k_str_append(out, k_str_data(&s) + start, s.n - start);
  k_str_append(out, "\"", 1);
}

/* ------------------------------------------------------------------ boxes */

KBox *k_box_new(const void *val, int64_t size) {
  KBox *b = k_alloc((int64_t)sizeof(KBox) + size);
  atomic_init(&b->rc, 1);
  memcpy(b + 1, val, (size_t)size);
  return b;
}

void *k_box_mut(KBox **bp, const KType *t) {
  KBox *b = *bp;
  if (!b) {
    b = k_alloc((int64_t)sizeof(KBox) + t->size);
    atomic_init(&b->rc, 1);
    memset(b + 1, 0, (size_t)t->size);
    *bp = b;
    return b + 1;
  }
  if (atomic_load_explicit(&b->rc, memory_order_acquire) == 1) return b + 1;
  KBox *n = k_alloc((int64_t)sizeof(KBox) + t->size);
  atomic_init(&n->rc, 1);
  k_copy_elem(t, n + 1, b + 1);
  k_box_drop(b, t);
  *bp = n;
  return n + 1;
}

void k_box_take(KBox **bp, void *out, const KType *t) {
  KBox *b = *bp;
  *bp = NULL;
  if (!b) {
    memset(out, 0, (size_t)t->size);
    return;
  }
  if (atomic_load_explicit(&b->rc, memory_order_acquire) == 1) {
    memcpy(out, b + 1, (size_t)t->size);
    free(b);
    return;
  }
  k_copy_elem(t, out, b + 1);
  k_box_drop(b, t);
}

void k_box_drop(KBox *b, const KType *t) {
  if (!b) return;
  int64_t rc = atomic_load_explicit(&b->rc, memory_order_acquire);
  if (rc == 1 || (rc > 1 && atomic_fetch_sub_explicit(&b->rc, 1, memory_order_acq_rel) == 1)) {
    k_drop_elem(t, b + 1);
    free(b);
  }
}

/* ------------------------------------------------------------------ Vec */

static KVec k_vec_storage(int64_t cap, int64_t size, bool zero) {
  if (cap < 4) cap = 4;
  if (!size) size = 1;
  if (cap > (INT64_MAX - (int64_t)sizeof(KVecB)) / size) k_panic("vector too large", "");
  int64_t bytes = (int64_t)sizeof(KVecB) + cap * size;
  if ((uint64_t)bytes > SIZE_MAX) k_panic("vector too large", "");
  KVec v = zero ? calloc(1, (size_t)bytes) : k_alloc(bytes);
  if (!v) k_panic("out of memory", "");
  atomic_init(&v->rc, 1);
  v->len = 0;
  v->cap = cap;
  return v;
}

static KVec k_vec_alloc(int64_t cap, int64_t size) {
  return k_vec_storage(cap, size, false);
}

KVec k_vec_new(int64_t cap, const KType *t) { return k_vec_alloc(cap, t->size); }

KVec rt_Vec_fill(int64_t n, const void *x, const KType *T, KLoc l) {
  (void)l;
  if (n <= 0) return NULL;
  /* Let the allocator supply lazy zero pages. Check the representation, so
     -0.0 and values with copy hooks retain their exact fill semantics. */
  bool zero = !T->copy && n >= 64;
  for (int64_t i = 0; zero && i < T->size; i++) zero = ((const uint8_t *)x)[i] == 0;
  KVec v = k_vec_storage(n, T->size, zero);
  if (T->copy) {
    for (int64_t i = 0; i < n; i++) T->copy(v->data + i * T->size, x);
  } else if (!zero) {
    k_fill_bytes(v->data, x, T->size, n);
  }
  v->len = n;
  return v;
}

static void k_copy_range(uint8_t *dst, const uint8_t *src, int64_t n, const KType *t) {
  if (t->copy) {
    for (int64_t i = 0; i < n; i++) t->copy(dst + i * t->size, src + i * t->size);
  } else if (n) {
    memcpy(dst, src, (size_t)(n * t->size));
  }
}

KVec k_vec_unique_slow(KVec v, const KType *t) {
  KVec n = k_vec_alloc(v->len, t->size);
  k_copy_range(n->data, v->data, v->len, t);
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
  if (extra <= v->cap - v->len) return;
  int64_t size = t->size ? t->size : 1;
  int64_t limit = (INT64_MAX - (int64_t)sizeof(KVecB)) / size;
  if (extra > limit - v->len) k_panic("vector too large", "");
  int64_t cap = v->cap > limit / 2 ? limit : v->cap * 2;
  if (cap < v->len + extra) cap = v->len + extra;
  v = k_realloc(v, (int64_t)sizeof(KVecB) + cap * size);
  v->cap = cap;
  *vp = v;
}

void k_vec_push(KVec *vp, const void *elem, const KType *t) {
  k_vec_reserve(vp, 1, t);
  KVec v = *vp;
  memcpy(v->data + v->len * t->size, elem, (size_t)t->size);
  v->len++;
}

void k_str_drop_elem(void *p) { k_str_drop(*(KStr *)p); }

/* Consecutive views often share a buffer after split/words/lines. Elements
   can have been replaced or moved since then, so inspect every live slot. */
static void k_drop_strings(KStr *parts, int64_t n) {
  for (int64_t i = 0; i < n;) {
    KStrB *buf = k_str_buf(&parts[i++]);
    if (!buf) continue;
    int64_t first = i - 1;
    while (i < n && k_str_buf(&parts[i]) == buf) i++;
    int64_t count = i - first;
    if (count == 1) k_str_drop(parts[first]);
    else if (atomic_fetch_sub_explicit(&buf->rc, count, memory_order_acq_rel) == count) free(buf);
  }
}

void k_vec_drop(KVec v, const KType *t) {
  if (v && k_rc_release(&v->rc)) {
    if (t->drop == k_str_drop_elem) k_drop_strings((KStr *)v->data, v->len);
    else if (t->drop)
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
  k_copy_range(v->data, s.p, s.n, t);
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
    k_copy_range(v->data, old->data, n, T);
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
    k_copy_range(v->data + v->len * T->size, other->data, n, T);
    k_vec_drop(other, T);
  }
  v->len += n;
}

/* In-place MSD radix sort. Flipping the sign bit orders signed values as
   unsigned digits. Each recursive level consumes one byte (at most eight). */
static unsigned k_digit(int64_t x, unsigned shift) {
  return (unsigned)((((uint64_t)x ^ (UINT64_C(1) << 63)) >> shift) & 255);
}

static void k_radix_i64(int64_t *a, int64_t n, unsigned shift) {
  if (n < 48) {
    for (int64_t i = 1; i < n; i++) {
      int64_t x = a[i], j = i;
      while (j && a[j - 1] > x) { a[j] = a[j - 1]; j--; }
      a[j] = x;
    }
    return;
  }
  int64_t end[256] = {0}, next[256];
  for (int64_t i = 0; i < n; i++) end[k_digit(a[i], shift)]++;
  if (end[k_digit(a[0], shift)] == n) {
    if (shift) k_radix_i64(a, n, shift - 8);
    return;
  }
  int64_t pos = 0;
  for (int b = 0; b < 256; b++) {
    next[b] = pos;
    pos += end[b];
    end[b] = pos;
  }
  for (unsigned b = 0; b < 256; b++) {
    while (next[b] < end[b]) {
      int64_t i = next[b], x = a[i];
      unsigned dest = k_digit(x, shift);
      int64_t j = next[dest]++;
      a[i] = a[j];
      a[j] = x;
    }
  }
  if (!shift) return;
  pos = 0;
  for (int b = 0; b < 256; b++) {
    if (end[b] - pos > 1) k_radix_i64(a + pos, end[b] - pos, shift - 8);
    pos = end[b];
  }
}

void k_sort_i64(KSlice s) {
  if (s.n < 2) return;
  int64_t *a = s.p;
  uint64_t diff = 0;
  for (int64_t i = 1; i < s.n; i++) diff |= (uint64_t)(a[i] ^ a[0]);
  if (!diff) return;
  unsigned shift = 0;
  while (diff >>= 8) shift += 8;
  k_radix_i64(a, s.n, shift);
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

/* Keep the low hash bits for probing and reserve zero for removed entries.
   Entry numbers use half-width storage until a table needs wider indices. */
static inline uint64_t k_live_hash(uint64_t h) { return h | (UINT64_C(1) << 63); }
static inline size_t k_index_width(int64_t n) { return n <= UINT32_MAX ? sizeof(uint32_t) : sizeof(int64_t); }
static inline void k_index_set(KMap m, int64_t s, int64_t value) {
  if (m->nidx <= UINT32_MAX) ((uint32_t *)m->idx)[s] = (uint32_t)value;
  else ((int64_t *)m->idx)[s] = value;
}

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
  m->idx = calloc((size_t)nidx, k_index_width(nidx));
  m->ent = k_alloc(cap * k_esz(K, V));
  if (!m->idx) k_panic("out of memory", "");
  return m;
}

static void k_map_reindex(KMap m, int64_t nidx, const KType *K, const KType *V) {
  if (m->nidx == nidx) {
    memset(m->idx, 0, (size_t)nidx * k_index_width(nidx));
  } else {
    free(m->idx);
    m->nidx = nidx;
    m->idx = calloc((size_t)nidx, k_index_width(nidx));
    if (!m->idx) k_panic("out of memory", "");
  }
  for (int64_t i = 0; i < m->used; i++) {
    uint8_t *e = k_ent(m, i, K, V);
    if (!*(uint64_t *)e) continue;
    uint64_t h = *(uint64_t *)e;
    int64_t s = (int64_t)(h & (uint64_t)(nidx - 1));
    while (k_index_get(m, s)) s = (s + 1) & (nidx - 1);
    k_index_set(m, s, i + 1);
  }
}

static void k_map_compact(KMap m, const KType *K, const KType *V) {
  int64_t esz = k_esz(K, V), j = 0;
  for (int64_t i = 0; i < m->used; i++) {
    uint8_t *e = m->ent + i * esz;
    if (!*(uint64_t *)e) continue;
    if (i != j) memcpy(m->ent + j * esz, e, (size_t)esz);
    j++;
  }
  m->used = j;
}

static int64_t k_map_slot(KMap m, const void *k, uint64_t h, const KType *K, const KType *V, int64_t *empty) {
  if (!m) return -1;
  int64_t s = (int64_t)(h & (uint64_t)(m->nidx - 1));
  for (;;) {
    int64_t e = k_index_get(m, s);
    if (!e) {
      if (empty) *empty = s;
      return -1;
    }
    uint8_t *p = k_ent(m, e - 1, K, V);
    if (*(uint64_t *)p == k_live_hash(h) && K->eq(p + k_koff(), k)) return e - 1;
    s = (s + 1) & (m->nidx - 1);
  }
}

void *k_map_find(KMap m, const void *k, const KType *K, const KType *V) {
  if (!m || m->len == 0) return NULL;
  int64_t i = k_map_slot(m, k, K->hash(k), K, V, NULL);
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
    if (!*(uint64_t *)e) continue;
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
  void *value = k_map_at(*m, k, K, V, l);
  if (atomic_load_explicit(&(*m)->rc, memory_order_acquire) == 1) return value;
  k_map_unique(m, K, V);
  return k_map_find(*m, k, K, V);
}

void *k_map_entry(KMap *mp, const void *k, const KType *K, const KType *V) {
  uint64_t h = K->hash(k);
  int64_t slot = -1;
  if (*mp) {
    k_map_unique(mp, K, V);
    int64_t i = k_map_slot(*mp, k, h, K, V, &slot);
    if (i >= 0) return k_ent(*mp, i, K, V) + k_voff(K, V);
  } else {
    *mp = k_map_alloc(4, K, V);
  }
  KMap m = *mp;
  if (m->used == m->cap) {
    slot = -1;
    if (m->len <= m->used / 2) {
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
  *(uint64_t *)e = k_live_hash(h);
  k_copy_elem(K, e + k_koff(), k);
  memset(e + k_voff(K, V), 0, (size_t)V->size);
  if (slot < 0) {
    slot = (int64_t)(h & (uint64_t)(m->nidx - 1));
    while (k_index_get(m, slot)) slot = (slot + 1) & (m->nidx - 1);
  }
  k_index_set(m, slot, i + 1);
  m->len++;
  return e + k_voff(K, V);
}

int64_t k_map_next(KMap m, int64_t i, const KType *K, const KType *V) {
  if (!m) return -1;
  for (; i < m->used; i++)
    if (*(uint64_t *)k_ent(m, i, K, V)) return i;
  return -1;
}

void *k_map_key(KMap m, int64_t i, const KType *K, const KType *V) { return k_ent(m, i, K, V) + k_koff(); }
void *k_map_val(KMap m, int64_t i, const KType *K, const KType *V) { return k_ent(m, i, K, V) + k_voff(K, V); }

void k_map_drop(KMap m, const KType *K, const KType *V) {
  if (!m || !k_rc_release(&m->rc)) return;
  int64_t esz = k_esz(K, V), voff = k_voff(K, V);
  for (int64_t i = 0; i < m->used; i++) {
    uint8_t *e = m->ent + i * esz;
    if (!*(uint64_t *)e) continue;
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
  *(uint64_t *)e = 0;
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
  int64_t i = k_map_slot(*self, k, K->hash(k), K, V, NULL);
  *(bool *)out = true;
  k_map_remove_at(*self, i, K, V, (uint8_t *)out + off);
}
KVec rt_Map_keys(KMap self, const KType *K, const KType *V, KLoc l) {
  (void)l;
  if (!k_map_len(self)) return NULL;
  KVec v = k_vec_new(self->len, K);
  for (int64_t i = k_map_next(self, 0, K, V); i >= 0; i = k_map_next(self, i + 1, K, V)) {
    k_copy_elem(K, v->data + v->len * K->size, k_map_key(self, i, K, V));
    v->len++;
  }
  return v;
}
KVec rt_Map_values(KMap self, const KType *K, const KType *V, KLoc l) {
  (void)l;
  if (!k_map_len(self)) return NULL;
  KVec v = k_vec_new(self->len, V);
  for (int64_t i = k_map_next(self, 0, K, V); i >= 0; i = k_map_next(self, i + 1, K, V)) {
    k_copy_elem(V, v->data + v->len * V->size, k_map_val(self, i, K, V));
    v->len++;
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
  int64_t i = k_map_slot(*self, x, T->hash(x), T, &k_type_unit0, NULL);
  k_map_remove_at(*self, i, T, &k_type_unit0, NULL);
  return true;
}
KVec rt_Set_items(KMap self, const KType *T, KLoc l) { return rt_Map_keys(self, T, &k_type_unit0, l); }

/* ------------------------------------------------------------------ Str functions */

static int64_t k_find(const uint8_t *h, int64_t hn, const uint8_t *n, int64_t nn) {
  if (nn == 0) return 0;
  if (nn > hn) return -1;
  if (nn == 1) {
    const uint8_t *at = memchr(h, *n, (size_t)hn);
    return at ? at - h : -1;
  }
#ifdef _WIN32
  const uint8_t *base = h;
  while (hn >= nn) {
    const uint8_t *at = memchr(h, *n, (size_t)(hn - nn + 1));
    if (!at) break;
    if (!memcmp(at, n, (size_t)nn)) return at - base;
    int64_t skip = at - h + 1;
    h += skip;
    hn -= skip;
  }
  return -1;
#else
  const void *r = memmem(h, (size_t)hn, n, (size_t)nn);
  return r ? (const uint8_t *)r - h : -1;
#endif
}

int64_t rt__str_find(KStr s, KStr sub, KLoc l) {
  (void)l;
  return k_find(k_str_data(&s), s.n, k_str_data(&sub), sub.n);
}
#if defined(__BYTE_ORDER__) && __BYTE_ORDER__ == __ORDER_LITTLE_ENDIAN__
#define K_WORDS 1
static inline uint64_t k_load8(const uint8_t *p) {
  uint64_t x;
  memcpy(&x, p, 8);
  return x;
}
/* The top bit of every byte of the result is set where that byte of x equals c. */
static inline uint64_t k_match8(uint64_t x, uint8_t c) {
  const uint64_t low = UINT64_C(0x7f7f7f7f7f7f7f7f);
  x ^= c * UINT64_C(0x0101010101010101);
  return ~(((x & low) + low) | x | low);
}
#endif

static int64_t k_count_byte(const uint8_t *p, int64_t n, uint8_t c) {
  int64_t count = 0, i = 0;
#ifdef __wasm__ /* native compilers vectorize the simple loop */
  for (; i + 8 <= n; i += 8) count += __builtin_popcountll(k_match8(k_load8(p + i), c));
#endif
  for (; i < n; i++) count += p[i] == c;
  return count;
}

int64_t rt_Str_count(KStr self, KStr sub, KLoc l) {
  if (sub.n == 0) k_panic("count of an empty string", l);
  if (sub.n > self.n) return 0;
  int64_t c = 0, i = 0;
  if (sub.n == 1) return k_count_byte(k_str_data(&self), self.n, k_str_data(&sub)[0]);
  for (int64_t k; (k = k_find(k_str_data(&self) + i, self.n - i, k_str_data(&sub), sub.n)) >= 0; i += k + sub.n) c++;
  return c;
}
/* Byte Levenshtein distance. Keep one row along the shorter dimension. */
int64_t rt_Str_edit_distance(KStr a, KStr b, KLoc l) {
  if (a.n < b.n) { KStr tmp = a; a = b; b = tmp; }
  const uint8_t *x = k_str_data(&a), *y = k_str_data(&b);
  int64_t m = a.n, n = b.n;
  while (n && *x == *y) { x++; y++; m--; n--; }
  while (n && x[m - 1] == y[n - 1]) { m--; n--; }
  if (!n) return m;
  if (n >= INT64_MAX / (int64_t)sizeof(int64_t)) k_panic("distance input too large", l);
  int64_t *row = k_alloc((n + 1) * (int64_t)sizeof(int64_t));
  for (int64_t j = 0; j <= n; j++) row[j] = j;
  for (int64_t i = 0; i < m; i++) {
    int64_t diagonal = i, left = i + 1;
    row[0] = left;
    for (int64_t j = 1; j <= n; j++) {
      int64_t above = row[j];
      int64_t change = diagonal + (x[i] != y[j - 1]);
      int64_t gap = 1 + (left < above ? left : above);
      row[j] = left = change < gap ? change : gap;
      diagonal = above;
    }
  }
  int64_t distance = row[n];
  free(row);
  return distance;
}

bool rt_Str_starts_with(KStr self, KStr p, KLoc l) {
  (void)l;
  return p.n <= self.n && (p.n == 0 || memcmp(k_str_data(&self), k_str_data(&p), (size_t)p.n) == 0);
}
bool rt_Str_ends_with(KStr self, KStr p, KLoc l) {
  (void)l;
  return p.n <= self.n && (p.n == 0 || memcmp(k_str_data(&self) + self.n - p.n, k_str_data(&p), (size_t)p.n) == 0);
}
static bool k_space(uint8_t c) { return c == ' ' || (c >= '\t' && c <= '\r'); }
KStr rt_Str_trim(KStr self, KLoc l) {
  int64_t a = 0, b = self.n;
  while (a < b && k_space(k_str_data(&self)[a])) a++;
  while (b > a && k_space(k_str_data(&self)[b - 1])) b--;
  return k_str_slice(self, a, b, l);
}

static const KType k_type_str_rt = {sizeof(KStr), 8, NULL, NULL, NULL, NULL, NULL, NULL, "Str"};

KVec rt_Str_split(KStr self, KStr sep, KLoc l) {
  if (!sep.n && !self.n) return NULL;
  // Exact sizing for byte splits avoids repeated growth on large delimited inputs.
  int64_t cap = !sep.n ? self.n : sep.n == 1 ? rt_Str_count(self, sep, l) + 1 : 4;
  KVec v = k_vec_new(cap, &k_type_str_rt);
  const uint8_t *p = k_str_data(&self), *delimiter = k_str_data(&sep);
  int64_t start = 0;
  if (!sep.n) {
    for (int64_t i = 0; i < self.n; i++) ((KStr *)v->data)[i] = k_str_view(self, i, 1);
    v->len = self.n;
  } else if (sep.n == 1) {
    KStr *part = (KStr *)v->data;
    const uint8_t c = *delimiter;
    int64_t i = 0;
#ifdef K_WORDS
    if (self.external) {
      for (; i + 8 <= self.n; i += 8) {
        for (uint64_t hit = k_match8(k_load8(p + i), c); hit; hit &= hit - 1) {
          int64_t at = i + (__builtin_ctzll(hit) >> 3);
          *part++ = (KStr){.b = self.b, .external = p + start, .n = at - start};
          start = at + 1;
        }
      }
    }
#endif
    for (; i < self.n; i++) {
      if (p[i] != c) continue;
      *part++ = k_str_view(self, start, i - start);
      start = i + 1;
    }
    *part++ = k_str_view(self, start, self.n - start);
    v->len = part - (KStr *)v->data;
  } else {
    for (;;) {
      int64_t i = k_find(p + start, self.n - start, delimiter, sep.n);
      if (v->len == v->cap) k_vec_reserve(&v, 1, &k_type_str_rt);
      ((KStr *)v->data)[v->len++] = k_str_view(self, start, i < 0 ? self.n - start : i);
      if (i < 0) break;
      start += i + sep.n;
    }
  }
  // As in k_collect_parts, retain all shared views together.
  KStrB *buf = k_str_buf(&self);
  if (buf) atomic_fetch_add_explicit(&buf->rc, v->len, memory_order_relaxed);
  return v;
}

/* Offsets, rather than pointers into a by-value KStr, keep inline text valid. */
static bool k_line_span(const uint8_t *p, int64_t n, int64_t *pos, int64_t *start, int64_t *end) {
  if (*pos >= n) return false;
  *start = *pos;
  const uint8_t *nl = memchr(p + *start, '\n', (size_t)(n - *start));
  *end = nl ? nl - p : n;
  *pos = nl ? *end + 1 : n;
  if (*end > *start && p[*end - 1] == '\r') (*end)--;
  return true;
}

static bool k_word_span(const uint8_t *p, int64_t n, int64_t *pos, int64_t *start, int64_t *end) {
  int64_t i = *pos;
  while (i < n && k_space(p[i])) i++;
  if (i == n) return false;
  *start = i++;
  while (i < n && !k_space(p[i])) i++;
  *pos = *end = i;
  return true;
}

bool k_next_line(KStr self, int64_t *pos, KStr *part) {
  int64_t start, end;
  if (!k_line_span(k_str_data(&self), self.n, pos, &start, &end)) return false;
  *part = k_str_view(self, start, end - start);
  return true;
}

bool k_next_word(KStr self, int64_t *pos, KStr *part) {
  int64_t start, end;
  if (!k_word_span(k_str_data(&self), self.n, pos, &start, &end)) return false;
  *part = k_str_view(self, start, end - start);
  return true;
}

int64_t k_count_words(KStr self) {
  if (!self.n) return 0;
  const uint8_t *p = k_str_data(&self);
  int64_t count = !k_space(p[0]);
  /* Adjacent pairs are independent, so the C compiler can vectorize this. */
  for (int64_t i = 1; i < self.n; i++) count += k_space(p[i - 1]) & !k_space(p[i]);
  return count;
}

int64_t k_count_lines(KStr self) {
  if (!self.n) return 0;
  return rt_Str_count(self, K_STR("\n", 1), "") + (k_str_data(&self)[self.n - 1] != '\n');
}

static KVec k_collect_parts(KStr self, bool lines) {
  KVec v = NULL;
  int64_t pos = 0, start, end;
  const uint8_t *p = k_str_data(&self);
  while (lines ? k_line_span(p, self.n, &pos, &start, &end)
               : k_word_span(p, self.n, &pos, &start, &end)) {
    if (!v || v->len == v->cap) k_vec_reserve(&v, 1, &k_type_str_rt);
    KStr *part = &((KStr *)v->data)[v->len++];
    *part = k_str_view(self, start, end - start);
  }
  /* All external views share the same buffer. Retain them in one operation. */
  KStrB *buf = k_str_buf(&self);
  if (v && buf) atomic_fetch_add_explicit(&buf->rc, v->len, memory_order_relaxed);
  return v;
}

KVec rt_Str_lines(KStr self, KLoc l) {
  (void)l;
  return k_collect_parts(self, true);
}

KVec rt_Str_words(KStr self, KLoc l) {
  (void)l;
  return k_collect_parts(self, false);
}

KStr rt_Str_upper(KStr self, KLoc l) {
  (void)l;
  KStr r = k_str_uninit(self.n);
  const uint8_t *src = k_str_data(&self);
  uint8_t *bytes = k_str_fresh_data(&r);
  for (int64_t i = 0; i < r.n; i++)
    bytes[i] = src[i] >= 'a' && src[i] <= 'z' ? src[i] - 32 : src[i];
  return r;
}
KStr rt_Str_lower(KStr self, KLoc l) {
  (void)l;
  KStr r = k_str_uninit(self.n);
  const uint8_t *src = k_str_data(&self);
  uint8_t *bytes = k_str_fresh_data(&r);
  for (int64_t i = 0; i < r.n; i++)
    bytes[i] = src[i] >= 'A' && src[i] <= 'Z' ? src[i] + 32 : src[i];
  return r;
}
KStr rt_Str_replace(KStr self, KStr from, KStr to, KLoc l) {
  if (from.n == 0) return k_str_copy(self);
  if (from.n == 1 && to.n == 1) {
    const uint8_t *src = k_str_data(&self);
    uint8_t before = *k_str_data(&from), after = *k_str_data(&to);
    if (before == after || !memchr(src, before, (size_t)self.n)) return k_str_copy(self);
    KStr out = k_str_uninit(self.n);
    uint8_t *dst = k_str_fresh_data(&out);
    for (int64_t i = 0; i < self.n; i++) dst[i] = src[i] == before ? after : src[i];
    return out;
  }
  KStr r = {0};
  int64_t start = 0;
  for (;;) {
    int64_t i = k_find(k_str_data(&self) + start, self.n - start, k_str_data(&from), from.n);
    if (i < 0) break;
    k_str_append(&r, k_str_data(&self) + start, i);
    k_str_append(&r, k_str_data(&to), to.n);
    start += i + from.n;
  }
  if (start == 0) return k_str_copy(self);
  k_str_append(&r, k_str_data(&self) + start, self.n - start);
  (void)l;
  return r;
}
KStr rt_Str_repeat(KStr self, int64_t n, KLoc l) {
  if (n < 0) k_panic("repeat count is negative", l);
  if (!n || !self.n) return (KStr){0};
  if (n == 1) return k_str_copy(self);
  if (n > (INT64_MAX - (int64_t)sizeof(KStrB)) / self.n) k_panic("string too large", l);
  KStr r = k_str_uninit(self.n * n);
  k_fill_bytes(k_str_fresh_data(&r), k_str_data(&self), self.n, n);
  return r;
}
/* Spaces and newlines around a number are ignored, as in input().int(). */
static const uint8_t *k_trim_num(const KStr *s, int64_t *n) {
  const uint8_t *p = k_str_data(s);
  *n = s->n;
  while (*n && k_space(p[*n - 1])) (*n)--;
  while (*n && k_space(*p)) { p++; (*n)--; }
  return p;
}

int64_t rt__str_int(KStr s, bool *ok, KLoc l) {
  (void)l;
  *ok = false;
  int64_t n;
  const uint8_t *p = k_trim_num(&s, &n);
  int64_t i = 0;
  bool neg = false;
  if (i < n && (p[i] == '-' || p[i] == '+')) {
    neg = p[i] == '-';
    i++;
  }
  if (i == n) return 0;
  // Up to 18 decimal digits always fit. Keep the general path for separators.
  if (n - i <= 18) {
    int64_t value = 0;
    for (int64_t j = i; j < n; j++) {
      unsigned digit = (unsigned)(p[j] - '0');
      if (digit > 9) goto general;
      value = value * 10 + digit;
    }
    *ok = true;
    return neg ? -value : value;
  }
general:;
  uint64_t v = 0;
  for (; i < n; i++) {
    uint8_t c = p[i];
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
  int64_t n;
  const uint8_t *p = k_trim_num(&s, &n);
  if (n == 0 || n > 400) return 0;
  char buf[402];
  memcpy(buf, p, (size_t)n);
  buf[n] = 0;
  if (k_space((uint8_t)buf[0])) return 0;
  char *end;
  double v = strtod(buf, &end);
  if (end != buf + n) return 0;
  *ok = true;
  return v;
}
static const KType k_type_u8_rt = {1, 1, NULL, NULL, NULL, NULL, NULL, NULL, "u8"};
KVec rt_Str_bytes(KStr self, KLoc l) {
  (void)l;
  if (self.n == 0) return NULL;
  KVec v = k_vec_new(self.n, &k_type_u8_rt);
  memcpy(v->data, k_str_data(&self), (size_t)self.n);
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

#ifndef __wasi__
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

#endif

/* ------------------------------------------------------------------ io, os, fs, time */

void rt__out(int64_t fd, KStr s, KLoc l) {
  (void)l;
  FILE *f = fd == 2 ? stderr : stdout;
  if (fd == 2) fflush(stdout);
  fwrite(k_str_data(&s), 1, (size_t)s.n, f);
#ifdef _WIN32
  /* the Windows C library has no line buffering */
  if (fd != 2 && k_tty_out) fflush(stdout);
#endif
}

/* Keep each line atomic with respect to other writers, without building a second
   heap string just to append a newline. */
void k_print_str(int64_t fd, KStr s) {
  uint8_t buf[256];
  if (s.n < (int64_t)sizeof buf) {
    if (s.n) memcpy(buf, k_str_data(&s), (size_t)s.n);
    buf[s.n] = '\n';
    rt__out(fd, K_STR(buf, s.n + 1), "");
    return;
  }
  FILE *f = fd == 2 ? stderr : stdout;
  if (fd == 2) fflush(stdout);
#ifdef _WIN32
  _lock_file(f);
#else
  flockfile(f);
#endif
  fwrite(k_str_data(&s), 1, (size_t)s.n, f);
  fputc('\n', f);
#ifdef _WIN32
  _unlock_file(f);
  if (fd != 2 && k_tty_out) fflush(stdout);
#else
  funlockfile(f);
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
  return k_str_from_c(strerror(k_native_errno(code)));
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
  if (s.n > 0 && k_str_data(&s)[s.n - 1] == '\r') s.n--;
  return s;
}

/* Use the remaining regular file size as a hint, never as an EOF condition.
   Limit speculative allocation for sparse or changing files. */
static KStr k_read_stream(FILE *f) {
  KStr s = {0};
#ifndef _WIN32
  struct stat info;
  if (!fstat(fileno(f), &info) && S_ISREG(info.st_mode) && info.st_size > 65536) {
    off_t pos = ftello(f);
    if (pos >= 0 && pos < info.st_size) {
      int64_t hint = info.st_size - pos;
      if (hint > 64 * 1024 * 1024) hint = 64 * 1024 * 1024;
      s = k_str_with_cap(hint);
      s.n = s.b->len = (int64_t)fread(s.b->data, 1, (size_t)hint, f);
      if (ferror(f) || feof(f)) return s;
    }
  }
#endif
  char buf[65536];
  size_t n;
  while ((n = fread(buf, 1, sizeof buf, f)) > 0) k_str_append(&s, buf, (int64_t)n);
  return s;
}

KStr rt_io_read_all(KLoc l) {
  (void)l;
  k_before_block();
  return k_read_stream(stdin);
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

/* `keel wasm` leaves file access out of programs that never use it. */
#ifndef K_NO_FS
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
#ifndef __wasi__
#define k_fopen fopen
#endif
#define k_remove remove
#endif

static KStr k_read_file(KStr path, int64_t *err) {
  char *c = k_cstr(path);
  FILE *f = k_fopen(c, "rb");
  free(c);
  *err = 0;
  if (!f) {
    *err = k_errno(errno);
    return (KStr){0};
  }
  KStr s = k_read_stream(f);
  if (ferror(f)) *err = k_errno(errno ? errno : EIO);
  fclose(f);
  return s;
}

KStr rt_fs__read(KStr path, int64_t *err, KLoc l) {
  (void)l;
  KStr s = k_read_file(path, err);
  if (!*err && !k_utf8_valid(k_str_data(&s), s.n)) {
    k_str_drop(s);
    *err = k_errno(EILSEQ);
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
    *err = k_errno(errno);
    return;
  }
  if (n && fwrite(p, 1, (size_t)n, f) != (size_t)n) *err = k_errno(errno ? errno : EIO);
  if (fclose(f) != 0 && !*err) *err = k_errno(errno);
}

void rt_fs__write(KStr path, KStr data, bool append, int64_t *err, KLoc l) {
  (void)l;
  k_write_file(path, k_str_data(&data), data.n, append ? "ab" : "wb", err);
}

KVec rt_fs__read_bytes(KStr path, int64_t *err, KLoc l) {
  (void)l;
  KStr s = k_read_file(path, err);
  KVec v = NULL;
  if (!*err && s.n) {
    v = k_vec_new(s.n, &k_type_u8_rt);
    memcpy(v->data, k_str_data(&s), (size_t)s.n);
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
  *err = k_remove(c) == 0 ? 0 : k_errno(errno);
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
    *err = k_errno(errno);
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
#endif /* K_NO_FS */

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

KStr rt_fmt_base64(KStr s, KLoc l) {
  static const char alphabet[] = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
  if (s.n > (INT64_MAX - (int64_t)sizeof(KStrB)) / 4 * 3) k_panic("string too large", l);
  KStr out = k_str_uninit((s.n + 2) / 3 * 4);
  uint8_t *dst = k_str_fresh_data(&out);
  const uint8_t *src = k_str_data(&s);
  int64_t i = 0;
#if defined(__aarch64__) && defined(__ARM_NEON)
  // Deinterleave 16 triples. Each table lookup translates one six-bit digit.
  uint8x16x4_t table = vld1q_u8_x4((const uint8_t *)alphabet);
  uint8x16_t mask = vdupq_n_u8(63);
  for (; i + 48 <= s.n; i += 48, dst += 64) {
    uint8x16x3_t x = vld3q_u8(src + i);
    uint8x16x4_t y;
    y.val[0] = vqtbl4q_u8(table, vshrq_n_u8(x.val[0], 2));
    y.val[1] = vqtbl4q_u8(table, vandq_u8(mask, vsriq_n_u8(vshlq_n_u8(x.val[0], 4), x.val[1], 4)));
    y.val[2] = vqtbl4q_u8(table, vandq_u8(mask, vsriq_n_u8(vshlq_n_u8(x.val[1], 2), x.val[2], 6)));
    y.val[3] = vqtbl4q_u8(table, vandq_u8(mask, x.val[2]));
    vst4q_u8(dst, y);
  }
#elif defined(K_WORDS)
  // Six bytes at a time: spread two triples into eight 6-bit digits, one per byte, then
  // turn the digits into characters by adding the offset of each alphabet range.
  for (; i + 8 <= s.n; i += 6, dst += 8) {
    const uint64_t ones = UINT64_C(0x0101010101010101);
    uint64_t x = k_load8(src + i);
    x = (x & 0xffffff) | (x << 8 & UINT64_C(0xffffff00000000));
    x = (x >> 2 & UINT64_C(0x0000003f0000003f)) | (x << 12 & UINT64_C(0x0000300000003000)) |
        (x >> 4 & UINT64_C(0x00000f0000000f00)) | (x << 10 & UINT64_C(0x003c0000003c0000)) |
        (x >> 6 & UINT64_C(0x0003000000030000)) | (x << 8 & UINT64_C(0x3f0000003f000000));
#define K_FROM(digit) (((x + (128 - (digit)) * ones) >> 7) & ones) /* 1 in bytes >= digit */
    uint64_t y = x + 'A' * ones + K_FROM(26) * 6 - K_FROM(52) * 75 - K_FROM(62) * 15 + K_FROM(63) * 3;
#undef K_FROM
    memcpy(dst, &y, 8);
  }
#endif
  for (; i + 3 <= s.n; i += 3, dst += 4) {
    uint32_t v = (src[i] << 16) | (src[i + 1] << 8) | src[i + 2];
    dst[0] = alphabet[v >> 18];
    dst[1] = alphabet[(v >> 12) & 63];
    dst[2] = alphabet[(v >> 6) & 63];
    dst[3] = alphabet[v & 63];
  }
  if (i < s.n) {
    bool pair = i + 1 < s.n;
    uint32_t v = (src[i] << 8) | (pair ? src[i + 1] : 0);
    dst[0] = alphabet[v >> 10];
    dst[1] = alphabet[(v >> 4) & 63];
    dst[2] = pair ? alphabet[(v & 15) << 2] : '=';
    dst[3] = '=';
  }
  return out;
}

/* Write padding and the original bytes directly into their final positions. */
static KStr k_pad(KStr s, int64_t width, uint8_t fill, bool left, KLoc l) {
  if (width <= s.n) return k_str_copy(s);
  if (width > INT64_MAX - (int64_t)sizeof(KStrB)) k_panic("string too large", l);
  KStr out = k_str_uninit(width);
  uint8_t *p = k_str_fresh_data(&out);
  int64_t gap = width - s.n;
  memset(p + (left ? 0 : s.n), fill, (size_t)gap);
  if (s.n) memcpy(p + (left ? gap : 0), k_str_data(&s), (size_t)s.n);
  return out;
}

KStr rt_fmt_pad(KStr s, int64_t width, KLoc l) { return k_pad(s, width, ' ', false, l); }
KStr rt_fmt_lpad(KStr s, int64_t width, KLoc l) { return k_pad(s, width, ' ', true, l); }
KStr rt_fmt_zpad(KStr s, int64_t width, KLoc l) { return k_pad(s, width, '0', true, l); }

KStr rt_fmt_hex(int64_t n, KLoc l) {
  (void)l;
  // Byte formatting fits inline. Avoid the backwards loop and variable-size copy.
  if ((uint64_t)n <= 255) {
    static const char hex[] = "0123456789abcdef";
    if (n < 16) return (KStr){.small = {hex[n]}, .n = 1};
    return (KStr){.small = {hex[n >> 4], hex[n & 15]}, .n = 2};
  }
  char buf[17], *end = buf + sizeof buf;
  char *p = k_digits(end, n < 0 ? 0 - (uint64_t)n : (uint64_t)n, 16, n < 0);
  return k_str_from(p, end - p);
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
double rt_math_tan(double x, KLoc l) { (void)l; return tan(x); }
double rt_math_asin(double x, KLoc l) { (void)l; return asin(x); }
double rt_math_acos(double x, KLoc l) { (void)l; return acos(x); }
double rt_math_atan(double x, KLoc l) { (void)l; return atan(x); }
double rt_math_log2(double x, KLoc l) { (void)l; return log2(x); }
double rt_math_log10(double x, KLoc l) { (void)l; return log10(x); }
double rt_math_atan2(double y, double x, KLoc l) { (void)l; return atan2(y, x); }

#ifndef __wasi__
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

#endif /* native test runner */
