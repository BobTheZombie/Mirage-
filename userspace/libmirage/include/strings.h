#ifndef _MIRAGE_STRINGS_H
#define _MIRAGE_STRINGS_H
#include <stddef.h>
#include <features.h>
__BEGIN_DECLS
void bzero(void *,size_t);
void bcopy(const void *,void *,size_t);
int bcmp(const void *,const void *,size_t);
int strcasecmp(const char *,const char *);
int strncasecmp(const char *,const char *,size_t);
__END_DECLS
#endif /* _MIRAGE_STRINGS_H */
