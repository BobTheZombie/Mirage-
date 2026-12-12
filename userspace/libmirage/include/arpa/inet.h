#ifndef _MIRAGE_ARPA_INET_H
#define _MIRAGE_ARPA_INET_H
#include <netinet/in.h>
#include <features.h>
__BEGIN_DECLS
int inet_pton(int,const char *,void *);
const char *inet_ntop(int,const void *,char *,socklen_t);
__END_DECLS
#endif
