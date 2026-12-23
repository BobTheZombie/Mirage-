#include <mirage/accel.h>
#include <assert.h>
#include <stdio.h>
#include <string.h>
int main(void){
    uint32_t f=mirage_accel_features();
    assert(mirage_ctz64(0)==64&&mirage_ctz64(0x100)==8);
    assert(mirage_pdep64(5,0x55)==0x11&&mirage_pext64(0x11,0x55)==5);
    assert(mirage_crc32c(0,"123456789",9)==0xe3069283u);
    assert(mirage_crc32c(mirage_crc32c(0,"1234",4),"56789",5)==0xe3069283u);
    unsigned char a[100],b[100],d[100];
    for(unsigned i=0;i<100;i++){a[i]=(unsigned char)(i*11);b[i]=(unsigned char)(i*7);d[i]=0xa5;}
    mirage_xor_bytes(d+1,a+2,b+3,95);
    assert(d[0]==0xa5&&d[96]==0xa5);
    for(unsigned i=0;i<95;i++)assert(d[i+1]==(a[i+2]^b[i+3]));
    mirage_xor_bytes(d+1,d+1,b+3,95);
    assert(!memcmp(d+1,a+2,95));
    const uint8_t key[16]={0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15};
    const uint8_t in[16]={0x00,0x11,0x22,0x33,0x44,0x55,0x66,0x77,0x88,0x99,0xaa,0xbb,0xcc,0xdd,0xee,0xff};
    const uint8_t expected[16]={0x69,0xc4,0xe0,0xd8,0x6a,0x7b,0x04,0x30,0xd8,0xcd,0xb7,0x80,0x70,0xb4,0xc5,0x5a};
    memset(d,0xa5,sizeof d);
    if(f&MIRAGE_ACCEL_AES){assert(mirage_aes128_encrypt_block(d,in,key)==0);assert(!memcmp(d,expected,16));}
    else{assert(mirage_aes128_encrypt_block(d,in,key)==-1);for(unsigned i=0;i<16;i++)assert(d[i]==0xa5);}
    uint32_t sha[8]={0x6a09e667,0xbb67ae85,0x3c6ef372,0xa54ff53a,0x510e527f,0x9b05688c,0x1f83d9ab,0x5be0cd19};
    const uint32_t digest[8]={0xba7816bf,0x8f01cfea,0x414140de,0x5dae2223,0xb00361a3,0x96177a9c,0xb410ff61,0xf20015ad};
    uint8_t block[64]={ 'a','b','c',0x80 };block[63]=24;
    mirage_sha256_compress(sha,block);assert(!memcmp(sha,digest,32));
    printf("accel-smoke: PASS features=0x%x\n",f);return 0;
}
