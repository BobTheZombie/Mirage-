#ifndef _MIRAGE_SETJMP_H
#define _MIRAGE_SETJMP_H
#include <features.h>
__BEGIN_DECLS
/* x86-64 SysV integer ABI: rbx, rbp, r12-r15, rsp, rip.
   Does not unwind a kernel signal frame or save vector registers. */
typedef unsigned long jmp_buf[8];
int setjmp(jmp_buf) __attribute__((returns_twice));
int _setjmp(jmp_buf) __attribute__((returns_twice));
void longjmp(jmp_buf,int) __MIRAGE_NORETURN;
void _longjmp(jmp_buf,int) __MIRAGE_NORETURN;
/* First eight words use the setjmp ABI; then save-mask flag and mask. */
typedef unsigned long sigjmp_buf[11];
int sigsetjmp(sigjmp_buf,int) __attribute__((returns_twice));
void siglongjmp(sigjmp_buf,int) __MIRAGE_NORETURN;
__END_DECLS
#endif
