#ifndef _MIRAGE_NETDB_H
#define _MIRAGE_NETDB_H
#include <sys/socket.h>
#include <netinet/in.h>
#include <features.h>
__BEGIN_DECLS
struct hostent {
    char *h_name,**h_aliases;
    int h_addrtype,h_length;
    char **h_addr_list;
};
#define h_addr h_addr_list[0]
struct servent {
    char *s_name,**s_aliases;
    int s_port;
    char *s_proto;
};
#define HOST_NOT_FOUND 1
#define TRY_AGAIN 2
#define NO_RECOVERY 3
#define NO_DATA 4
#define NO_ADDRESS NO_DATA
extern int h_errno;
struct hostent *gethostbyname(const char *);
struct hostent *gethostbyname2(const char *,int);
struct hostent *gethostbyaddr(const void *,socklen_t,int);
struct servent *getservbyname(const char *,const char *);
struct servent *getservbyport(int,const char *);
/* Gnulib provides higher-level address resolution until native DNS exists. */
__END_DECLS
#endif
