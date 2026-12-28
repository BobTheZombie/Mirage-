#ifndef _MIRAGE_MATH_H
#define _MIRAGE_MATH_H
#include <features.h>
#define HUGE_VAL (__builtin_huge_val())
#define HUGE_VALF (__builtin_huge_valf())
#define HUGE_VALL (__builtin_huge_vall())
#define INFINITY (__builtin_inff())
#define NAN (__builtin_nanf(""))
#define FP_NAN 0
#define FP_INFINITE 1
#define FP_ZERO 2
#define FP_SUBNORMAL 3
#define FP_NORMAL 4
#define FP_ILOGB0 (-__INT_MAX__-1)
#define FP_ILOGBNAN FP_ILOGB0
#define MATH_ERRNO 1
#define MATH_ERREXCEPT 2
/* Only selected domain/range errors are currently reported through errno. */
#define math_errhandling MATH_ERRNO
#define fpclassify(x) __builtin_fpclassify(FP_NAN,FP_INFINITE,FP_NORMAL,FP_SUBNORMAL,FP_ZERO,(x))
#define isfinite(x) __builtin_isfinite(x)
#define isinf(x) __builtin_isinf_sign(x)
#define isnan(x) __builtin_isnan(x)
#define isnormal(x) __builtin_isnormal(x)
#define signbit(x) __builtin_signbit(x)
#define isgreater(x,y) __builtin_isgreater(x,y)
#define isgreaterequal(x,y) __builtin_isgreaterequal(x,y)
#define isless(x,y) __builtin_isless(x,y)
#define islessequal(x,y) __builtin_islessequal(x,y)
#define islessgreater(x,y) __builtin_islessgreater(x,y)
#define isunordered(x,y) __builtin_isunordered(x,y)
#define M_E 2.7182818284590452354
#define M_LOG2E 1.4426950408889634074
#define M_LOG10E 0.43429448190325182765
#define M_LN2 0.69314718055994530942
#define M_LN10 2.30258509299404568402
#define M_PI 3.14159265358979323846
#define M_PI_2 1.57079632679489661923
#define M_PI_4 0.78539816339744830962
#define M_1_PI 0.31830988618379067154
#define M_2_PI 0.63661977236758134308
#define M_2_SQRTPI 1.12837916709551257390
#define M_SQRT2 1.41421356237309504880
#define M_SQRT1_2 0.70710678118654752440
__BEGIN_DECLS
float fabsf(float);
double fabs(double);
long double fabsl(long double);
float floorf(float);
double floor(double);
long double floorl(long double);
float ceilf(float);
double ceil(double);
long double ceill(long double);
float truncf(float);
double trunc(double);
long double truncl(long double);
float roundf(float);
double round(double);
long double roundl(long double);
float sqrtf(float);
double sqrt(double);
long double sqrtl(long double);
float copysignf(float,float);
double copysign(double,double);
long double copysignl(long double,long double);
float fmodf(float,float);
double fmod(double,double);
long double fmodl(long double,long double);
float remainderf(float,float);
double remainder(double,double);
long double remainderl(long double,long double);
float ldexpf(float,int);
double ldexp(double,int);
long double ldexpl(long double,int);
float scalbnf(float,int);
double scalbn(double,int);
long double scalbnl(long double,int);
float frexpf(float,int *);
double frexp(double,int *);
long double frexpl(long double,int *);
float modff(float,float *);
double modf(double,double *);
long double modfl(long double,long double *);
float acosf(float);
double acos(double);
long double acosl(long double);
float asinf(float);
double asin(double);
long double asinl(long double);
float atanf(float);
double atan(double);
long double atanl(long double);
float cosf(float);
double cos(double);
long double cosl(long double);
float coshf(float);
double cosh(double);
long double coshl(long double);
float expf(float);
double exp(double);
long double expl(long double);
float logf(float);
double log(double);
long double logl(long double);
float log10f(float);
double log10(double);
long double log10l(long double);
float log2f(float);
double log2(double);
long double log2l(long double);
float sinf(float);
double sin(double);
long double sinl(long double);
float sinhf(float);
double sinh(double);
long double sinhl(long double);
float tanf(float);
double tan(double);
long double tanl(long double);
float tanhf(float);
double tanh(double);
long double tanhl(long double);
float exp2f(float);
double exp2(double);
long double exp2l(long double);
float expm1f(float);
double expm1(double);
long double expm1l(long double);
float log1pf(float);
double log1p(double);
long double log1pl(long double);
float atan2f(float,float);
double atan2(double,double);
long double atan2l(long double,long double);
float powf(float,float);
double pow(double,double);
long double powl(long double,long double);
double acosh(double);
double asinh(double);
double atanh(double);
double erf(double);
double erfc(double);
double cbrt(double);
double hypot(double,double);
double nextafter(double,double);
__END_DECLS
#endif
