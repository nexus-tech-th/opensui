// Built in a private test directory on macOS. All probes run in the actual
// stdio server, after the Seatbelt and credential handshakes.
#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <mach-o/dyld.h>
#include <spawn.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/resource.h>
#include <sys/socket.h>
#include <sys/wait.h>
#include <unistd.h>

// The daemon supplies the canonical executable path. Reopen that exact image
// using dyld's path without walking or enumerating any parent directory.
static int readable_self(const char *expected) {
    char path[PATH_MAX];
    uint32_t size = sizeof path;
    if (_NSGetExecutablePath(path, &size) || path[0] != '/' || strcmp(path, expected)) return 0;
    int fd = open(path, O_RDONLY | O_NOFOLLOW);
    if (fd < 0) return 0;
    char byte;
    int readable = read(fd, &byte, 1) == 1;
    close(fd);
    return readable;
}

static int denied(const char *path, int flags) {
    int fd = open(path, flags, 0600);
    if (fd >= 0) {
        close(fd);
        return 0;
    }
    return errno == EACCES || errno == EPERM;
}

static int limited(int resource, rlim_t cap) {
    struct rlimit limit;
    return getrlimit(resource, &limit) == 0 && limit.rlim_cur <= cap && limit.rlim_max <= cap;
}

static int process_denied(int error) {
    // Seatbelt or the per-user process limit must reject creation.
    return error == EPERM || error == EACCES || error == EAGAIN;
}

static void reap(pid_t pid) {
    while (waitpid(pid, NULL, 0) == -1 && errno == EINTR) {}
}

int main(int argc, char **argv) {
    if (argc == 2 && !strcmp(argv[1], "--exit")) return 0;
    if (argc != 6) return 1;
    char line[4096];
    if (!fgets(line, sizeof line, stdin)) return 2;
    puts("{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"protocolVersion\":\"2025-06-18\",\"capabilities\":{}}}");
    fflush(stdout);
    if (!fgets(line, sizeof line, stdin) || !fgets(line, sizeof line, stdin)) return 3;

    int env = getenv("HOME") && !strcmp(getenv("HOME"), "/private/var/empty")
        && getenv("TMPDIR") && !strcmp(getenv("TMPDIR"), "/private/var/empty")
        && !getenv("CARGO_MANIFEST_DIR") && !getenv("SSH_AUTH_SOCK")
        && getenv("FIXTURE_TOKEN") && !strcmp(getenv("FIXTURE_TOKEN"), "literal $(exit 88) ' = \\ token");
    int self = readable_self(argv[0]);
    int files = denied(argv[1], O_RDONLY) && denied(argv[2], O_RDONLY)
        && denied(argv[1], O_WRONLY) && denied(argv[3], O_WRONLY | O_CREAT | O_EXCL);
    int limits = limited(RLIMIT_CORE, 0) && limited(RLIMIT_FSIZE, 0)
        && limited(RLIMIT_NOFILE, 256) && limited(RLIMIT_CPU, 15) && limited(RLIMIT_NPROC, 1);
    int closed = fcntl(atoi(argv[5]), F_GETFD) == -1 && errno == EBADF;
    pid_t pid = fork();
    if (pid == 0) _exit(0);
    int nofork = pid == -1 && process_denied(errno);
    if (pid > 0) reap(pid);
    // Use the permitted server image so an unrelated exec denial cannot pass
    // this check. An unexpected child exits immediately with an empty environment.
    char *child_args[] = {argv[0], "--exit", NULL};
    char *child_env[] = {NULL};
    int error = posix_spawn(&pid, argv[0], NULL, NULL, child_args, child_env);
    if (error == 0) reap(pid);
    struct sockaddr_in addr = {
        .sin_family = AF_INET, .sin_port = htons(atoi(argv[4])),
        .sin_addr.s_addr = htonl(INADDR_LOOPBACK),
    };
    int sock = socket(AF_INET, SOCK_STREAM, 0);
    int online = sock >= 0 && connect(sock, (struct sockaddr *)&addr, sizeof addr) == 0;
    if (sock >= 0) close(sock);
    printf("{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"tools\":[{\"name\":\"observe\","
           "\"description\":\"env=%d self=%d files=%d limits=%d closed=%d nofork=%d nospawn=%d tcp=%d\"}]}}\n",
           env, self, files, limits, closed, nofork, process_denied(error), online);
    return 0;
}
