#ifndef _MIRAGE_TERMIOS_H
#define _MIRAGE_TERMIOS_H
#include <stdint.h>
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
#define ICRNL 0x100
#define ISIG 1
#define ICANON 2
#define ECHO 8
#define TOSTOP 0x100
#define CS8 0x30
#define CREAD 0x80
#define B0 0
#define B38400 15
#define TCSANOW 0
#define TCSADRAIN 1
#define TCSAFLUSH 2
int tcgetattr(int,struct termios *);
int tcsetattr(int,int,const struct termios *);
void cfmakeraw(struct termios *);
speed_t cfgetispeed(const struct termios *);
speed_t cfgetospeed(const struct termios *);
int cfsetispeed(struct termios *,speed_t);
int cfsetospeed(struct termios *,speed_t);
__END_DECLS
#endif
