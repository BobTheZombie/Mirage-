#ifndef _MIRAGE_MIRAGE_SYSCALL_H
#define _MIRAGE_MIRAGE_SYSCALL_H
#include <stdint.h>
#include <mirage/abi-numbers.h>
#include <features.h>
__BEGIN_DECLS
/* Raw result: success or encoded Mirage error. Not a Linux syscall. */
unsigned long mirage_syscall6(unsigned long,unsigned long,unsigned long,unsigned long,unsigned long,unsigned long,unsigned long);
int mirage_error_to_errno(unsigned long);
__END_DECLS
#endif /* _MIRAGE_MIRAGE_SYSCALL_H */
