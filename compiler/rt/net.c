/* Keel runtime: TCP sockets (std module tcp; http is written in Keel on top of it). */
#define _GNU_SOURCE
#include "keel.h"

#include <errno.h>
#include <stdio.h>
#ifdef _WIN32
#define WIN32_LEAN_AND_MEAN
#include <winsock2.h>
#include <ws2tcpip.h>
#include <pthread.h>

/* Winsock: errors come from WSAGetLastError; the common ones map to errno values. */
static int64_t k_neterr(void) {
  int e = WSAGetLastError();
  switch (e) {
    case WSAEACCES: return EACCES;
    case WSAETIMEDOUT: return 110; /* what _ioerr expects for Timeout */
    default: return e;
  }
}
#define K_NET_INTR WSAEINTR
#define K_NET_ABORTED WSAECONNABORTED
#define K_NET_REFUSED WSAECONNREFUSED
#define close closesocket

static void k_wsa_start(void) {
  WSADATA d;
  WSAStartup(MAKEWORD(2, 2), &d);
}
static void k_net_init(void) {
  static pthread_once_t once = PTHREAD_ONCE_INIT;
  pthread_once(&once, k_wsa_start);
}
#else
#include <arpa/inet.h>
#include <netdb.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <signal.h>
#include <sys/socket.h>
#include <unistd.h>

static int64_t k_neterr(void) { return errno == ETIMEDOUT ? 110 : errno; }
#define K_NET_INTR EINTR
#define K_NET_ABORTED ECONNABORTED
#define K_NET_REFUSED ECONNREFUSED

static void k_net_init(void) {
  static _Atomic int done = 0;
  if (!atomic_exchange(&done, 1)) signal(SIGPIPE, SIG_IGN);
}
#endif
#ifndef MSG_NOSIGNAL
#define MSG_NOSIGNAL 0 /* SIGPIPE is ignored by k_net_init */
#endif

void k_conn_drop(KConn c) {
  if (c.fd1) close((int)(c.fd1 - 1));
}

void k_listener_drop(KListener l) {
  if (l.fd1) close((int)(l.fd1 - 1));
}

KListener rt_tcp__listen(int64_t port, int64_t *err, KLoc l) {
  (void)l;
  k_net_init();
  *err = 0;
  int fd = socket(AF_INET6, SOCK_STREAM, 0);
  bool v6 = fd >= 0;
  if (!v6) fd = socket(AF_INET, SOCK_STREAM, 0);
  if (fd < 0) {
    *err = k_neterr();
    return (KListener){0};
  }
  int one = 1;
#ifdef _WIN32
  /* on Windows SO_REUSEADDR would let another process take the port over */
  setsockopt(fd, SOL_SOCKET, SO_EXCLUSIVEADDRUSE, (const char *)&one, sizeof one);
#else
  setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &one, sizeof one);
#endif
  int rc;
  if (v6) {
    int zero = 0;
    setsockopt(fd, IPPROTO_IPV6, IPV6_V6ONLY, (const void *)&zero, sizeof zero);
    struct sockaddr_in6 a = {0};
    a.sin6_family = AF_INET6;
    a.sin6_port = htons((uint16_t)port);
    a.sin6_addr = in6addr_any;
    rc = bind(fd, (struct sockaddr *)&a, sizeof a);
  } else {
    struct sockaddr_in a = {0};
    a.sin_family = AF_INET;
    a.sin_port = htons((uint16_t)port);
    a.sin_addr.s_addr = htonl(INADDR_ANY);
    rc = bind(fd, (struct sockaddr *)&a, sizeof a);
  }
  if (rc != 0 || listen(fd, 128) != 0) {
    *err = k_neterr();
    close(fd);
    return (KListener){0};
  }
  return (KListener){fd + 1};
}

KConn rt_tcp__connect(KStr host, int64_t port, int64_t *err, KLoc l) {
  (void)l;
  k_net_init();
  *err = 0;
  char *h = k_cstr(host);
  char ps[16];
  snprintf(ps, sizeof ps, "%lld", (long long)port);
  struct addrinfo hints = {0}, *res = NULL;
  hints.ai_family = AF_UNSPEC;
  hints.ai_socktype = SOCK_STREAM;
  int g = getaddrinfo(h, ps, &hints, &res);
  free(h);
  if (g != 0) {
    *err = ENOENT;
    return (KConn){0};
  }
  int fd = -1;
  for (struct addrinfo *a = res; a; a = a->ai_next) {
    fd = socket(a->ai_family, a->ai_socktype, a->ai_protocol);
    if (fd < 0) continue;
    k_before_block();
    if (connect(fd, a->ai_addr, a->ai_addrlen) == 0) break;
    *err = k_neterr();
    close(fd);
    fd = -1;
  }
  freeaddrinfo(res);
  if (fd < 0) {
    if (!*err) *err = K_NET_REFUSED;
    return (KConn){0};
  }
  *err = 0;
  int one = 1;
  setsockopt(fd, IPPROTO_TCP, TCP_NODELAY, (const void *)&one, sizeof one);
  return (KConn){fd + 1};
}

KConn rt_Listener__accept(KListener *self, int64_t *err, KLoc l) {
  (void)l;
  *err = 0;
  if (!self->fd1) {
    *err = EBADF;
    return (KConn){0};
  }
  for (;;) {
    k_before_block();
    int fd = accept((int)(self->fd1 - 1), NULL, NULL);
    if (fd >= 0) {
      int one = 1;
      setsockopt(fd, IPPROTO_TCP, TCP_NODELAY, (const void *)&one, sizeof one);
      return (KConn){fd + 1};
    }
    int64_t e = k_neterr();
    if (e == K_NET_INTR || e == K_NET_ABORTED) continue;
    *err = e;
    return (KConn){0};
  }
}

KStr rt_Conn__read(KConn *self, int64_t max, int64_t *err, KLoc l) {
  *err = 0;
  if (max <= 0) k_panic("read size must be positive", l);
  if (!self->fd1) {
    *err = EBADF;
    return (KStr){0};
  }
  KStr s = k_str_with_cap(max);
  for (;;) {
    k_before_block();
    ssize_t n = recv((int)(self->fd1 - 1), (void *)s.b->data, (size_t)max, 0);
    if (n >= 0) {
      s.b->len = s.n = n;
      if (n == 0) {
        k_str_drop(s);
        return (KStr){0};
      }
      return s;
    }
    int64_t e = k_neterr();
    if (e == K_NET_INTR) continue;
    *err = e;
    k_str_drop(s);
    return (KStr){0};
  }
}

void rt_Conn__write(KConn *self, KStr data, int64_t *err, KLoc l) {
  (void)l;
  *err = 0;
  if (!self->fd1) {
    *err = EBADF;
    return;
  }
  int64_t off = 0;
  while (off < data.n) {
    ssize_t n = send((int)(self->fd1 - 1), (const void *)(data.p + off), (size_t)(data.n - off), MSG_NOSIGNAL);
    if (n < 0) {
      int64_t e = k_neterr();
      if (e == K_NET_INTR) continue;
      *err = e;
      return;
    }
    off += n;
  }
}
