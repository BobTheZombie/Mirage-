#ifndef _MIRAGE_ASSERT_H
#define _MIRAGE_ASSERT_H
#include <features.h>
__BEGIN_DECLS
void __mirage_assert_fail(const char *,const char *,int) __MIRAGE_NORETURN;
__END_DECLS
#endif /* _MIRAGE_ASSERT_H */
/* Re-evaluate NDEBUG each time this header is included. */
#undef assert
#ifdef NDEBUG
#define assert(e) ((void)0)
#else
#define assert(e) ((e)?(void)0:__mirage_assert_fail(#e,__FILE__,__LINE__))
#endif
