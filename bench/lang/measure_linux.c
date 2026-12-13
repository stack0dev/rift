// A Linux child can inherit the Python launcher's peak RSS across exec.
// Fork from this small process so the interpreter cannot set that floor.
#define _DEFAULT_SOURCE
#include <stdio.h>
#include <stdlib.h>
#include <sys/resource.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

static void fail(const char *what) {
    perror(what);
    exit(1);
}

static long long now(void) {
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0) fail("clock_gettime");
    return ts.tv_sec * 1000000000LL + ts.tv_nsec;
}

static long long micros(struct timeval t) {
    return t.tv_sec * 1000000LL + t.tv_usec;
}

int main(int argc, char **argv) {
    if (argc < 4) return 1;
    int output = atoi(argv[1]);
    int timeout = atoi(argv[2]);
    long long start = now();
    pid_t pid = fork();
    if (pid < 0) fail("fork");
    if (pid == 0) {
        if (dup2(output, STDOUT_FILENO) < 0) fail("dup2");
        close(output);
        alarm(timeout);
        execvp(argv[3], argv + 3);
        fail("execvp");
    }
    int status;
    struct rusage usage;
    if (wait4(pid, &status, 0, &usage) < 0) fail("wait4");
    long long elapsed = now() - start;
    if (!WIFEXITED(status) || WEXITSTATUS(status) != 0) {
        if (WIFSIGNALED(status)) fprintf(stderr, "Child signal %d\n", WTERMSIG(status));
        return 1;
    }
    printf("%lld %lld %ld\n", micros(usage.ru_utime) + micros(usage.ru_stime),
           elapsed, usage.ru_maxrss * 1024);
    return 0;
}
