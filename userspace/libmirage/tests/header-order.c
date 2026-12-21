#if defined(MIRAGE_TIME_FIRST)
#include <time.h>
#elif defined(MIRAGE_STDINT_FIRST)
#include <stdint.h>
#else
#include <stdio.h>
#endif
#include <stdint.h>
#include <sys/types.h>
#include <time.h>
#if defined(MIRAGE_STDINT_FIRST)
#include <sys/select.h>
#endif
#include <sys/time.h>
/* Check legacy sys/time.h-only callers before explicitly including select.h. */
_Static_assert(sizeof(fd_set)>0,"sys/time.h exposes fd_set");
_Static_assert(FD_SETSIZE>0,"sys/time.h exposes FD_SETSIZE");
static inline int mirage_select_header_probe(void){
    fd_set fds;
    struct timeval timeout = {0,0};
    FD_ZERO(&fds);
    FD_SET(0,&fds);
    FD_CLR(0,&fds);
    return FD_ISSET(0,&fds) ? -1 : select(0,&fds,0,0,&timeout);
}
#include <sys/select.h>
#include <sys/socket.h>
#include <sys/resource.h>
#include <wchar.h>

_Static_assert(sizeof(time_t)==8,"time_t ABI");
_Static_assert(sizeof(clockid_t)==4,"clockid_t ABI");
_Static_assert(sizeof(struct timespec)==16,"timespec ABI");
_Static_assert(sizeof(struct timeval)==16,"timeval ABI");
_Static_assert(sizeof(socklen_t)==4,"socklen_t ABI");
_Static_assert(sizeof(sa_family_t)==2,"sa_family_t ABI");
_Static_assert(sizeof(rlim_t)==8,"rlim_t ABI");
_Static_assert(sizeof(uint64_t)==8,"uint64_t ABI");
_Static_assert(sizeof(fd_set)>0,"fd_set complete");
_Static_assert(sizeof(mbstate_t)>0,"mbstate_t complete");
