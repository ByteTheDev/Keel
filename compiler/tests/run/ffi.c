/* C side of ffi.kl: compiled and linked automatically (sibling of the .kl file). */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

int64_t sum_i64(const int64_t *xs, int64_t n) {
  int64_t t = 0;
  for (int64_t i = 0; i < n; i++) t += xs[i];
  return t;
}

/* writes "<name>=<value>" into buf (at most cap bytes); returns the length written */
int64_t render(uint8_t *buf, int64_t cap, const char *name, int64_t value) {
  int n = snprintf((char *)buf, (size_t)cap, "%s=%lld", name, (long long)value);
  return n < cap ? n : cap - 1;
}

const char *maybe_name(int64_t i) { return i == 1 ? "one" : NULL; }

typedef struct { int64_t count; } Counter;
void *counter_new(void) { return calloc(1, sizeof(Counter)); }
int64_t counter_bump(void *c, int64_t by) { return ((Counter *)c)->count += by; }
void counter_free(void *c) { free(c); }
