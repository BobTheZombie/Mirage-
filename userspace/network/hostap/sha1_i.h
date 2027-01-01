#ifndef MIRAGE_HOSTAP_SHA1_I_H
#define MIRAGE_HOSTAP_SHA1_I_H
#include "common.h"
struct SHA1Context{u32 state[5],count[2];u8 buffer[64];};
void SHA1Init(struct SHA1Context *);
void SHA1Update(struct SHA1Context *,const void *,u32);
void SHA1Final(unsigned char[20],struct SHA1Context *);
#endif
