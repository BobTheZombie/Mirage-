#include <math.h>
#include <stdio.h>
#include <assert.h>
#include <errno.h>
#include <stdlib.h>
#include <string.h>
#include <ctype.h>
#include <time.h>
#include <wchar.h>
int main(void){
    assert(!isascii(-1)&&!isascii(-128)&&!isascii(256));
    for(int c=0;c<256;c++){
        assert(!!isascii(c)==(c<128));
        unsigned mask=(unsigned char)_ctype_[c+1];
        assert(!!(mask&_U)==!!isupper(c));
        assert(!!(mask&_L)==!!islower(c));
        assert(!!(mask&_N)==!!isdigit(c));
        assert(!!(mask&_S)==!!isspace(c));
        assert(!!(mask&_P)==!!ispunct(c));
        assert(!!(mask&_C)==!!iscntrl(c));
        assert(!!(mask&(_X|_N))==!!isxdigit(c));
        assert(!!(mask&(_U|_L|_N|_P|_B))==!!isprint(c));
    }
    volatile double angle=0.5,one=1.0,two=2.0;
    assert(fabs(sin(angle)-0.479425538604203)<1e-14);
    assert(fabs(cos(angle)-0.877582561890373)<1e-14);
    assert(fabs(tan(angle)-0.546302489843790)<1e-14);
    assert(fabs(asin(sin(angle))-angle)<1e-14);
    assert(fabs(acos(cos(angle))-angle)<1e-14);
    assert(fabs(atan2(one,-one)-2.356194490192345)<1e-14);
    assert(fabs(log(exp(two))-two)<1e-14);
    assert(fabs(log10(100.0)-two)<1e-14);
    assert(pow(-two,3.0)==-8.0&&pow(two,-3.0)==0.125);
    assert(fabs(sinh(one)-1.175201193643801)<1e-14);
    assert(fabs(cosh(one)-1.543080634815244)<1e-14);
    assert(fabs(tanh(one)-0.761594155955765)<1e-14);
    assert(fabs(acosh(two)-1.3169578969248166)<1e-14);
    assert(fabs(asinh(one)-0.881373587019543)<1e-14);
    assert(fabs(atanh(angle)-0.5493061443340548)<1e-14);
    assert(fabs(erf(one)-0.8427007929497149)<1e-14);
    assert(fabs(erfc(one)-0.15729920705028513)<1e-14);
    assert(cbrt(-8.0)==-2.0 && hypot(3.0,4.0)==5.0);
    assert(nextafter(one,two)==0x1.0000000000001p0);
    wchar_t *wend, tokens[]=L"alpha:beta", *state=NULL;
    assert(wcstol(L" -0x1f!",&wend,0)==-31 && *wend==L'!');
    assert(wcscmp(wcstok(tokens,L":",&state),L"alpha")==0);
    assert(wcscmp(wcstok(NULL,L":",&state),L"beta")==0);
    assert(wcstok(NULL,L":",&state)==NULL);
    assert(difftime((time_t)5,(time_t)8)==-3.0);
    errno=0;assert(isnan(acos(two))&&errno==EDOM);
    errno=0;assert(isinf(log(0.0))&&errno==ERANGE);
    volatile double x=-3.75,y=2.0;
    int e;
    assert(floor(x)==-4.0&&ceil(x)==-3.0&&trunc(x)==-3.0);
    assert(round(x)==-4.0&&round(-0.5)==-1.0);
    assert(signbit(copysign(0.0,x)));
    assert(fabs(x)==3.75&&sqrt(y*y)==2.0);
    assert(ldexp(0.75,4)==12.0);
    assert(frexp(x,&e)==-0.9375&&e==2);
    assert(fmod(x,y)==-1.75&&remainder(x,y)==0.25);
    assert(fabs(log(2.0)-M_LN2)<1e-14);
    assert(fabs(exp(1.0)-M_E)<1e-14);
    assert(pow(2.0,10.0)==1024.0&&pow(-2.0,3.0)==-8.0&&pow(4.0,0.5)==2.0);
    errno=0;assert(isinf(log(0.0))&&log(0.0)<0&&errno==ERANGE);
    errno=0;assert(isnan(pow(-2.0,0.5))&&errno==EDOM);
    assert(fabs(sin(M_PI_2)-1.0)<1e-14&&fabs(cos(M_PI)+1.0)<1e-14);
    assert(fabs(atan2(1.0,-1.0)-3.0*M_PI/4.0)<1e-14);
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
    char buf[128];
    assert(snprintf(buf,sizeof buf,"%.2f",1.25)==4&&!strcmp(buf,"1.25"));
    assert(snprintf(buf,sizeof buf,"%+09.2f",-1.25)==9&&!strcmp(buf,"-00001.25"));
    assert(snprintf(buf,sizeof buf,"%.0f %.0f",2.5,3.5)==3&&!strcmp(buf,"2 4"));
    assert(snprintf(buf,sizeof buf,"%.2e",12.5)==8&&!strcmp(buf,"1.25e+01"));
    assert(snprintf(buf,sizeof buf,"%.4g",12345.0)==9&&!strcmp(buf,"1.234e+04"));
    assert(snprintf(buf,sizeof buf,"%.4g",0.000125)==8&&!strcmp(buf,"0.000125"));
    assert(snprintf(buf,sizeof buf,"%#.4g",1.25)==5&&!strcmp(buf,"1.250"));
    assert(snprintf(buf,sizeof buf,"%a",1.5)==8&&!strcmp(buf,"0x1.8p+0"));
    assert(snprintf(buf,sizeof buf,"%.2La",0x1.8p+2L)==9&&!strcmp(buf,"0x1.80p+2"));
    assert(snprintf(buf,sizeof buf,"%f",-0.0)==9&&!strcmp(buf,"-0.000000"));
    assert(snprintf(buf,sizeof buf,"%F",INFINITY)==3&&!strcmp(buf,"INF"));
    assert(snprintf(buf,sizeof buf,"%f",NAN)==3&&!strcmp(buf,"nan"));
    assert(snprintf(buf,4,"%.2f",123.5)==6&&!strcmp(buf,"123"));
    assert(snprintf(NULL,0,"%.3f",1.25)==5);
    assert(printf("math and floating formatter smoke passed: %.2f\n",1.25)>0);
    return 0;
}
