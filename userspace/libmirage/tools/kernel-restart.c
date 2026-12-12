/* Same-image Mirage kernel runtime restart. This is not a firmware reset. */
#include <mirage/syscall.h>
#include <errno.h>
#include <stdio.h>
#include <string.h>

int main(int argc, char **argv) {
    if (argc != 2 || strcmp(argv[1], "--yes") != 0) {
        fputs("usage: kernel-restart --yes\n"
              "All running processes will be terminated. Save your work first.\n", stderr);
        return 2;
    }
    unsigned long result = mirage_syscall6(MIRAGE_SYS_KERNEL_RESTART,
        0x4d49524147455253UL, 0, 0, 0, 0, 0);
    int error = mirage_error_to_errno(result);
    if (error) {
        errno = error;
        perror("kernel-restart");
        return 1;
    }
    /* The BSP normally tears down this process before it runs again.
       A later preflight failure can cancel the queued restart. */
    return 0;
}
