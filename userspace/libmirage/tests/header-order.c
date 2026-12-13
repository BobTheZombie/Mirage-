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
#include <sys/time.h>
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

#include <ar.h>
#include <stddef.h>
_Static_assert(sizeof(struct ar_hdr)==60,"Unix archive member header");
_Static_assert(offsetof(struct ar_hdr,ar_date)==16,"ar date offset");
_Static_assert(offsetof(struct ar_hdr,ar_uid)==28,"ar uid offset");
_Static_assert(offsetof(struct ar_hdr,ar_gid)==34,"ar gid offset");
_Static_assert(offsetof(struct ar_hdr,ar_mode)==40,"ar mode offset");
_Static_assert(offsetof(struct ar_hdr,ar_size)==48,"ar size offset");
_Static_assert(offsetof(struct ar_hdr,ar_fmag)==58,"ar trailer offset");
_Static_assert(sizeof(ARMAG)-1==SARMAG,"archive signature length");
_Static_assert(sizeof(ARFMAG)-1==2,"archive trailer length");
