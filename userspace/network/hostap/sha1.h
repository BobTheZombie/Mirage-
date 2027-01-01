#ifndef MIRAGE_HOSTAP_SHA1_H
#define MIRAGE_HOSTAP_SHA1_H
#include "common.h"
#define SHA1_MAC_LEN 20
int hmac_sha1_vector(const u8 *,size_t,size_t,const u8 *[],const size_t *,u8 *);
int hmac_sha1(const u8 *,size_t,const u8 *,size_t,u8 *);
int pbkdf2_sha1(const char *,const u8 *,size_t,int,u8 *,size_t);
#endif
