/* Native development environment launcher. No security-sandbox claims. */
#include <errno.h>
#include <stdio.h>
#include <unistd.h>

int main(int argc, char **argv)
{
    if (argc < 2) {
        fprintf(stderr, "usage: mirage-chroot ROOT [COMMAND [ARG...]]\n");
        return 2;
    }
    if (chroot(argv[1]) < 0 || chdir("/") < 0) {
        perror("mirage-chroot");
        return 1;
    }
    /* Keep the terminal streams; do not inherit other host-view handles. */
    for (int fd = 3; fd < getdtablesize(); ++fd)
        close(fd);
    if (argc > 2)
        execvp(argv[2], argv + 2);
    else {
        char *shell[] = { "/bin/bash", "-i", 0 };
        execv(shell[0], shell);
        shell[0] = "/usr/bin/bash";
        execv(shell[0], shell);
    }
    int error = errno;
    perror("mirage-chroot: exec");
    return error == ENOENT ? 127 : 126;
}
