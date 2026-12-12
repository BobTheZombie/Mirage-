#ifndef _MIRAGE_SYS_IOCTL_H
#define _MIRAGE_SYS_IOCTL_H
#include <features.h>
__BEGIN_DECLS
#define TCGETS 0x5401
#define TCSETS 0x5402
#define TIOCGPGRP 0x540f
#define TIOCSPGRP 0x5410
#define TIOCGWINSZ 0x5413
#define TIOCSWINSZ 0x5414
#define FIONREAD 0x541b
struct winsize { unsigned short ws_row,ws_col,ws_xpixel,ws_ypixel; };
/* Current supported requests all accept a pointer as the third argument. */
int ioctl(int,unsigned long,...);
__END_DECLS
#endif
