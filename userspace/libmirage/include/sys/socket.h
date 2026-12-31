#ifndef _MIRAGE_SYS_SOCKET_H
#define _MIRAGE_SYS_SOCKET_H
#include <sys/types.h>
#include <stdint.h>
#include <features.h>
#include <sys/uio.h>
__BEGIN_DECLS
/* Native bounded AF_UNIX abstract streams. Pathname sockets and network
 * sockets are not implemented through this interface. */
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
#define SOCK_NONBLOCK 04000
#define SOCK_CLOEXEC 02000000
#define SOL_SOCKET 1
#define SCM_RIGHTS 1
#define MSG_CTRUNC 8
#define MSG_DONTWAIT 0x40
#define MSG_NOSIGNAL 0x4000
#define MSG_CMSG_CLOEXEC 0x40000000
struct msghdr {
    void *msg_name; socklen_t msg_namelen;
    struct iovec *msg_iov; size_t msg_iovlen;
    void *msg_control; size_t msg_controllen; int msg_flags;
};
struct cmsghdr { size_t cmsg_len; int cmsg_level; int cmsg_type; };
#define CMSG_ALIGN(n) (((n)+sizeof(size_t)-1)&~(sizeof(size_t)-1))
#define CMSG_LEN(n) (CMSG_ALIGN(sizeof(struct cmsghdr))+(n))
#define CMSG_SPACE(n) (CMSG_ALIGN(sizeof(struct cmsghdr))+CMSG_ALIGN(n))
#define CMSG_DATA(c) ((unsigned char *)(c)+CMSG_ALIGN(sizeof(struct cmsghdr)))
#define CMSG_FIRSTHDR(m) ((m)->msg_controllen>=sizeof(struct cmsghdr)?(struct cmsghdr *)(m)->msg_control:(struct cmsghdr *)0)
int socket(int,int,int);
int socketpair(int,int,int,int [2]);
int bind(int,const struct sockaddr *,socklen_t);
int listen(int,int);
int connect(int,const struct sockaddr *,socklen_t);
int accept(int,struct sockaddr *,socklen_t *);
ssize_t sendmsg(int,const struct msghdr *,int);
ssize_t recvmsg(int,struct msghdr *,int);
__END_DECLS
#endif
