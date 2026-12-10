#ifndef _MIRAGE_SYS_UTSNAME_H
#define _MIRAGE_SYS_UTSNAME_H
#include <features.h>
#include <mirage/abi-numbers.h>
__BEGIN_DECLS
/* Native Mirage UTS ABI: five NUL-terminated, fixed-size fields. */
struct utsname {
    char sysname[MIRAGE_HOST_NAME_MAX+1];
    char nodename[MIRAGE_HOST_NAME_MAX+1];
    char release[MIRAGE_HOST_NAME_MAX+1];
    char version[MIRAGE_HOST_NAME_MAX+1];
    char machine[MIRAGE_HOST_NAME_MAX+1];
};
int uname(struct utsname *);
__END_DECLS
#endif
