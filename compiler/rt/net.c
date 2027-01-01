/* Keel runtime: TCP sockets (std module tcp; http is written in Keel on top of it). */
#define _GNU_SOURCE
#include "keel.h"

#include <limits.h>
#include <errno.h>
#include <stdio.h>
#ifdef _WIN32
#define WIN32_LEAN_AND_MEAN
#include <winsock2.h>
#include <ws2tcpip.h>
typedef SOCKET KSocket;
#define K_CLOSE closesocket
#define K_ERROR() k_neterr()
#define K_INTR WSAEINTR
#define K_ABORTED WSAECONNABORTED
#define K_REFUSED WSAECONNREFUSED

/* Winsock errors; the ones _ioerr knows by number become errno values. */
static int64_t k_neterr(void) {
  int e = WSAGetLastError();
  switch (e) {
    case WSAEACCES: return EACCES;
    case WSAETIMEDOUT: return 110; /* what _ioerr expects for Timeout */
    case WSAEWOULDBLOCK: return 110; /* a send/recv timeout on Windows */
    default: return e;
  }
}

static INIT_ONCE once = INIT_ONCE_STATIC_INIT;
static BOOL CALLBACK start_winsock(PINIT_ONCE o, PVOID arg, PVOID *ctx) {
  (void)o, (void)arg, (void)ctx;
  WSADATA data;
  return WSAStartup(MAKEWORD(2, 2), &data) == 0;
}
static void k_net_init(void) {
  if (!InitOnceExecuteOnce(&once, start_winsock, NULL, NULL)) k_panic("Winsock initialization failed", "");
}
#else
typedef int KSocket;
#define INVALID_SOCKET (-1)
#define K_CLOSE close
#define K_ERROR() k_neterr()
#define K_INTR EINTR
#define K_ABORTED ECONNABORTED
#define K_REFUSED ECONNREFUSED
#include <arpa/inet.h>
#include <netdb.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <signal.h>
#include <sys/socket.h>
#include <sys/time.h>
#include <unistd.h>

static int64_t k_neterr(void) {
  int e = errno;
  if (e == ETIMEDOUT || e == EAGAIN || e == EWOULDBLOCK) return 110;
  return e;
}

static void k_net_init(void) {
  static _Atomic int done = 0;
  if (!atomic_exchange(&done, 1)) signal(SIGPIPE, SIG_IGN);
}
#endif
#ifndef MSG_NOSIGNAL
#define MSG_NOSIGNAL 0 /* SIGPIPE is ignored by k_net_init */
#endif

void k_conn_drop(KConn c) {
  if (c.fd1) K_CLOSE((KSocket)(c.fd1 - 1));
}

void k_listener_drop(KListener l) {
  if (l.fd1) K_CLOSE((KSocket)(l.fd1 - 1));
}

// Listens on port, on every interface, or on 127.0.0.1 only when local is set.
static KListener k_listen(int64_t port, bool local, int64_t backlog, int64_t *err) {
  k_net_init();
  *err = 0;
  // a local listener is IPv4 127.0.0.1: clients name it by that address
  KSocket fd = local ? INVALID_SOCKET : socket(AF_INET6, SOCK_STREAM, 0);
  bool v6 = fd != INVALID_SOCKET;
  if (!v6) fd = socket(AF_INET, SOCK_STREAM, 0);
  if (fd == INVALID_SOCKET) {
    *err = K_ERROR();
    return (KListener){0};
  }
  int one = 1;
#ifdef _WIN32
  setsockopt(fd, SOL_SOCKET, SO_EXCLUSIVEADDRUSE, (const char *)&one, sizeof one);
#else
  setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, (const char *)&one, sizeof one);
#endif
  int rc;
  if (v6) {
    int zero = 0;
    setsockopt(fd, IPPROTO_IPV6, IPV6_V6ONLY, (const char *)&zero, sizeof zero);
    struct sockaddr_in6 a = {0};
    a.sin6_family = AF_INET6;
    a.sin6_port = htons((uint16_t)port);
    a.sin6_addr = in6addr_any;
    rc = bind(fd, (struct sockaddr *)&a, sizeof a);
  } else {
    struct sockaddr_in a = {0};
    a.sin_family = AF_INET;
    a.sin_port = htons((uint16_t)port);
    a.sin_addr.s_addr = htonl(local ? INADDR_LOOPBACK : INADDR_ANY);
    rc = bind(fd, (struct sockaddr *)&a, sizeof a);
  }
  int bl = backlog < 1 ? 128 : backlog > 4096 ? 4096 : (int)backlog;
  if (rc != 0 || listen(fd, bl) != 0) {
    *err = K_ERROR();
    K_CLOSE(fd);
    return (KListener){0};
  }
  return (KListener){fd + 1};
}

KListener rt_tcp__listen(int64_t port, int64_t *err, KLoc l) {
  (void)l;
  return k_listen(port, false, 128, err);
}

KListener rt_tcp__listen_local(int64_t port, int64_t *err, KLoc l) {
  (void)l;
  return k_listen(port, true, 128, err);
}

KListener rt_tcp__listen_opts(int64_t port, int64_t local, int64_t backlog, int64_t *err, KLoc l) {
  (void)l;
  return k_listen(port, local != 0, backlog, err);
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
  KSocket fd = INVALID_SOCKET;
  for (struct addrinfo *a = res; a; a = a->ai_next) {
    fd = socket(a->ai_family, a->ai_socktype, a->ai_protocol);
    if (fd == INVALID_SOCKET) continue;
    k_before_block();
    if (connect(fd, a->ai_addr, a->ai_addrlen) == 0) break;
    *err = K_ERROR();
    K_CLOSE(fd);
    fd = INVALID_SOCKET;
  }
  freeaddrinfo(res);
  if (fd == INVALID_SOCKET) {
    if (!*err) *err = K_REFUSED;
    return (KConn){0};
  }
  *err = 0;
  int one = 1;
  setsockopt(fd, IPPROTO_TCP, TCP_NODELAY, (const char *)&one, sizeof one);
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
    KSocket fd = accept((KSocket)(self->fd1 - 1), NULL, NULL);
    if (fd != INVALID_SOCKET) {
      int one = 1;
      setsockopt(fd, IPPROTO_TCP, TCP_NODELAY, (const char *)&one, sizeof one);
      return (KConn){fd + 1};
    }
    if (K_ERROR() == K_INTR || K_ERROR() == K_ABORTED) continue;
    *err = K_ERROR();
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
    ssize_t n = recv((KSocket)(self->fd1 - 1), (char *)s.b->data, max > INT_MAX ? INT_MAX : (int)max, 0);
    if (n >= 0) {
      s.b->len = s.n = n;
      if (n == 0) {
        k_str_drop(s);
        return (KStr){0};
      }
      return s;
    }
    if (K_ERROR() == K_INTR) continue;
    *err = K_ERROR();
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
    ssize_t n = send((KSocket)(self->fd1 - 1), (const char *)k_str_data(&data) + off, data.n - off > INT_MAX ? INT_MAX : (int)(data.n - off), MSG_NOSIGNAL);
    if (n < 0) {
      if (K_ERROR() == K_INTR) continue;
      *err = K_ERROR();
      return;
    }
    off += n;
  }
}

void rt_Conn__set_timeout(KConn *self, int64_t read_ms, int64_t write_ms, int64_t *err, KLoc l) {
  (void)l;
  *err = 0;
  if (!self->fd1) {
    *err = EBADF;
    return;
  }
  KSocket s = (KSocket)(self->fd1 - 1);
#ifdef _WIN32
  DWORD r = read_ms > 0 ? (DWORD)read_ms : 0;
  DWORD w = write_ms > 0 ? (DWORD)write_ms : 0;
  if (setsockopt(s, SOL_SOCKET, SO_RCVTIMEO, (const char *)&r, sizeof r) != 0 ||
      setsockopt(s, SOL_SOCKET, SO_SNDTIMEO, (const char *)&w, sizeof w) != 0) {
    *err = K_ERROR();
  }
#else
  struct timeval r = {0}, w = {0};
  if (read_ms > 0) {
    r.tv_sec = read_ms / 1000;
    r.tv_usec = (read_ms % 1000) * 1000;
  }
  if (write_ms > 0) {
    w.tv_sec = write_ms / 1000;
    w.tv_usec = (write_ms % 1000) * 1000;
  }
  if (setsockopt(s, SOL_SOCKET, SO_RCVTIMEO, &r, sizeof r) != 0 ||
      setsockopt(s, SOL_SOCKET, SO_SNDTIMEO, &w, sizeof w) != 0) {
    *err = K_ERROR();
  }
#endif
}
