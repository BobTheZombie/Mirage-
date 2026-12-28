/* Baseline x86-64 math primitives. No host libm dependency. */
#include <math.h>
#include <errno.h>
#include <limits.h>
#include <stdlib.h>
#include <time.h>
#include <stdint.h>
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

/* Bootstrap C/POSIX floating parser. Retain an extended-precision
 * significand and scale after consuming the complete input. This is
 * not yet a correctly-rounded arbitrary-length decimal conversion. */
static int fp_digit(unsigned char c){
    if(c>='0'&&c<='9')return c-'0';
    if(c>='a'&&c<='f')return c-'a'+10;
    if(c>='A'&&c<='F')return c-'A'+10;
    return -1;
}
static int fp_space(unsigned char c){return c==' '||(c>=9&&c<=13);}
static int fp_word(const char *s,const char *word){
    while(*word){
        unsigned char c=(unsigned char)*s++;
        if(c>='A'&&c<='Z')c=(unsigned char)(c+('a'-'A'));
        if(c!=(unsigned char)*word++)return 0;
    }
    return 1;
}
static int fp_payload(unsigned char c){
    return (c>='0'&&c<='9')||(c>='a'&&c<='z')||(c>='A'&&c<='Z')||c=='_';
}
#define FP_EXP_CAP 1000000000L
static long fp_exp_add(long a,long b){
    long x=a+b;
    return x>FP_EXP_CAP?FP_EXP_CAP:x<-FP_EXP_CAP?-FP_EXP_CAP:x;
}
static long fp_exponent(const char **cursor,char lower,char upper){
    const char *s=*cursor;
    if(*s!=lower&&*s!=upper)return 0;
    const char *p=s+1;
    int neg=0;
    if(*p=='+'||*p=='-'){neg=*p=='-';++p;}
    if(*p<'0'||*p>'9')return 0;
    long n=0;
    while(*p>='0'&&*p<='9'){
        if(n<FP_EXP_CAP){n=n*10+(*p-'0');if(n>FP_EXP_CAP)n=FP_EXP_CAP;}
        ++p;
    }
    *cursor=p;
    return neg?-n:n;
}
static long double fp_decimal_scale(long double x,long exponent){
    static const long double powers[]={
        1e1L,1e2L,1e4L,1e8L,1e16L,1e32L,1e64L,
        1e128L,1e256L,1e512L,1e1024L,1e2048L,1e4096L
    };
    if(exponent>6000)return HUGE_VALL;
    if(exponent<-6000)return 0;
    unsigned long n=(unsigned long)(exponent<0?-exponent:exponent);
    for(unsigned i=0;n;i++,n>>=1){
        if(n&1)x=exponent<0?x/powers[i]:x*powers[i];
    }
    return x;
}
static long double fp_parse(const char *input,char **end,int *numeric_nonzero){
    const char *s=input;
    *numeric_nonzero=0;
    if(end)*end=(char *)input;
    while(fp_space((unsigned char)*s))++s;
    int negative=0;
    if(*s=='+'||*s=='-'){negative=*s=='-';++s;}
    if(fp_word(s,"inf")){
        s+=3;if(fp_word(s,"inity"))s+=5;
        if(end)*end=(char *)s;
        return negative?-HUGE_VALL:HUGE_VALL;
    }
    if(fp_word(s,"nan")){
        s+=3;
        if(*s=='('){
            const char *p=s+1;
            while(fp_payload((unsigned char)*p))++p;
            if(*p==')')s=p+1;
        }
        if(end)*end=(char *)s;
        return copysignl(__builtin_nanl(""),negative?-1.0L:1.0L);
    }
    int base=10,limit=19,unit=1;
    if(s[0]=='0'&&(s[1]=='x'||s[1]=='X')){
        const char *p=s+2;
        if(*p=='.')++p;
        if(fp_digit((unsigned char)*p)>=0){
            s+=2;base=16;limit=16;unit=4;
        }
    }
    unsigned long long mantissa=0;
    int count=0,any=0,point=0,discard=-1,sticky=0;
    long exponent=0;
    for(;;++s){
        if(*s=='.'&&!point){point=1;continue;}
        int d=fp_digit((unsigned char)*s);
        if(d<0||d>=base)break;
        any=1;
        if(point)exponent=fp_exp_add(exponent,-unit);
        if(!count&&!d)continue;
        if(count<limit){
            mantissa=mantissa*(unsigned)base+(unsigned)d;
            ++count;
        }else{
            exponent=fp_exp_add(exponent,unit);
            if(discard<0)discard=d;
            else if(d)sticky=1;
        }
    }
    if(!any)return 0;
    exponent=fp_exp_add(exponent,base==16?fp_exponent(&s,'p','P'):fp_exponent(&s,'e','E'));
    if(end)*end=(char *)s;
    if(!mantissa)return negative?-0.0L:0.0L;
    *numeric_nonzero=1;
    long double value=(long double)mantissa;
    if(base==16 && discard>=0){
        /* A leading hex digit below 8 leaves extra precision in the
         * 64-bit x87 significand. Keep the next nibble and sticky bit. */
        long double tail=(long double)discard/16.0L;
        if(sticky)tail+=1.0L/32.0L;
        value+=tail;
    }else if(discard>base/2||(discard==base/2&&(sticky||(mantissa&1))))value+=1;
    if(base==16){
        if(exponent>20000)value=HUGE_VALL;
        else if(exponent<-20000)value=0;
        else value=scalbnl(value,(int)exponent);
    }else value=fp_decimal_scale(value,exponent);
    return negative?-value:value;
}
#undef FP_EXP_CAP
/* Explicit nonzero tracking distinguishes literal zero/inf/nan from
 * finite input that overflowed or underflowed during conversion. */
#define STRTOFP(name,type) \
type name(const char *s,char **end){ \
    int saved=errno,nonzero; \
    type value=(type)fp_parse(s,end,&nonzero); \
    int kind=fpclassify(value); \
    errno=nonzero&&(kind==FP_INFINITE||kind==FP_ZERO||kind==FP_SUBNORMAL)?ERANGE:saved; \
    return value; \
}
STRTOFP(strtold,long double)
STRTOFP(strtod,double)
STRTOFP(strtof,float)
#undef STRTOFP
double atof(const char *s){return strtod(s,NULL);}

/* Bootstrap transcendental libm for the GCC runtime. x87 extended precision,
 * with bounded argument reduction. Not a correctly-rounded libm; very large
 * trigonometric arguments need a future multiword Payne-Hanek reduction. */
static const long double pi_l=3.141592653589793238462643383279502884L;
static const long double ln2_l=0.693147180559945309417232121458176568L;
static long double math_domain(void){errno=EDOM;return __builtin_nanl("");}
static long double math_range(long double x){errno=ERANGE;return x;}
static long double trig_reduce(long double x){
    if(fabsl(x)>0x1p20L)return remainderl(x,2*pi_l);
    return x;
}
long double sinl(long double x){
    if(isnan(x)||x==0)return x;
    if(isinf(x))return math_domain();
    x=trig_reduce(x);__asm__("fsin":"=t"(x):"0"(x));return x;
}
long double cosl(long double x){
    if(isnan(x))return x;
    if(isinf(x))return math_domain();
    x=trig_reduce(x);__asm__("fcos":"=t"(x):"0"(x));return x;
}
long double tanl(long double x){return sinl(x)/cosl(x);}
long double atan2l(long double y,long double x){
    long double r;
    if(isnan(x)||isnan(y))return x+y;
    __asm__("fpatan":"=t"(r):"0"(x),"u"(y):"st(1)");
    return r;
}
long double atanl(long double x){return atan2l(x,1);}
long double asinl(long double x){
    if(fabsl(x)>1)return math_domain();
    return atan2l(x,sqrtl((1-x)*(1+x)));
}
long double acosl(long double x){
    if(fabsl(x)>1)return math_domain();
    return atan2l(sqrtl((1-x)*(1+x)),x);
}
long double log2l(long double x){
    if(isnan(x))return x;
    if(x==0)return math_range(-HUGE_VALL);
    if(x<0)return math_domain();
    if(isinf(x))return x;
    long double r;
    __asm__("fyl2x":"=t"(r):"0"(x),"u"(1.0L):"st(1)");
    return r;
}
long double logl(long double x){return log2l(x)*ln2_l;}
long double log10l(long double x){return log2l(x)*0.301029995663981195213738894724493027L;}
long double exp2l(long double x){
    if(isnan(x))return x;
    if(isinf(x))return x<0?0:x;
    if(x>=16384)return math_range(HUGE_VALL);
    if(x<-16446)return math_range(0);
    long double n=integral(x,0),f=x-n;
    __asm__("f2xm1":"=t"(f):"0"(f));
    return scalbnl(1+f,(int)n);
}
long double expl(long double x){return exp2l(x/ln2_l);}
long double expm1l(long double x){
    if(fabsl(x)<=ln2_l){
        x/=ln2_l;__asm__("f2xm1":"=t"(x):"0"(x));return x;
    }
    return expl(x)-1;
}
long double log1pl(long double x){
    if(x==-1)return math_range(-HUGE_VALL);
    if(x<-1)return math_domain();
    if(fabsl(x)<0.25L){
        long double r;
        __asm__("fyl2xp1":"=t"(r):"0"(x),"u"(ln2_l):"st(1)");
        return r;
    }
    return logl(1+x);
}
long double powl(long double x,long double y){
    if(y==0||x==1)return 1;
    if(isnan(x)||isnan(y))return x+y;
    long double a=fabsl(x);
    if(isinf(y)){
        if(a==1)return 1;
        return ((a>1)==(y>0))?HUGE_VALL:0;
    }
    int integer=truncl(y)==y;
    int odd=integer&&fmodl(fabsl(y),2)==1;
    int negative=signbit(x)&&odd;
    if(a==0){
        long double v=y<0?math_range(HUGE_VALL):0;
        return negative?-v:v;
    }
    if(isinf(a)){
        long double v=y<0?0:HUGE_VALL;
        return negative?-v:v;
    }
    if(x<0&&!integer)return math_domain();
    long double v;
    if(integer&&fabsl(y)<=64){
        unsigned n=(unsigned)fabsl(y);long double factor=y<0?1/a:a;v=1;
        while(n){if(n&1)v*=factor;n>>=1;if(n)factor*=factor;}
        if(!isfinite(v)||v==0)errno=ERANGE;
    }else v=exp2l(y*log2l(a));
    return negative?-v:v;
}
long double sinhl(long double x){
    if(isnan(x)||isinf(x)||x==0)return x;
    long double a=fabsl(x),r;
    if(a<0.5L){long double t=expm1l(a);r=(t+t/(1+t))*0.5L;}
    else if(a>20)r=expl(a-ln2_l);
    else {long double e=expl(a);r=(e-1/e)*0.5L;}
    return copysignl(r,x);
}
long double coshl(long double x){
    long double a=fabsl(x);
    if(a>20)return expl(a-ln2_l);
    long double e=expl(a);return (e+1/e)*0.5L;
}
long double tanhl(long double x){
    if(isnan(x)||x==0)return x;
    long double a=fabsl(x);
    if(a>40)return copysignl(1,x);
    long double t=expm1l(2*a);return copysignl(t/(t+2),x);
}
#define TRANSCENDENTAL(name) \
    double name(double x){long double r=name##l(x);double v=(double)r; \
        if(isfinite(r)&&r!=0&&(!isfinite(v)||v==0)){errno=ERANGE;}return v;} \
    float name##f(float x){long double r=name##l(x);float v=(float)r; \
        if(isfinite(r)&&r!=0&&(!isfinite(v)||v==0)){errno=ERANGE;}return v;}
TRANSCENDENTAL(acos)
TRANSCENDENTAL(asin)
TRANSCENDENTAL(atan)
TRANSCENDENTAL(cos)
TRANSCENDENTAL(cosh)
TRANSCENDENTAL(exp)
TRANSCENDENTAL(log)
TRANSCENDENTAL(log10)
TRANSCENDENTAL(log2)
TRANSCENDENTAL(sin)
TRANSCENDENTAL(sinh)
TRANSCENDENTAL(tan)
TRANSCENDENTAL(tanh)
TRANSCENDENTAL(exp2)
TRANSCENDENTAL(expm1)
TRANSCENDENTAL(log1p)
#undef TRANSCENDENTAL
#define BINARY(name) \
    double name(double x,double y){long double r=name##l(x,y);double v=(double)r; \
        if(isfinite(r)&&r!=0&&(!isfinite(v)||v==0)){errno=ERANGE;}return v;} \
    float name##f(float x,float y){long double r=name##l(x,y);float v=(float)r; \
        if(isfinite(r)&&r!=0&&(!isfinite(v)||v==0)){errno=ERANGE;}return v;}
BINARY(atan2)
BINARY(pow)
#undef BINARY
/* Cast before subtraction to avoid signed time_t overflow. This lives in
 * the floating-point translation unit, not the general-regs-only time.c. */
double difftime(time_t end,time_t start){return (double)((long double)end-(long double)start);}

// Stable C99 inverse hyperbolic functions. Evaluate in extended precision
// and use log1p near the domain boundary to avoid cancellation.
double acosh(double x){
    if(isnan(x)||x==HUGE_VAL)return x;
    if(x<1)return (double)math_domain();
    if(x==1)return 0;
    long double a=x-1.0L;
    return (double)log1pl(a+sqrtl(a*(a+2)));
}
double asinh(double x){
    if(!isfinite(x)||x==0)return x;
    long double a=fabsl(x);
    return (double)copysignl(log1pl(a+a*a/(1+sqrtl(1+a*a))),x);
}
double atanh(double x){
    if(isnan(x)||x==0)return x;
    long double a=fabsl(x);
    if(a>1)return (double)math_domain();
    if(a==1)return (double)copysignl(math_range(HUGE_VALL),x);
    return (double)copysignl(0.5L*log1pl(2*a/(1-a)),x);
}
double cbrt(double x){
    if(!isfinite(x)||x==0)return x;
    long double a=fabsl(x), r=expl(logl(a)/3);
    for(int i=0;i<2;i++)r=(2*r+a/(r*r))/3;
    return (double)copysignl(r,x);
}
double hypot(double x,double y){
    if(isinf(x)||isinf(y))return HUGE_VAL;
    if(isnan(x)||isnan(y))return x+y;
    // A squared double fits in the x86 extended-precision range.
    long double a=x,b=y;
    double r=(double)sqrtl(a*a+b*b);
    if(isinf(r))errno=ERANGE;
    return r;
}
double nextafter(double x,double y){
    if(isnan(x)||isnan(y))return x+y;
    if(x==y)return y;
    union {double d;uint64_t u;} bits={.d=x};
    if(x==0){
        bits.u=UINT64_C(1)|(signbit(y)?UINT64_C(0x8000000000000000):0);
    }else if((x<y)==(x>0))++bits.u;
    else --bits.u;
    if(isinf(bits.d)&&isfinite(x))errno=ERANGE;
    else if(fpclassify(bits.d)==FP_SUBNORMAL||bits.d==0)errno=ERANGE;
    return bits.d;
}
// erf(x) = P(1/2,x*x), erfc(x) = Q(1/2,x*x).
// For small arguments use the convergent series for P; for large
// arguments use the continued fraction for Q (modified Lentz).
// The latter avoids cancellation in the exponentially small tail.
static void erf_positive(long double x,long double *p,long double *q){
    const long double inv_sqrt_pi=0.564189583547756286948079451560772586L;
    if(x==0){*p=0;*q=1;return;}
    if(x>=28){*p=1;*q=0;return;}
    long double z=x*x, scale=expl(-z)*x*inv_sqrt_pi;
    if(z<1.5L){
        long double term=2,sum=term;
        for(int n=1;n<=200;n++){
            term*=z/(n+0.5L);sum+=term;
            if(fabsl(term)<=fabsl(sum)*0x1p-63L)break;
        }
        *p=scale*sum;*q=1-*p;
    }else{
        const long double tiny=0x1p-1000L;
        long double b=z+0.5L,c=1/tiny,d=1/b,h=d;
        for(int n=1;n<=200;n++){
            long double a=-n*(n-0.5L);
            b+=2;d=a*d+b;if(fabsl(d)<tiny)d=tiny;
            c=b+a/c;if(fabsl(c)<tiny)c=tiny;
            d=1/d;long double delta=d*c;h*=delta;
            if(fabsl(delta-1)<=0x1p-62L)break;
        }
        *q=scale*h;*p=1-*q;
    }
}
double erf(double x){
    if(isnan(x)||x==0)return x;
    long double p,q;erf_positive(fabsl(x),&p,&q);
    return (double)copysignl(p,x);
}
double erfc(double x){
    if(isnan(x))return x;
    long double p,q;erf_positive(fabsl(x),&p,&q);
    double r=(double)(x<0?2-q:q);
    if(x>0&&isfinite(x)&&r==0)errno=ERANGE;
    return r;
}
