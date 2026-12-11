#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
static int hit(int fd) {
    char p[64], t[4096];
    snprintf(p, sizeof p, "/proc/self/fd/%d", fd);
    ssize_t n = readlink(p, t, sizeof t - 1);
    if (n < 0) return 0;
    t[n] = 0;
    const char *s = "REVIEW_FEEDBACK.md";
    size_t l = strlen(s);
    return (size_t)n >= l && strcmp(t + n - l, s) == 0;
}
ssize_t read(int fd, void *buf, size_t count) {
    static ssize_t (*real)(int, void *, size_t);
    if (!real) real = dlsym(RTLD_NEXT, "read");
    const char *e = getenv("FAILREAD_ERRNO");
    if (e && hit(fd)) { errno = atoi(e); return -1; }
    return real(fd, buf, count);
}
