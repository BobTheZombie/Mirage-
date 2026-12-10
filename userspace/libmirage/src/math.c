/* Baseline x86-64 math primitives. No host libm dependency. */
#include <math.h>
#include <errno.h>
#include <limits.h>
long double fabsl(long double x){return __builtin_fabsl(x);}
double fabs(double x){return __builtin_fabs(x);}
float fabsf(float x){return __builtin_fabsf(x);}
long double copysignl(long double x,long double y){return __builtin_copysignl(x,y);}
double copysign(double x,double y){return __builtin_copysign(x,y);}
float copysignf(float x,float y){return __builtin_copysignf(x,y);}
/* x87 rounding control is restored before returning. */
static long double integral(long double x,unsigned mode){
    if(!isfinite(x)||x==0)return x;
    unsigned short old,cw;
    __asm__ volatile("fnstcw %0":"=m"(old));
    cw=(unsigned short)((old&~0xc00u)|mode);
    __asm__ volatile("fldcw %2; frndint; fldcw %3":"=t"(x):"0"(x),"m"(cw),"m"(old):"memory");
    return x;
}
long double floorl(long double x){return integral(x,0x400);}
long double ceill(long double x){return integral(x,0x800);}
long double truncl(long double x){return integral(x,0xc00);}
long double roundl(long double x){
    if(!isfinite(x)||x==0)return x;
    long double a=fabsl(x),i=truncl(a);
    if(a-i>=0.5L)i+=1;
    return copysignl(i,x);
}
long double sqrtl(long double x){
    if(x<0){errno=EDOM;return __builtin_nanl("");}
    __asm__("fsqrt":"=t"(x):"0"(x));return x;
}
#define UNARY(name) \
    double name(double x){return (double)name##l((long double)x);} \
    float name##f(float x){return (float)name##l((long double)x);}
UNARY(floor)
UNARY(ceil)
UNARY(trunc)
UNARY(round)
UNARY(sqrt)
/* FSCALE uses the truncated integer value in ST(1). */
long double scalbnl(long double x,int n){
    if(!isfinite(x)||x==0||!n)return x;
    long double e=n,r;
    __asm__("fscale":"=t"(r):"0"(x),"u"(e));
    if(!isfinite(r)||r==0||fpclassify(r)==FP_SUBNORMAL)errno=ERANGE;
    return r;
}
double scalbn(double x,int n){
    double r=(double)scalbnl(x,n);
    if(isfinite(x)&&x!=0&&(!isfinite(r)||r==0||fpclassify(r)==FP_SUBNORMAL))errno=ERANGE;
    return r;
}
float scalbnf(float x,int n){
    float r=(float)scalbnl(x,n);
    if(isfinite(x)&&x!=0&&(!isfinite(r)||r==0||fpclassify(r)==FP_SUBNORMAL))errno=ERANGE;
    return r;
}
long double ldexpl(long double x,int n){return scalbnl(x,n);}
double ldexp(double x,int n){return scalbn(x,n);}
float ldexpf(float x,int n){return scalbnf(x,n);}
long double frexpl(long double x,int *e){
    *e=0;if(!isfinite(x)||x==0)return x;
    long double a=fabsl(x);
    /* Coarse steps bound the work even for extended-precision subnormals. */
    while(a>=0x1p64L){a*=0x1p-64L;*e+=64;}
    while(a<0x1p-64L){a*=0x1p64L;*e-=64;}
    while(a>=1){a*=0.5L;++*e;}
    while(a<0.5L){a*=2;--*e;}
    return copysignl(a,x);
}
double frexp(double x,int *e){return (double)frexpl(x,e);}
float frexpf(float x,int *e){return (float)frexpl(x,e);}
long double modfl(long double x,long double *i){
    *i=truncl(x);
    return isinf(x)||x==*i?copysignl(0,x):x-*i;
}
double modf(double x,double *i){long double q;long double r=modfl(x,&q);*i=(double)q;return (double)r;}
float modff(float x,float *i){long double q;long double r=modfl(x,&q);*i=(float)q;return (float)r;}
static long double rem(long double x,long double y,int nearest){
    if(isnan(x)||isnan(y))return x+y;
    if(isinf(x)||y==0){errno=EDOM;return __builtin_nanl("");}
    if(isinf(y)||x==0)return x;
    long double r;
    if(nearest){
        __asm__ volatile("1: fprem1; fnstsw %%ax; test $0x400,%%ax; jnz 1b":"=t"(r):"0"(x),"u"(y):"ax","cc");
    }else{
        __asm__ volatile("1: fprem; fnstsw %%ax; test $0x400,%%ax; jnz 1b":"=t"(r):"0"(x),"u"(y):"ax","cc");
    }
    return r;
}
long double fmodl(long double x,long double y){return rem(x,y,0);}
long double remainderl(long double x,long double y){return rem(x,y,1);}
double fmod(double x,double y){return (double)fmodl(x,y);}
float fmodf(float x,float y){return (float)fmodl(x,y);}
double remainder(double x,double y){return (double)remainderl(x,y);}
float remainderf(float x,float y){return (float)remainderl(x,y);}
