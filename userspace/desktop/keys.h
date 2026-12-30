#ifndef MIRAGE_DESKTOP_KEYS_H
#define MIRAGE_DESKTOP_KEYS_H
#include <stdint.h>
typedef struct { unsigned shift,ctrl,alt,caps,caps_down,num,num_down; } Keys;
void keys_resync(Keys *k);
int keys_text(Keys *k,uint16_t code,int down);
#endif
