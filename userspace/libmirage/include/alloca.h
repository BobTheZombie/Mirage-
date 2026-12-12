#ifndef _MIRAGE_ALLOCA_H
#define _MIRAGE_ALLOCA_H
#include <stddef.h>
#define alloca(n) __builtin_alloca(n)
#endif
