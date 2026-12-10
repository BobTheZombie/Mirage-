#ifndef _MIRAGE_SYS_SYSCALL_H
#define _MIRAGE_SYS_SYSCALL_H
/* Explicit native ABI only. Linux SYS_* numbers and variadic syscall()
 * are deliberately not advertised: matching names need not have matching
 * calling conventions or semantics. Use mirage_syscall6 with generated
 * MIRAGE_SYS_* constants and translate the raw result explicitly. */
#include <mirage/syscall.h>
#endif /* _MIRAGE_SYS_SYSCALL_H */
