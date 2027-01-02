#ifndef MIRAGE_WPA2_H
#define MIRAGE_WPA2_H
#include <stdint.h>
#include <stddef.h>
#define WPA_FRAME_MAX 1800
typedef struct {
    uint8_t mac[6],ap[6],ptk[48],gtk[16],anonce[32],snonce[32],gtk_id;
    uint64_t replay,tx_pn,rx_pn,group_pn;
    int ready,derived;
} Wpa2;
void wpa_wipe(void *,size_t);
int wpa_m2(Wpa2 *,const uint8_t pmk[32],const uint8_t *,size_t,uint8_t *,size_t *);
int wpa_m4(Wpa2 *,const uint8_t *,size_t,uint8_t *,size_t *);
size_t wpa_seal(Wpa2 *,const uint8_t *,size_t,uint8_t *,size_t);
size_t wpa_open(Wpa2 *,const uint8_t *,size_t,uint8_t *,size_t);
void wpa_aes_test(const uint8_t *,const uint8_t *,uint8_t *,int);
#endif
