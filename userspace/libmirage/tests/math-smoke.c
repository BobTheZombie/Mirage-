#include <math.h>
#include <assert.h>
#include <errno.h>
int main(void){
    volatile double x=-3.75,y=2.0;
    int e;
    assert(floor(x)==-4.0&&ceil(x)==-3.0&&trunc(x)==-3.0);
    assert(round(x)==-4.0&&round(-0.5)==-1.0);
    assert(signbit(copysign(0.0,x)));
    assert(fabs(x)==3.75&&sqrt(y*y)==2.0);
    assert(ldexp(0.75,4)==12.0);
    assert(frexp(x,&e)==-0.9375&&e==2);
    assert(fmod(x,y)==-1.75&&remainder(x,y)==0.25);
    double ip;assert(modf(x,&ip)==-0.75&&ip==-3.0);
    assert(isnan(NAN)&&isinf(INFINITY)&&isfinite(x));
    assert(fpclassify(0x1p-1074)==FP_SUBNORMAL);
    errno=0;assert(isnan(sqrt(x))&&errno==EDOM);
    errno=0;assert(isinf(ldexp(y,2000))&&errno==ERANGE);
    return 0;
}
