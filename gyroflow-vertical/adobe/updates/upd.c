// See upd.h. Plain C, the system's functions are declared here, so it builds without Apple's headers too.
//
// The feed is one line per package, in a file named after its id:
//     <id> <version> <size> <sha256> <file> <signature>
// The signature (ECDSA P-256 over SHA-256, DER, base64) is of everything before it, without the space. Nothing of a feed
// or of a package is used before it's checked, so the place they're downloaded from doesn't have to be trusted.
#define _DARWIN_C_SOURCE 1
#define _GNU_SOURCE 1
#include "upd.h"
#include <ctype.h>
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <signal.h>
#include <spawn.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

extern char** environ;

#define DAY 86400
#ifndef UPD_FIRST_WAIT
#define UPD_FIRST_WAIT 20      // seconds after the start, so the host opens in peace
#endif
#ifndef UPD_EVERY
#define UPD_EVERY (20 * 3600)  // between two looks
#endif

typedef struct { char version[24]; long long size; char sha[65]; char file[64]; } Package;

static struct {
  char id[16], name[64], version[24], url[256], key[128], dir[900];
} me;
static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;   // around `label` and `busy`
static const char* label = "Check for updates";
static int started, busy, waiting;

// ---------------------------------------------------------------- the system
int upd_os_verify(const char* key, const char* text, size_t n, const unsigned char* sig, size_t sign);
// Shows an alert without stopping the host. Returns 1 for the first button, 0 for anything else
int upd_os_ask(const char* title, const char* text, const char* yes, const char* no);
int upd_os_sha256(const char* path, char hex[65]);
int upd_os_is_premiere(void);

#ifdef __APPLE__
typedef const void* CFRef;
typedef struct { long version; void* a; void* b; void* c; void* d; void* e; } CallBacks;   // only their address is used
extern const CallBacks kCFTypeDictionaryKeyCallBacks, kCFTypeDictionaryValueCallBacks;
extern CFRef kSecAttrKeyType, kSecAttrKeyTypeECSECPrimeRandom, kSecAttrKeyClass, kSecAttrKeyClassPublic, kSecKeyAlgorithmECDSASignatureMessageX962SHA256;
extern CFRef kCFUserNotificationAlertHeaderKey, kCFUserNotificationAlertMessageKey, kCFUserNotificationDefaultButtonTitleKey, kCFUserNotificationAlternateButtonTitleKey;
extern CFRef CFDataCreate(CFRef, const uint8_t*, long);
extern CFRef CFDictionaryCreate(CFRef, const void**, const void**, long, const void*, const void*);
extern CFRef CFStringCreateWithCString(CFRef, const char*, uint32_t);
extern void CFRelease(CFRef);
extern CFRef SecKeyCreateWithData(CFRef, CFRef, CFRef*);
extern unsigned char SecKeyVerifySignature(CFRef, CFRef, CFRef, CFRef, CFRef*);
extern CFRef CFUserNotificationCreate(CFRef, double, unsigned long, int32_t*, CFRef);
extern int32_t CFUserNotificationReceiveResponse(CFRef, double, unsigned long*);
extern int _NSGetExecutablePath(char*, uint32_t*);
typedef struct { uint32_t count[2], hash[8], wbuf[16]; } Sha256;   // CC_SHA256_CTX
extern int CC_SHA256_Init(Sha256*), CC_SHA256_Update(Sha256*, const void*, uint32_t), CC_SHA256_Final(unsigned char*, Sha256*);

static int unbase64(const char* s, unsigned char* out, int max);

int upd_os_verify(const char* key64, const char* text, size_t n, const unsigned char* sig, size_t sign) {
  unsigned char k[80]; int kn = unbase64(key64, k, sizeof k), ok = 0;
  if (kn != 65) return 0;
  const void* ks[] = {kSecAttrKeyType, kSecAttrKeyClass}; const void* vs[] = {kSecAttrKeyTypeECSECPrimeRandom, kSecAttrKeyClassPublic};
  CFRef attrs = CFDictionaryCreate(0, ks, vs, 2, &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks);
  CFRef kd = CFDataCreate(0, k, kn), td = CFDataCreate(0, (const uint8_t*)text, (long)n), sd = CFDataCreate(0, sig, (long)sign);
  CFRef e1 = 0, e2 = 0, pub = attrs && kd ? SecKeyCreateWithData(kd, attrs, &e1) : 0;
  if (pub && td && sd) ok = SecKeyVerifySignature(pub, kSecKeyAlgorithmECDSASignatureMessageX962SHA256, td, sd, &e2) != 0;
  CFRef all[] = {attrs, kd, td, sd, e1, e2, pub};
  for (int i = 0; i < 7; ++i) if (all[i]) CFRelease(all[i]);
  return ok;
}

#ifndef UPD_TEST   // the test answers instead of the user
int upd_os_ask(const char* title, const char* text, const char* yes, const char* no) {
  const void* k[4]; const void* v[4]; int n = 0;
  const char* s[4] = {title, text, yes, no};
  const void* keys[4] = {kCFUserNotificationAlertHeaderKey, kCFUserNotificationAlertMessageKey, kCFUserNotificationDefaultButtonTitleKey, kCFUserNotificationAlternateButtonTitleKey};
  for (int i = 0; i < 4; ++i) if (s[i]) { CFRef t = CFStringCreateWithCString(0, s[i], 0x08000100); if (t) { k[n] = keys[i]; v[n++] = t; } }
  CFRef d = CFDictionaryCreate(0, k, v, n, &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks);
  for (int i = 0; i < n; ++i) CFRelease(v[i]);
  if (!d) return 0;
  int32_t err = 0; unsigned long answer = 3;
  CFRef a = CFUserNotificationCreate(0, 0, 3 /* plain, without an icon of an error */, &err, d);
  int ok = a && !err && CFUserNotificationReceiveResponse(a, 0, &answer) == 0 && (answer & 3) == 0;
  if (a) CFRelease(a);
  CFRelease(d);
  return ok;
}
int upd_os_is_premiere(void) {
  char p[2048]; uint32_t n = sizeof p;
  return _NSGetExecutablePath(p, &n) == 0 && strstr(p, "/Contents/MacOS/Adobe Premiere Pro") != 0;
}
#endif

int upd_os_sha256(const char* path, char hex[65]) {
  FILE* f = fopen(path, "rb"); if (!f) return 0;
  static const int N = 1 << 16; unsigned char* b = malloc(N); unsigned char h[32]; size_t n; Sha256 c;
  if (!b) { fclose(f); return 0; }
  CC_SHA256_Init(&c); while ((n = fread(b, 1, N, f)) > 0) CC_SHA256_Update(&c, b, (uint32_t)n);
  int ok = !ferror(f); CC_SHA256_Final(h, &c); free(b); fclose(f);
  for (int i = 0; i < 32; ++i) snprintf(hex + 2 * i, 3, "%02x", h[i]);
  return ok;
}
#endif

// ---------------------------------------------------------------- small things
static int unbase64(const char* s, unsigned char* out, int max) {
  static const char* A = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
  int n = 0, bits = 0; uint32_t v = 0;
  for (; *s && *s != '='; ++s) {
    const char* p = strchr(A, *s); if (!p) return -1;
    v = (v << 6) | (uint32_t)(p - A); bits += 6;
    if (bits >= 8) { bits -= 8; if (n >= max) return -1; out[n++] = (unsigned char)(v >> bits); v &= (1u << bits) - 1; }
  }
  return n;
}

// 1.10 is after 1.9, and 1.9 is the same as 1.9.0
static int compare(const char* a, const char* b) {
  while (*a || *b) {
    long x = strtol(a, (char**)&a, 10), y = strtol(b, (char**)&b, 10);
    if (x != y) return x < y ? -1 : 1;
    if (*a == '.') ++a; else if (*a) return 0;
    if (*b == '.') ++b; else if (*b) return 0;
  }
  return 0;
}

static void set_label(const char* fmt, ...) {
  char t[96]; va_list ap; va_start(ap, fmt); vsnprintf(t, sizeof t, fmt, ap); va_end(ap);
  char* s = strdup(t); if (!s) return;   // kept for good: the host may draw the button from it at any time
  pthread_mutex_lock(&lock); if (strcmp(label, s)) label = s; else free(s); pthread_mutex_unlock(&lock);
}
const char* upd_label(void) { pthread_mutex_lock(&lock); const char* l = label; pthread_mutex_unlock(&lock); return l; }

static void path_of(char* out, size_t n, const char* file) { snprintf(out, n, "%s/%s", me.dir, file); }

static int read_file(const char* file, char* out, size_t max) {
  char p[1024]; path_of(p, sizeof p, file); out[0] = 0;
  FILE* f = fopen(p, "rb"); if (!f) return 0;
  size_t n = fread(out, 1, max - 1, f); fclose(f); out[n] = 0; return n > 0;
}

// A line of the feed, if it's signed, for this plugin and as expected
static int parse(const char* line, Package* p) {
  char id[16], sig64[200], t[700]; int at = 0, end = 0; unsigned char sig[128]; memset(p, 0, sizeof *p);
  if (strlen(line) >= sizeof t) return 0;
  strcpy(t, line); for (size_t n = strlen(t); n && isspace((unsigned char)t[n - 1]);) t[--n] = 0;
  if (sscanf(t, "%15s %23s %lld %64s %63s%n %199s%n", id, p->version, &p->size, p->sha, p->file, &at, sig64, &end) != 6 || t[end]) return 0;
  if (strcmp(id, me.id) || p->size < 1000 || p->size > 200000000 || strlen(p->sha) != 64) return 0;
  if (strspn(p->version, "0123456789.") != strlen(p->version) || strspn(p->sha, "0123456789abcdef") != 64) return 0;
  if (strspn(p->file, "0123456789abcdefghijklmnopqrstuvwxyz-.") != strlen(p->file) || p->file[0] == '.' || strstr(p->file, "..")) return 0;
  int n = unbase64(sig64, sig, sizeof sig);
  return n > 0 && upd_os_verify(me.key, t, (size_t)at, sig, (size_t)n);
}

static int download(const char* file, const char* to, long max_bytes, int seconds) {
  char url[400], tmp[1100], m[24], s[16];
  snprintf(url, sizeof url, "%s%s", me.url, file); snprintf(tmp, sizeof tmp, "%s.part", to);
  snprintf(m, sizeof m, "%ld", max_bytes); snprintf(s, sizeof s, "%d", seconds);
  unlink(tmp);
  char* a[] = {"/usr/bin/curl", "-q", "-fsSL",
#ifndef UPD_TEST
               "--proto", "=https", "--proto-redir", "=https",
#endif
               "--connect-timeout", "15", "--max-time", s, "--max-filesize", m, "-o", tmp, url, 0};
  posix_spawn_file_actions_t io; posix_spawn_file_actions_init(&io);
  posix_spawn_file_actions_addopen(&io, 0, "/dev/null", O_RDONLY, 0);
  posix_spawn_file_actions_addopen(&io, 1, "/dev/null", O_WRONLY, 0);
  posix_spawn_file_actions_addopen(&io, 2, "/dev/null", O_WRONLY, 0);
  pid_t pid; int st = 0, ok = posix_spawn(&pid, a[0], &io, 0, a, environ) == 0;
  posix_spawn_file_actions_destroy(&io);
  if (!ok) return 0;
  pid_t r; while ((r = waitpid(pid, &st, 0)) < 0 && errno == EINTR) {}
  // The host may have taken the exit status itself. What's downloaded is checked anyway
  if (r == pid && !(WIFEXITED(st) && WEXITSTATUS(st) == 0)) { unlink(tmp); return 0; }
  return rename(tmp, to) == 0;
}

// The answer to a question about a version: "<when it was last looked> <version not to ask about> <until when>"
typedef struct { long long looked; char later[24]; long long until; } State;
static State state(void) {
  State s = {0, "-", 0}; char t[128]; long long a, c; char v[24];
  if (read_file("state", t, sizeof t) && sscanf(t, "%lld %23s %lld", &a, v, &c) == 3) { s.looked = a; strcpy(s.later, v); s.until = c; }
  return s;
}
static void save(State s) {
  char p[1024], t[1040]; path_of(p, sizeof p, "state"); snprintf(t, sizeof t, "%s.new", p);
  FILE* f = fopen(t, "wb"); if (!f) return;
  fprintf(f, "%lld %s %lld\n", s.looked, s.later, s.until);
  if (fclose(f) == 0) rename(t, p);
}

// The newer package, if the last feed has one. `line` too, as it was downloaded
static int newer(Package* p) {
  char line[700];
  return read_file("feed", line, sizeof line) && parse(line, p) && compare(p->version, me.version) > 0;
}

static int look(Package* p) {
  char to[1024]; path_of(to, sizeof to, "feed.new");
  if (!download(me.id, to, 4096, 30)) return -1;
  char line[700]; Package got;
  if (!read_file("feed.new", line, sizeof line) || !parse(line, &got)) { unlink(to); return -1; }
  char feed[1024]; path_of(feed, sizeof feed, "feed"); rename(to, feed);
  State s = state(); s.looked = time(0); save(s);
  return newer(p);
}

static int intact(const char* path, const Package* p) {
  struct stat st; char h[65];
  return stat(path, &st) == 0 && st.st_size == p->size && upd_os_sha256(path, h) && !strcmp(h, p->sha);
}

// Waits, on its own, for the host to be closed, and opens the package in the installer if it's still the same
static int open_when_closed(const char* pkg, const char* sha) {
  static const char* script =
    "while /bin/kill -0 \"$1\" 2>/dev/null; do /bin/sleep 1; done\n"
    "[ \"$(/usr/bin/shasum -a 256 \"$2\" | /usr/bin/cut -c1-64)\" = \"$3\" ] && exec "
#ifdef UPD_TEST
    "/bin/cp \"$2\" \"$2.opened\"";
#else
    "/usr/bin/open -b com.apple.installer \"$2\"";
#endif
  char pid_text[16]; snprintf(pid_text, sizeof pid_text, "%d", (int)getpid());
  char* a[] = {"/bin/sh", "-c", (char*)script, "sh", pid_text, (char*)pkg, (char*)sha, 0};
  posix_spawn_file_actions_t io; posix_spawn_file_actions_init(&io);
  for (int i = 0; i < 3; ++i) posix_spawn_file_actions_addopen(&io, i, "/dev/null", i ? O_WRONLY : O_RDONLY, 0);
  posix_spawnattr_t at; posix_spawnattr_init(&at);
  short fl = POSIX_SPAWN_SETSID | POSIX_SPAWN_SETSIGMASK | POSIX_SPAWN_SETSIGDEF;   // not closed together with the host
#ifdef POSIX_SPAWN_CLOEXEC_DEFAULT
  fl |= POSIX_SPAWN_CLOEXEC_DEFAULT;   // nor keeping its files open
#endif
  sigset_t none, all; sigemptyset(&none); sigfillset(&all); sigdelset(&all, SIGKILL); sigdelset(&all, SIGSTOP);
  posix_spawnattr_setsigmask(&at, &none); posix_spawnattr_setsigdefault(&at, &all); posix_spawnattr_setflags(&at, fl);
  pid_t pid; int ok = posix_spawn(&pid, a[0], &io, &at, a, environ) == 0;
  posix_spawnattr_destroy(&at); posix_spawn_file_actions_destroy(&io);
  return ok;
}

static void install(const Package* p) {
  char file[128], pkg[1100], title[160];
  for (char* q = file + snprintf(file, sizeof file, "%s-%s.pkg", me.name, p->version); q-- > file;) if (*q == ' ' || *q == '/') *q = '-';
  path_of(pkg, sizeof pkg, file);
  if (!intact(pkg, p)) {
    set_label("Downloading...");
    if (!download(p->file, pkg, (long)p->size, 1800) || !intact(pkg, p)) {
      unlink(pkg); set_label("Install update %s", p->version);
      snprintf(title, sizeof title, "%s %s wasn't downloaded", me.name, p->version);
      upd_os_ask(title, "Check the internet connection and try again with the button in the effect.", "OK", 0);
      return;
    }
  }
  if (!open_when_closed(pkg, p->sha)) { set_label("Install update %s", p->version); return; }
  waiting = 1; set_label("Installs when you close Premiere");
  snprintf(title, sizeof title, "%s %s is ready", me.name, p->version);
  upd_os_ask(title, "Keep working. When you close Premiere, the installer opens by itself and asks for your Mac password.", "OK", 0);
}

static int offer(const Package* p) {
  char title[160], text[200];
  snprintf(title, sizeof title, "%s %s is available", me.name, p->version);
  snprintf(text, sizeof text, "You have version %s. You can keep working, it installs after you close Premiere.", me.version);
  return upd_os_ask(title, text, "Update", "Later");
}

// One at a time: the button pressed while a question is on the screen doesn't ask another one
static int enter(void) { pthread_mutex_lock(&lock); int ok = !busy; busy = 1; pthread_mutex_unlock(&lock); return ok; }
static void leave(void) { pthread_mutex_lock(&lock); busy = 0; pthread_mutex_unlock(&lock); }

static void* clicked(void* x) {
  (void)x; char title[160]; Package p;
  if (waiting) {
    snprintf(title, sizeof title, "The %s update is ready", me.name);
    upd_os_ask(title, "It installs when you close Premiere.", "OK", 0);
  } else {
    int r = look(&p);
    if (r < 0) r = newer(&p) ? 1 : -1;   // offline, but it was found before
    if (r > 0) { set_label("Install update %s", p.version); if (offer(&p)) install(&p); }
    else if (r == 0) { snprintf(title, sizeof title, "%s %s is the latest version", me.name, me.version); upd_os_ask(title, 0, "OK", 0); }
    else upd_os_ask("Couldn't check for updates", "Check the internet connection and try again.", "OK", 0);
  }
  leave(); return 0;
}

static void by_itself(void) {
  Package p; State s = state(); long long now = time(0);
  if (waiting || !enter()) return;
  int r = now - s.looked >= UPD_EVERY || now < s.looked ? look(&p) : newer(&p);
  if (r < 0) r = newer(&p);
  if (r > 0) {
    set_label("Install update %s", p.version); s = state();
    if (strcmp(s.later, p.version) || now >= s.until || now < s.until - 8 * DAY) {
      if (offer(&p)) install(&p);
      else { s = state(); strcpy(s.later, p.version); s.until = time(0) + 7 * DAY; save(s); }   // asked again in a week
    }
  }
  leave();
}

static void* watch(void* x) {
  (void)x; sleep(UPD_FIRST_WAIT);
  for (;;) {
    by_itself();
#ifdef UPD_TEST
    return 0;
#endif
    sleep(6 * 3600);
  }
}

static void run(void* (*f)(void*)) {
  pthread_t t; pthread_attr_t a; pthread_attr_init(&a); pthread_attr_setdetachstate(&a, PTHREAD_CREATE_DETACHED);
  if (pthread_create(&t, &a, f, 0)) { if (f == clicked) leave(); }
  pthread_attr_destroy(&a);
}

void upd_click(void) { if (started && enter()) run(clicked); }

void upd_start(const char* id, const char* name, const char* version, const char* url, const char* key) {
  pthread_mutex_lock(&lock); int first = !started; started = 1; pthread_mutex_unlock(&lock);
  const char* home = getenv("HOME");
  if (!first || !home) return;
#define COPY(F, V) snprintf(me.F, sizeof me.F, "%s", V)
  COPY(id, id); COPY(name, name); COPY(version, version); COPY(url, url); COPY(key, key);
  char d[800]; int n = snprintf(d, sizeof d, "%s/Library/Caches/%s", home, name); mkdir(d, 0755);
  snprintf(me.dir, sizeof me.dir, "%.*s/update", n, d); mkdir(me.dir, 0700);
  // The threads below outlive a host that unloads the plugin while closing
  Dl_info me_too; if (dladdr((void*)upd_start, &me_too) && me_too.dli_fname) dlopen(me_too.dli_fname, RTLD_LAZY | RTLD_NOLOAD | RTLD_NODELETE);
  Package p;
  if (newer(&p)) set_label("Install update %s", p.version);
  else {   // installed, or nothing new: the package it came from isn't needed any more
    char cmd_file[128], pkg[1100], line[700]; Package q;
    if (read_file("feed", line, sizeof line) && parse(line, &q)) {
      for (char* c = cmd_file + snprintf(cmd_file, sizeof cmd_file, "%s-%s.pkg", me.name, q.version); c-- > cmd_file;) if (*c == ' ' || *c == '/') *c = '-';
      path_of(pkg, sizeof pkg, cmd_file); unlink(pkg);
    }
  }
  if (upd_os_is_premiere()) run(watch);
}
