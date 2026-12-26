// The launcher of a packaged Keel app, written by `keel app package`: starts the backend
// ({{name}}-backend) on a free port on 127.0.0.1, opens the front end ({{name}}-ui) with
// KEEL_BACKEND naming that port, and stops the backend when the window closes.
#ifdef __APPLE__
#define _DARWIN_C_SOURCE // _POSIX_C_SOURCE alone hides INADDR_LOOPBACK on macOS
#else
#define _POSIX_C_SOURCE 200809L
#endif
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define NAME "{{name}}"
#define DEFAULT_PORT {{port}}

#ifdef _WIN32
#include <winsock2.h>
#include <ws2tcpip.h>
#include <windows.h>
typedef SOCKET sock_t;
#define CLOSE_SOCK closesocket
#else
#include <arpa/inet.h>
#include <netinet/in.h>
#include <signal.h>
#include <sys/socket.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>
#ifdef __APPLE__
#include <mach-o/dyld.h>
#endif
typedef int sock_t;
#define INVALID_SOCKET (-1)
#define CLOSE_SOCK close
#endif

static void fail(const char *msg) {
#ifdef _WIN32
  MessageBoxA(NULL, msg, NAME, MB_ICONERROR);
#else
  fprintf(stderr, "%s: %s\n", NAME, msg);
#endif
  exit(1);
}

static struct sockaddr_in loopback(int port) {
  struct sockaddr_in a;
  memset(&a, 0, sizeof a);
  a.sin_family = AF_INET;
  a.sin_port = htons((unsigned short)port);
  a.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
  return a;
}

// Binds port (0: any free one) on 127.0.0.1 and returns the port bound, or 0.
static int try_port(int port) {
  sock_t s = socket(AF_INET, SOCK_STREAM, 0);
  if (s == INVALID_SOCKET) return 0;
  struct sockaddr_in a = loopback(port);
  int got = 0;
  if (bind(s, (struct sockaddr *)&a, sizeof a) == 0) {
    socklen_t n = sizeof a;
    if (getsockname(s, (struct sockaddr *)&a, &n) == 0) got = ntohs(a.sin_port);
  }
  CLOSE_SOCK(s);
  return got;
}

static int listening(int port) {
  sock_t s = socket(AF_INET, SOCK_STREAM, 0);
  if (s == INVALID_SOCKET) return 0;
  struct sockaddr_in a = loopback(port);
  int ok = connect(s, (struct sockaddr *)&a, sizeof a) == 0;
  CLOSE_SOCK(s);
  return ok;
}

// The directory of this executable, with a trailing separator.
static void exe_dir(char *buf, size_t cap, const char *argv0) {
  buf[0] = 0;
#ifdef _WIN32
  (void)argv0;
  GetModuleFileNameA(NULL, buf, (DWORD)cap);
  char *sep = strrchr(buf, '\\');
#else
#ifdef __APPLE__
  uint32_t n = (uint32_t)cap;
  if (_NSGetExecutablePath(buf, &n) != 0) buf[0] = 0;
#else
  ssize_t n = readlink("/proc/self/exe", buf, cap - 1);
  buf[n > 0 ? n : 0] = 0;
#endif
  if (!buf[0]) snprintf(buf, cap, "%s", argv0);
  char *sep = strrchr(buf, '/');
#endif
  if (sep) sep[1] = 0;
  else snprintf(buf, cap, ".%c", '/');
}

int main(int argc, char **argv) {
  (void)argc;
#ifdef _WIN32
  WSADATA wsa;
  WSAStartup(MAKEWORD(2, 2), &wsa);
  const char *ext = ".exe";
#else
  const char *ext = "";
#endif
  char dir[4096], backend[4400], front[4400], portstr[16], url[64];
  exe_dir(dir, sizeof dir, argv[0]);
  snprintf(backend, sizeof backend, "%s%s-backend%s", dir, NAME, ext);
  snprintf(front, sizeof front, "%s%s-ui%s", dir, NAME, ext);
  // the app's own port when it is free (front ends that read ui/keel.json expect it), else any
  int port = try_port(DEFAULT_PORT);
  if (!port) port = try_port(0);
  if (!port) fail("cannot find a free port on 127.0.0.1");
  snprintf(portstr, sizeof portstr, "%d", port);
  snprintf(url, sizeof url, "http://127.0.0.1:%d", port);
#ifdef _WIN32
  SetEnvironmentVariableA("KEEL_PORT", portstr);
  SetEnvironmentVariableA("KEEL_BACKEND", url);
  STARTUPINFOA si;
  PROCESS_INFORMATION be, fe;
  memset(&si, 0, sizeof si);
  si.cb = sizeof si;
  char cmd[16384];
  snprintf(cmd, sizeof cmd, "\"%s\"", backend);
  if (!CreateProcessA(backend, cmd, NULL, NULL, FALSE, CREATE_NO_WINDOW, NULL, NULL, &si, &be)) fail("cannot start the backend");
  for (int i = 0; i < 1000 && !listening(port); i++) {
    if (WaitForSingleObject(be.hProcess, 20) == WAIT_OBJECT_0) fail("the backend exited before it was ready");
  }
  if (!listening(port)) fail("the backend did not start listening");
  // the front end gets the launcher's arguments
  size_t len = (size_t)snprintf(cmd, sizeof cmd, "\"%s\"", front);
  for (int i = 1; i < argc && len < sizeof cmd; i++) len += (size_t)snprintf(cmd + len, sizeof cmd - len, " \"%s\"", argv[i]);
  if (!CreateProcessA(front, cmd, NULL, NULL, FALSE, 0, NULL, NULL, &si, &fe)) {
    TerminateProcess(be.hProcess, 0);
    fail("cannot start the front end");
  }
  WaitForSingleObject(fe.hProcess, INFINITE);
  DWORD code = 0;
  GetExitCodeProcess(fe.hProcess, &code);
  TerminateProcess(be.hProcess, 0);
  return (int)code;
#else
  setenv("KEEL_PORT", portstr, 1);
  setenv("KEEL_BACKEND", url, 1);
  pid_t be = fork();
  if (be < 0) fail("cannot start the backend");
  if (be == 0) {
    execl(backend, backend, (char *)NULL);
    perror(backend);
    _exit(127);
  }
  for (int i = 0; i < 1000 && !listening(port); i++) {
    int st;
    if (waitpid(be, &st, WNOHANG) == be) fail("the backend exited before it was ready");
    struct timespec ts = {0, 20000000};
    nanosleep(&ts, NULL);
  }
  if (!listening(port)) {
    kill(be, SIGTERM);
    fail("the backend did not start listening");
  }
  pid_t fe = fork();
  if (fe < 0) {
    kill(be, SIGTERM);
    fail("cannot start the front end");
  }
  if (fe == 0) {
    execv(front, argv);
    perror(front);
    _exit(127);
  }
  signal(SIGINT, SIG_IGN);  // Ctrl+C reaches the children; stop the backend after the window
  int st = 0;
  while (waitpid(fe, &st, 0) < 0) {}
  kill(be, SIGTERM);
  waitpid(be, NULL, 0);
  return WIFEXITED(st) ? WEXITSTATUS(st) : 1;
#endif
}
