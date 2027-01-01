#ifndef MIRAGE_HOSTAP_COMMON_H
#define MIRAGE_HOSTAP_COMMON_H
#include "includes.h"
typedef uint8_t u8;
typedef uint32_t u32;
#define os_strlen strlen
#define os_memcpy memcpy
#define os_memset memset
#define TEST_FAIL() 0
static inline void forced_memzero(void *ptr,size_t len){
    volatile unsigned char *p=ptr;
    while(len--)*p++=0;
}
#endif
