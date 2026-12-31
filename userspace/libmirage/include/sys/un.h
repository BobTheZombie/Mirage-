#ifndef _MIRAGE_SYS_UN_H
#define _MIRAGE_SYS_UN_H
#include <sys/socket.h>
/* Currently only the native same-euid abstract namespace is implemented. */
struct sockaddr_un { sa_family_t sun_family; char sun_path[108]; };
#endif
