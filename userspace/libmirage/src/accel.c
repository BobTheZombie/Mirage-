#include <mirage/accel.h>
typedef unsigned char u8;
typedef int v4si __attribute__((vector_size(16)));
typedef long long v2di __attribute__((vector_size(16)));
typedef unsigned char v32u8 __attribute__((vector_size(32),aligned(1),may_alias));
typedef unsigned char v16u8 __attribute__((vector_size(16),aligned(1),may_alias));
#define TARGET(x) __attribute__((target(x),noinline))
static void cpuid(uint32_t leaf,uint32_t sub,uint32_t *a,uint32_t *b,uint32_t *c,uint32_t *d){
    __asm__ volatile("cpuid":"=a"(*a),"=b"(*b),"=c"(*c),"=d"(*d):"0"(leaf),"2"(sub));
}
uint32_t mirage_accel_features(void){
    uint32_t a,b,c,d,f=0,max,ext,ymm=0;
    cpuid(0,0,&max,&b,&c,&d);
    if(max>=1){
        cpuid(1,0,&a,&b,&c,&d);
        if(d&(1u<<26))f|=MIRAGE_ACCEL_SSE2;
        if(c&(1u<<25))f|=MIRAGE_ACCEL_AES;
        if(c&(1u<<20))f|=MIRAGE_ACCEL_CRC32C;
        if((c&((1u<<27)|(1u<<28)))==((1u<<27)|(1u<<28))){
            __asm__ volatile("xgetbv":"=a"(a),"=d"(d):"c"(0));
            ymm=(a&6u)==6u;
        }
    }
    if(max>=7){
        cpuid(7,0,&a,&b,&c,&d);
        if(b&(1u<<3))f|=MIRAGE_ACCEL_BMI1;
        if(b&(1u<<8))f|=MIRAGE_ACCEL_BMI2;
        if(b&(1u<<29))f|=MIRAGE_ACCEL_SHA;
        if(ymm&&(b&(1u<<5)))f|=MIRAGE_ACCEL_AVX2;
    }
    cpuid(0x80000000u,0,&ext,&b,&c,&d);
    if(ext>=0x80000007u){
        cpuid(0x80000007u,0,&a,&b,&c,&d);
        if(d&(1u<<8))f|=MIRAGE_ACCEL_INVARIANT_TSC;
    }
#if defined(MIRAGE_ACCEL_TEST_MASK) && !defined(__MIRAGE__)
    // Host regression builds only: force missing capabilities without
    // executing unsupported instructions or adding a production override.
    f &= (uint32_t)MIRAGE_ACCEL_TEST_MASK;
#endif
    return f;
}
static TARGET("bmi") unsigned tzcnt_hw(uint64_t v){
    uint64_t r;__asm__("tzcnt %1,%0":"=r"(r):"r"(v):"cc");return (unsigned)r;
}
unsigned mirage_ctz64(uint64_t v){
    if(mirage_accel_features()&MIRAGE_ACCEL_BMI1)return tzcnt_hw(v);
    return v?(unsigned)__builtin_ctzll(v):64u;
}
static TARGET("bmi2") uint64_t pdep_hw(uint64_t v,uint64_t m){return __builtin_ia32_pdep_di(v,m);}
static TARGET("bmi2") uint64_t pext_hw(uint64_t v,uint64_t m){return __builtin_ia32_pext_di(v,m);}
uint64_t mirage_pdep64(uint64_t v,uint64_t m){
    if(mirage_accel_features()&MIRAGE_ACCEL_BMI2)return pdep_hw(v,m);
    uint64_t r=0;while(m){uint64_t bit=m&-m;if(v&1)r|=bit;v>>=1;m&=m-1;}return r;
}
uint64_t mirage_pext64(uint64_t v,uint64_t m){
    if(mirage_accel_features()&MIRAGE_ACCEL_BMI2)return pext_hw(v,m);
    uint64_t r=0,out=1;while(m){uint64_t bit=m&-m;if(v&bit)r|=out;out<<=1;m&=m-1;}return r;
}
static TARGET("sse4.2") uint32_t crc_hw(uint32_t c,const u8 *p,size_t n){
    while(n>=8){uint64_t x;__asm__("movq (%1),%0":"=r"(x):"r"(p):"memory");
        c=(uint32_t)__builtin_ia32_crc32di(c,x);p+=8;n-=8;}
    while(n--){c=__builtin_ia32_crc32qi(c,*p++);}return c;
}
uint32_t mirage_crc32c(uint32_t previous,const void *data,size_t n){
    const u8 *p=data;uint32_t c=~previous;
    if(n>=8&&(mirage_accel_features()&MIRAGE_ACCEL_CRC32C))return ~crc_hw(c,p,n);
    while(n--){c^=*p++;for(unsigned i=0;i<8;i++)c=(c>>1)^(0x82f63b78u&-(c&1u));}
    return ~c;
}
static TARGET("avx2") void xor_avx2(u8 *d,const u8 *a,const u8 *b,size_t n){
    while(n>=32){*(v32u8 *)d=*(const v32u8 *)a^*(const v32u8 *)b;d+=32;a+=32;b+=32;n-=32;}
    __asm__ volatile("vzeroupper":::"memory");
    while(n--)*d++=*a++^*b++;
}
static TARGET("sse2") void xor_sse2(u8 *d,const u8 *a,const u8 *b,size_t n){
    while(n>=16){*(v16u8 *)d=*(const v16u8 *)a^*(const v16u8 *)b;d+=16;a+=16;b+=16;n-=16;}
    while(n--)*d++=*a++^*b++;
}
void mirage_xor_bytes(void *dst,const void *a,const void *b,size_t n){
    uint32_t f=mirage_accel_features();
    if(n>=32&&(f&MIRAGE_ACCEL_AVX2))xor_avx2(dst,a,b,n);
    else if(n>=16&&(f&MIRAGE_ACCEL_SSE2))xor_sse2(dst,a,b,n);
    else{u8 *d=dst;const u8 *x=a,*y=b;while(n--)*d++=*x++^*y++;}
}
static TARGET("aes,sse2") void aes128_hw(u8 *out,const u8 *in,const u8 *key){
    v2di k=(v2di)*(const v16u8 *)key;
    v2di s=(v2di)*(const v16u8 *)in^k;
#define ROUND(RC,OP) do{ \
    v2di t=(v2di)__builtin_ia32_aeskeygenassist128(k,RC); \
    t=(v2di)__builtin_ia32_pshufd((v4si)t,255); \
    k^=__builtin_ia32_pslldqi128(k,32); \
    k^=__builtin_ia32_pslldqi128(k,64);k^=t; \
    s=__builtin_ia32_##OP##128(s,k); \
}while(0)
    ROUND(0x01,aesenc);ROUND(0x02,aesenc);ROUND(0x04,aesenc);
    ROUND(0x08,aesenc);ROUND(0x10,aesenc);ROUND(0x20,aesenc);
    ROUND(0x40,aesenc);ROUND(0x80,aesenc);ROUND(0x1b,aesenc);
    ROUND(0x36,aesenclast);
#undef ROUND
    *(v16u8 *)out=(v16u8)s;
}
int mirage_aes128_encrypt_block(u8 out[16],const u8 in[16],const u8 key[16]){
    if(!(mirage_accel_features()&MIRAGE_ACCEL_AES))return -1;
    aes128_hw(out,in,key);return 0;
}
static const uint32_t K[64]={
0x428a2f98,0x71374491,0xb5c0fbcf,0xe9b5dba5,0x3956c25b,0x59f111f1,0x923f82a4,0xab1c5ed5,
0xd807aa98,0x12835b01,0x243185be,0x550c7dc3,0x72be5d74,0x80deb1fe,0x9bdc06a7,0xc19bf174,
0xe49b69c1,0xefbe4786,0x0fc19dc6,0x240ca1cc,0x2de92c6f,0x4a7484aa,0x5cb0a9dc,0x76f988da,
0x983e5152,0xa831c66d,0xb00327c8,0xbf597fc7,0xc6e00bf3,0xd5a79147,0x06ca6351,0x14292967,
0x27b70a85,0x2e1b2138,0x4d2c6dfc,0x53380d13,0x650a7354,0x766a0abb,0x81c2c92e,0x92722c85,
0xa2bfe8a1,0xa81a664b,0xc24b8b70,0xc76c51a3,0xd192e819,0xd6990624,0xf40e3585,0x106aa070,
0x19a4c116,0x1e376c08,0x2748774c,0x34b0bcb5,0x391c0cb3,0x4ed8aa4a,0x5b9cca4f,0x682e6ff3,
0x748f82ee,0x78a5636f,0x84c87814,0x8cc70208,0x90befffa,0xa4506ceb,0xbef9a3f7,0xc67178f2};
static uint32_t rotr(uint32_t x,unsigned n){return (x>>n)|(x<<(32-n));}
static void sha_scalar(uint32_t s[8],const uint32_t wk[64]){
    uint32_t a=s[0],b=s[1],c=s[2],d=s[3],e=s[4],f=s[5],g=s[6],h=s[7];
    for(unsigned i=0;i<64;i++){
        uint32_t t=h+(rotr(e,6)^rotr(e,11)^rotr(e,25))+((e&f)^(~e&g))+wk[i];
        uint32_t u=(rotr(a,2)^rotr(a,13)^rotr(a,22))+((a&b)^(a&c)^(b&c));
        h=g;g=f;f=e;e=d+t;d=c;c=b;b=a;a=t+u;
    }
    s[0]+=a;s[1]+=b;s[2]+=c;s[3]+=d;s[4]+=e;s[5]+=f;s[6]+=g;s[7]+=h;
}
static TARGET("sha,sse2") void sha_hw(uint32_t s[8],const uint32_t wk[64]){
    v4si a={(int)s[5],(int)s[4],(int)s[1],(int)s[0]};
    v4si b={(int)s[7],(int)s[6],(int)s[3],(int)s[2]};
    for(unsigned i=0;i<64;i+=4){
        v4si m={(int)wk[i],(int)wk[i+1],(int)wk[i+2],(int)wk[i+3]};
        b=__builtin_ia32_sha256rnds2(b,a,m);
        m=__builtin_ia32_pshufd(m,0x0e);
        a=__builtin_ia32_sha256rnds2(a,b,m);
    }
    s[0]+=(uint32_t)a[3];s[1]+=(uint32_t)a[2];s[2]+=(uint32_t)b[3];s[3]+=(uint32_t)b[2];
    s[4]+=(uint32_t)a[1];s[5]+=(uint32_t)a[0];s[6]+=(uint32_t)b[1];s[7]+=(uint32_t)b[0];
}
void mirage_sha256_compress(uint32_t s[8],const u8 block[64]){
    uint32_t w[64];
    for(unsigned i=0;i<16;i++){const u8 *p=block+4*i;w[i]=((uint32_t)p[0]<<24)|((uint32_t)p[1]<<16)|((uint32_t)p[2]<<8)|p[3];}
    for(unsigned i=16;i<64;i++){
        uint32_t a=w[i-15],b=w[i-2];
        w[i]=w[i-16]+(rotr(a,7)^rotr(a,18)^(a>>3))+w[i-7]+(rotr(b,17)^rotr(b,19)^(b>>10));
    }
    for(unsigned i=0;i<64;i++)w[i]+=K[i];
    if(mirage_accel_features()&MIRAGE_ACCEL_SHA)sha_hw(s,w);else sha_scalar(s,w);
}
