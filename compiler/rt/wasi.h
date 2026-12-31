/* WASI Preview 1 support for core.c: small unlocked streams with the stdio names core.c
 * uses, and a compact allocator. WASI programs are single-threaded. */
#ifndef KEEL_WASI_H
#define KEEL_WASI_H
#include <fcntl.h>

/* prelude's _ioerr matches the errno numbers native systems share. */
static int64_t k_errno(int e) {
  switch (e) {
  case ENOENT: return 2;
  case EPERM: case ENOTCAPABLE: return 1;
  case EACCES: return 13;
  case ETIMEDOUT: return 110;
  default: return 1000 + e;
  }
}
static int k_native_errno(int64_t e) { return e == 2 ? ENOENT : e == 1 ? EPERM : e == 13 ? EACCES : e == 110 ? ETIMEDOUT : (int)(e - 1000); }

typedef struct KFile {
  int fd;
  bool err, eof;
  uint32_t pos, n; /* stdin: unread bytes are buf[pos..n]; stdout: pending bytes are buf[0..n] */
  uint32_t cap;
  bool line;
  uint8_t *buf;
} KFile;

static uint8_t k_in_buf[8192], k_out_buf[16384];
static KFile k_in = {.fd = 0, .cap = sizeof k_in_buf, .buf = k_in_buf};
static KFile k_out = {.fd = 1, .cap = sizeof k_out_buf, .buf = k_out_buf};
static KFile k_err = {.fd = 2};

static size_t k_fd_write(KFile *f, const uint8_t *p, size_t n) {
  size_t done = 0;
  while (done < n) {
    ssize_t w = write(f->fd, p + done, n - done);
    if (w < 0 && errno == EINTR) continue;
    if (w <= 0) {
      f->err = true;
      break;
    }
    done += (size_t)w;
  }
  return done;
}
static int k_fflush(KFile *f) {
  if (f->n && f->fd) {
    k_fd_write(f, f->buf, f->n);
    f->n = 0;
  }
  return 0;
}
static size_t k_fwrite(const void *p, size_t n, KFile *f) {
  if (n > f->cap - f->n) k_fflush(f);
  if (n > f->cap) return k_fd_write(f, p, n);
  if (n) memcpy(f->buf + f->n, p, n);
  f->n += (uint32_t)n;
  if (f->line && n && ((const uint8_t *)p)[n - 1] == '\n') k_fflush(f);
  return n;
}
static size_t k_fread(void *p, size_t n, KFile *f) {
  size_t done = f->n - f->pos;
  if (done > n) done = n;
  if (done) memcpy(p, f->buf + f->pos, done);
  f->pos += (uint32_t)done;
  while (done < n && !f->eof && !f->err) {
    ssize_t r = read(f->fd, (uint8_t *)p + done, n - done);
    if (r < 0 && errno == EINTR) continue;
    if (r < 0) f->err = true;
    else if (r == 0) f->eof = true;
    else done += (size_t)r;
  }
  return done;
}
static int k_getchar(void) {
  if (k_in.pos == k_in.n) {
    ssize_t r;
    do r = read(0, k_in_buf, sizeof k_in_buf);
    while (r < 0 && errno == EINTR);
    if (r <= 0) return EOF;
    k_in.pos = 0;
    k_in.n = (uint32_t)r;
  }
  return k_in_buf[k_in.pos++];
}
static inline off_t k_ftello(KFile *f) {
  off_t at = lseek(f->fd, 0, SEEK_CUR);
  return at < 0 ? at : at - (off_t)(f->n - f->pos);
}
#ifndef K_NO_FS
static KFile *k_fopen(const char *path, const char *mode) {
  int flags = *mode == 'r' ? O_RDONLY : O_WRONLY | O_CREAT | (*mode == 'a' ? O_APPEND : O_TRUNC);
  int fd = open(path, flags, 0666);
  if (fd < 0) return NULL;
  KFile *f = calloc(1, sizeof *f);
  if (f) f->fd = fd;
  else close(fd);
  return f;
}
static int k_fclose(KFile *f) {
  int r = close(f->fd);
  free(f);
  return r;
}
#define fclose k_fclose
#endif

#undef stdin
#undef stdout
#undef stderr
#undef getchar
#undef feof
#undef ferror
#undef fileno
#define FILE KFile
#define stdin (&k_in)
#define stdout (&k_out)
#define stderr (&k_err)
#define fflush k_fflush
#define fwrite(p, size, n, f) k_fwrite(p, (size) * (n), f)
#define fread(p, size, n, f) k_fread(p, (size) * (n), f)
#define fputs(s, f) k_fwrite(s, strlen(s), f)
#define fputc(c, f) k_fwrite(&(uint8_t){(uint8_t)(c)}, 1, f)
#define getchar k_getchar
#define feof(f) ((f)->eof)
#define ferror(f) ((f)->err)
#define fileno(f) ((f)->fd)
#define ftello k_ftello
#define flockfile(f) ((void)0)
#define funlockfile(f) ((void)0)

#ifdef K_NO_ARGS
/* The program never reads its arguments, so do not import and copy them. */
int main(int argc, char **argv);
int __main_void(void) { return main(0, NULL); }
#endif

/* Replaces libc's allocator, which is larger than most programs and clears memory that is
   already zero. Size classes with free lists over linear memory: four classes per doubling,
   so rounding wastes at most a quarter. A freed block serves later requests of at least half
   its size; blocks are never split or merged. Payloads are 16-byte aligned, with an 8-byte
   header directly before them. */
typedef struct KBlk {
  uint32_t units; /* block size including the header, in 16-byte units */
  uint32_t bin;
} KBlk;
extern uint8_t __heap_base;
static uintptr_t k_heap;
static void *k_bins[128 + 4];

static KBlk k_blk_for(size_t n) {
  uint32_t u = (uint32_t)((n + sizeof(KBlk) + 15) >> 4);
  if (u <= 8) return (KBlk){u, u};
  uint32_t v = u - 1, sh = 29 - (uint32_t)__builtin_clz(v);
  return (KBlk){((v >> sh) + 1) << sh, 1 + 4 * sh + (v >> sh)};
}
/* Moves the end of the heap to `end`, growing memory when needed. */
static bool k_heap_to(uint64_t end) {
  uint64_t have = (uint64_t)__builtin_wasm_memory_size(0) << 16;
  if (end > UINT32_MAX) return false;
  if (end > have) {
    size_t need = (size_t)((end - have + 65535) >> 16);
    if ((need >= 16 || __builtin_wasm_memory_grow(0, 16) == SIZE_MAX) && __builtin_wasm_memory_grow(0, need) == SIZE_MAX) return false;
  }
  k_heap = (uintptr_t)end;
  return true;
}
static void *k_take(size_t n, bool zero) {
  if (n > INT32_MAX) return NULL;
  KBlk b = k_blk_for(n);
  uint32_t last = b.bin + (b.bin < 4 ? b.bin : 4);
  for (uint32_t bin = b.bin; bin <= last; bin++) {
    void *p = k_bins[bin];
    if (!p) continue;
    k_bins[bin] = *(void **)p;
    if (zero) memset(p, 0, n);
    return p;
  }
  if (!k_heap) k_heap = ((uintptr_t)&__heap_base + 15) & ~(uintptr_t)15;
  uintptr_t at = k_heap;
  /* Fresh linear memory is already zero. */
  if (!k_heap_to((uint64_t)at + ((uint64_t)b.units << 4) + (at & 8 ? 0 : 8))) return NULL;
  if (!(at & 8)) at += 8;
  *(KBlk *)at = b;
  return (void *)(at + sizeof(KBlk));
}
void *malloc(size_t n) { return k_take(n, false); }
void *calloc(size_t a, size_t b) {
  size_t n;
  return __builtin_mul_overflow(a, b, &n) ? NULL : k_take(n, true);
}
void free(void *p) {
  if (!p) return;
  KBlk *b = (KBlk *)p - 1;
  *(void **)p = k_bins[b->bin];
  k_bins[b->bin] = p;
}
void *realloc(void *p, size_t n) {
  if (!p) return malloc(n);
  if (n > INT32_MAX) return NULL;
  KBlk *b = (KBlk *)p - 1;
  uint64_t cap = (uint64_t)b->units << 4;
  if (n + sizeof(KBlk) <= cap) return p;
  if ((uintptr_t)b + cap == k_heap) {
    KBlk next = k_blk_for(n);
    if (!k_heap_to((uint64_t)(uintptr_t)b + ((uint64_t)next.units << 4))) return NULL;
    *b = next;
    return p;
  }
  void *q = malloc(n);
  if (q) {
    memcpy(q, p, (size_t)cap - sizeof(KBlk));
    free(p);
  }
  return q;
}
#endif
