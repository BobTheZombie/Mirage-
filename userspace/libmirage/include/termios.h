#ifndef _MIRAGE_TERMIOS_H
#define _MIRAGE_TERMIOS_H
#include <stdint.h>
#include <sys/types.h>
#include <features.h>
__BEGIN_DECLS
typedef uint32_t tcflag_t;
typedef uint32_t speed_t;
typedef unsigned char cc_t;
#define NCCS 32
struct termios {tcflag_t c_iflag,c_oflag,c_cflag,c_lflag;cc_t c_cc[NCCS];speed_t c_ispeed,c_ospeed;};
#define VINTR 0
#define VQUIT 1
#define VERASE 2
#define VKILL 3
#define VEOF 4
#define VTIME 5
#define VMIN 6
#define VSUSP 10
#define VSTART 8
#define VSTOP 9
#define VEOL 11
#define VWERASE 14
#define VLNEXT 15
#define VEOL2 16
/* TCSETS rejects unsupported physical modes. */
#define IGNBRK 0x001
#define BRKINT 0x002
#define IGNPAR 0x004
#define PARMRK 0x008
#define INPCK 0x010
#define ISTRIP 0x020
#define INLCR 0x040
#define IGNCR 0x080
#define ICRNL 0x100
#define IXON 0x400
#define IXANY 0x800
#define IXOFF 0x1000
#define OPOST 1
#define ONLCR 4
#define ECHOCTL 0x200
#define ECHOE 0x10
#define ECHOK 0x20
#define ECHONL 0x40
#define NOFLSH 0x80
#define IEXTEN 0x8000
#define ISIG 1
#define ICANON 2
#define ECHO 8
#define TOSTOP 0x100
#define CSIZE 0x30
#define CS5 0
#define CS6 0x10
#define CS7 0x20
#define CS8 0x30
#define CSTOPB 0x40
#define CREAD 0x80
#define PARENB 0x100
#define PARODD 0x200
#define HUPCL 0x400
#define CLOCAL 0x800
#define B0 0
#define B50 1
#define B75 2
#define B110 3
#define B134 4
#define B150 5
#define B200 6
#define B300 7
#define B600 8
#define B1200 9
#define B1800 10
#define B2400 11
#define B4800 12
#define B9600 13
#define B19200 14
#define B38400 15
#define TCSANOW 0
#define TCSADRAIN 1
#define TCSAFLUSH 2
#define TCIFLUSH 0
#define TCOFLUSH 1
#define TCIOFLUSH 2
int tcflush(int,int);
int tcdrain(int);
pid_t tcgetsid(int);
int tcgetattr(int,struct termios *);
int tcsetattr(int,int,const struct termios *);
void cfmakeraw(struct termios *);
speed_t cfgetispeed(const struct termios *);
speed_t cfgetospeed(const struct termios *);
int cfsetispeed(struct termios *,speed_t);
int cfsetospeed(struct termios *,speed_t);
__END_DECLS
#endif
