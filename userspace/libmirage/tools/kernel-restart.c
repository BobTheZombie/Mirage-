/* Explicit runtime restart and experimental firmware-described hardware power. */
#include <mirage/syscall.h>
#include <errno.h>
#include <stdio.h>
#include <string.h>

int main(int argc, char **argv) {
    unsigned long action=0,check=0;
    if(argc==2&&!strcmp(argv[1],"--yes")){}
    else if(argc==2&&!strcmp(argv[1],"--check-hardware")){action=1;check=1;}
    else if(argc==2&&!strcmp(argv[1],"--check-shutdown")){action=2;check=1;}
    else if(argc==3&&!strcmp(argv[2],"--yes")&&!strcmp(argv[1],"--hardware"))action=1;
    else if(argc==3&&!strcmp(argv[2],"--yes")&&!strcmp(argv[1],"--shutdown"))action=2;
    else {
        fputs("usage: kernel-restart --yes\n"
              "       kernel-restart --check-hardware | --check-shutdown\n"
              "       kernel-restart --hardware --yes | --shutdown --yes\n"
              "Experimental hardware power: save work; a returned transition halts.\n", stderr);
        return 2;
    }
    unsigned long result=mirage_syscall6(MIRAGE_SYS_KERNEL_RESTART,
        0x4d49524147455253UL,action,check,0,0,0);
    int error=mirage_error_to_errno(result);
    if(error){errno=error;perror("kernel-restart");return 1;}
    if(check)puts("ACPI I/O candidate admitted (no register writes; hardware unverified)");
    return 0;
}
