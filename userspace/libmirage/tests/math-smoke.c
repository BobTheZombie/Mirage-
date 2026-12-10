#include <math.h>
#include <assert.h>
#include <errno.h>
#include <stdlib.h>
#include <string.h>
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
    char *end;
    errno=0;
    assert(strtod(" \t-12.5e1tail",&end)==-125.0 && !strcmp(end,"tail") && errno==0);
    assert(strtof("0x1.8p+2!",&end)==6.0f && *end=='!');
    assert(strtold("0x1.0000000000000002p0",&end)==0x1.0000000000000002p0L && !*end);
    assert(strtod(".125",&end)==0.125 && !*end);
    assert(strtod("001.25",&end)==1.25 && !*end);
    assert(strtod("12e-",&end)==12 && !strcmp(end,"e-"));
    assert(strtod("0x",&end)==0 && *end=='x');
    const char *invalid="  +.";
    assert(strtod(invalid,&end)==0 && end==invalid);
    assert(signbit(strtod("-0e99999",&end)) && !*end && errno==0);
    assert(isinf(strtod("-InFiNiTy!",&end)) && *end=='!' && errno==0);
    assert(isnan(strtod("NaN(payload)!",&end)) && *end=='!' && errno==0);
    assert(isnan(strtod("nan(unfinished",&end)) && *end=='(');
    assert(atof("2.5")==2.5);
    errno=0;assert(isinf(strtod("1e99999",&end)) && errno==ERANGE && !*end);
    errno=0;assert(strtod("-1e-99999",&end)==0 && errno==ERANGE && !*end);
    errno=0;assert(strtod("0x1p-1074",&end)==0x1p-1074 && errno==ERANGE && !*end);
    errno=0;assert(isinf(strtof("1e100",&end)) && errno==ERANGE);
    errno=0;assert(strtof("0x1p-149",&end)==0x1p-149f && errno==ERANGE);
    errno=0;assert(isfinite(strtold("1e4000",&end)) && errno==0);
    errno=0;assert(isinf(strtold("1e5000",&end)) && errno==ERANGE);
    return 0;
}
