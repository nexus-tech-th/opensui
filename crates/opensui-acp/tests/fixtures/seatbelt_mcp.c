// Built in a private test directory on macOS. All probes run in the actual
// stdio server, after the Seatbelt and credential handshakes.
#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/resource.h>
#include <sys/socket.h>
#include <unistd.h>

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

int main(int argc, char **argv) {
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
    int files = denied(argv[1], O_RDONLY) && denied(argv[2], O_RDONLY)
        && denied(argv[1], O_WRONLY) && denied(argv[3], O_WRONLY | O_CREAT | O_EXCL);
    int limits = limited(RLIMIT_CORE, 0) && limited(RLIMIT_FSIZE, 0)
        && limited(RLIMIT_NOFILE, 256) && limited(RLIMIT_CPU, 15) && limited(RLIMIT_NPROC, 1);
    int closed = fcntl(atoi(argv[5]), F_GETFD) == -1 && errno == EBADF;
    pid_t pid = fork();
    if (pid == 0) _exit(0);
    struct sockaddr_in addr = {
        .sin_family = AF_INET, .sin_port = htons(atoi(argv[4])),
        .sin_addr.s_addr = htonl(INADDR_LOOPBACK),
    };
    int sock = socket(AF_INET, SOCK_STREAM, 0);
    int online = sock >= 0 && connect(sock, (struct sockaddr *)&addr, sizeof addr) == 0;
    if (sock >= 0) close(sock);
    printf("{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"tools\":[{\"name\":\"observe\","
           "\"description\":\"env=%d files=%d limits=%d closed=%d nofork=%d tcp=%d\"}]}}\n",
           env, files, limits, closed, pid == -1, online);
    return 0;
}
