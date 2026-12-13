#ifndef _MIRAGE_SYS_IOCTL_H
#define _MIRAGE_SYS_IOCTL_H
#include <features.h>
__BEGIN_DECLS
#define TCGETS 0x5401
#define TCSETS 0x5402
#define TCSETSW 0x5403
#define TCSETSF 0x5404
#define TCSBRK 0x5409
#define TCFLSH 0x540b
#define TIOCGSID 0x5429
#define TIOCGPGRP 0x540f
#define TIOCSPGRP 0x5410
#define TIOCGWINSZ 0x5413
#define TIOCSWINSZ 0x5414
#define FIONREAD 0x541b
struct winsize { unsigned short ws_row,ws_col,ws_xpixel,ws_ypixel; };
/* TCSBRK and TCFLSH use an integer argument. Other requests take a pointer. */
int ioctl(int,unsigned long,...);
__END_DECLS
#endif
