#ifndef _MIRAGE_SYS_SOCKET_H
#define _MIRAGE_SYS_SOCKET_H
#include <sys/types.h>
#include <stdint.h>
#include <features.h>
__BEGIN_DECLS
/* POSIX-compatible source layout for native address buffers. The kernel
 * network IPC requests use a 32-bit length; no socket operation is claimed
 * implemented in this header. Gnulib must still probe actual functions. */
struct sockaddr {
    sa_family_t sa_family;
    char sa_data[14];
};
struct sockaddr_storage {
    sa_family_t ss_family;
    unsigned char __ss_pad[118];
    uint64_t __ss_align;
};
#define AF_UNSPEC 0
#define AF_UNIX 1
#define AF_LOCAL AF_UNIX
#define AF_INET 2
#define AF_INET6 10
#define PF_UNSPEC AF_UNSPEC
#define PF_UNIX AF_UNIX
#define PF_LOCAL AF_LOCAL
#define PF_INET AF_INET
#define PF_INET6 AF_INET6
#define SOCK_STREAM 1
#define SOCK_DGRAM 2
#define SOCK_RAW 3
#define SOCK_SEQPACKET 5
#define SHUT_RD 0
#define SHUT_WR 1
#define SHUT_RDWR 2
/* Do not provide linkable socket stubs or advertise networking as working.
 * The native service still needs synchronous result and buffer semantics. */
__END_DECLS
#endif
