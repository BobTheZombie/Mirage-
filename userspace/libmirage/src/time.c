/* Gregorian calendar and C-locale formatting. Wall time comes from
 * CLOCK_REALTIME; local calendar policy is UTC only. */
#include <time.h>
#include <langinfo.h>
#include <stdint.h>
#include <errno.h>
#include <limits.h>
#include <string.h>
static char utc[]="UTC";
char *tzname[2]={utc,utc};
long timezone=0;
int daylight=0;
void tzset(void){ /* UTC-only; no TZ database in this SDK. */ }
static long floor_div(long a,long b){long q=a/b;return q-(a%b<0);}
static long mod(long a,long b){long r=a%b;return r<0?r+b:r;}
static int leap(long y){return y%4==0&&(y%100!=0||y%400==0);}
static long civil_days(long y,int m,int d){
    y-=m<=2;
    long era=floor_div(y,400),yoe=y-era*400;
    int mp=m+(m>2?-3:9);
    long doy=(153*mp+2)/5+d-1;
    return era*146097+yoe*365+yoe/4-yoe/100+doy-719468;
}
struct tm *gmtime_r(const time_t *t,struct tm *out){
    if(!t||!out){errno=EINVAL;return 0;}
    long days=floor_div(*t,86400),sec=mod(*t,86400),z=days+719468;
    long era=floor_div(z,146097),doe=z-era*146097;
    long yoe=(doe-doe/1460+doe/36524-doe/146096)/365;
    long y=yoe+era*400,doy=doe-(365*yoe+yoe/4-yoe/100);
    long mp=(5*doy+2)/153;
    int d=(int)(doy-(153*mp+2)/5+1),m=(int)(mp+(mp<10?3:-9));
    y+=m<=2;
    if(y-1900<INT_MIN||y-1900>INT_MAX){errno=EOVERFLOW;return 0;}
    *out=(struct tm){.tm_sec=(int)(sec%60),.tm_min=(int)(sec/60%60),
        .tm_hour=(int)(sec/3600),.tm_mday=d,.tm_mon=m-1,.tm_year=(int)(y-1900),
        .tm_wday=(int)mod(days+4,7),.tm_yday=(int)(days-civil_days(y,1,1)),
        .tm_isdst=0,.tm_gmtoff=0,.tm_zone=utc};
    return out;
}
static struct tm shared_tm;
struct tm *gmtime(const time_t *t){return gmtime_r(t,&shared_tm);}
struct tm *localtime_r(const time_t *t,struct tm *out){return gmtime_r(t,out);}
struct tm *localtime(const time_t *t){return localtime_r(t,&shared_tm);}
time_t timegm(struct tm *tm){
    if(!tm){errno=EINVAL;return -1;}
    long y=(long)tm->tm_year+1900+floor_div(tm->tm_mon,12);
    int m=(int)mod(tm->tm_mon,12)+1;
    /* All input members are int; normalized seconds fit signed LP64. */
    long days=civil_days(y,m,1)+(long)tm->tm_mday-1;
    time_t t=days*86400+(long)tm->tm_hour*3600+(long)tm->tm_min*60+tm->tm_sec;
    struct tm normalized;
    if(!gmtime_r(&t,&normalized))return -1;
    *tm=normalized;return t;
}
time_t mktime(struct tm *tm){return timegm(tm);}
time_t time(time_t *out){
    struct timespec now;
    if(clock_gettime(CLOCK_REALTIME,&now)<0)return -1;
    if(out)*out=now.tv_sec;
    return now.tv_sec;
}
static const char *const weekdays[]={"Sunday","Monday","Tuesday","Wednesday","Thursday","Friday","Saturday"};
static const char *const months[]={"January","February","March","April","May","June","July","August","September","October","November","December"};
struct writer{char *s;size_t n,left;int failed;};
static void put(struct writer *w,char ch){
    if(w->failed)return;
    if(w->left<=1){w->failed=1;return;}
    w->s[w->n++]=ch;--w->left;
}
static void word(struct writer *w,const char *s,size_t max){
    while(max--&&*s&&!w->failed)put(w,*s++);
}
static void num(struct writer *w,long value,unsigned width,char pad){
    unsigned long u=value<0?0UL-(unsigned long)value:(unsigned long)value;
    char b[32];unsigned n=0;
    do{b[n++]=(char)('0'+u%10);u/=10;}while(u);
    if(value<0)put(w,'-');
    while(n<width){put(w,pad);--width;}
    while(n)put(w,b[--n]);
}
static int iso_weeks(long y){long j=mod(civil_days(y,1,1)+3,7);return j==3||(j==2&&leap(y))?53:52;}
static void fmt(struct writer *w,const char *f,const struct tm *t){
    long year=(long)t->tm_year+1900;
    int hour=t->tm_hour%12;if(!hour)hour=12;
    while(*f&&!w->failed){
        if(*f!='%'){put(w,*f++);continue;}
        ++f;if(*f=='E'||*f=='O')++f;
        if(!*f){w->failed=1;break;}
        switch(*f++){
        case '%':put(w,'%');break;
        case 'n':put(w,'\n');break;
        case 't':put(w,'\t');break;
        case 'a':word(w,weekdays[t->tm_wday],3);break;
        case 'A':word(w,weekdays[t->tm_wday],SIZE_MAX);break;
        case 'b':case 'h':word(w,months[t->tm_mon],3);break;
        case 'B':word(w,months[t->tm_mon],SIZE_MAX);break;
        case 'C':num(w,floor_div(year,100),2,'0');break;
        case 'd':num(w,t->tm_mday,2,'0');break;
        case 'e':num(w,t->tm_mday,2,' ');break;
        case 'H':num(w,t->tm_hour,2,'0');break;
        case 'I':num(w,hour,2,'0');break;
        case 'j':num(w,t->tm_yday+1L,3,'0');break;
        case 'm':num(w,t->tm_mon+1L,2,'0');break;
        case 'M':num(w,t->tm_min,2,'0');break;
        case 'p':word(w,t->tm_hour<12?"AM":"PM",2);break;
        case 'S':num(w,t->tm_sec,2,'0');break;
        case 'u':num(w,t->tm_wday?t->tm_wday:7,1,'0');break;
        case 'w':num(w,t->tm_wday,1,'0');break;
        case 'U':num(w,(t->tm_yday+7-t->tm_wday)/7,2,'0');break;
        case 'W':num(w,(t->tm_yday+7-(t->tm_wday+6)%7)/7,2,'0');break;
        case 'V':case 'G':case 'g':{
            int week=(t->tm_yday+10-(t->tm_wday?t->tm_wday:7)+1)/7;
            long iy=year;
            if(week<1){--iy;week=iso_weeks(iy);}
            else if(week>iso_weeks(iy)){++iy;week=1;}
            if(f[-1]=='V')num(w,week,2,'0');
            else if(f[-1]=='G')num(w,iy,4,'0');
            else num(w,mod(iy,100),2,'0');
            break;
        }
        case 'y':num(w,mod(year,100),2,'0');break;
        case 'Y':num(w,year,4,'0');break;
        case 'z':word(w,"+0000",5);break;
        case 'Z':word(w,utc,3);break;
        case 'F':fmt(w,"%Y-%m-%d",t);break;
        case 'D':fmt(w,"%m/%d/%y",t);break;
        case 'x':fmt(w,nl_langinfo(D_FMT),t);break;
        case 'R':fmt(w,"%H:%M",t);break;
        case 'T':fmt(w,"%H:%M:%S",t);break;
        case 'X':fmt(w,nl_langinfo(T_FMT),t);break;
        case 'r':fmt(w,"%I:%M:%S %p",t);break;
        case 'c':fmt(w,nl_langinfo(D_T_FMT),t);break;
        default:w->failed=1;break;
        }
    }
}
size_t strftime(char *s,size_t n,const char *f,const struct tm *t){
    if(!n)return 0;
    if(!s||!f||!t||t->tm_mon<0||t->tm_mon>11||t->tm_wday<0||t->tm_wday>6||
       t->tm_yday<0||t->tm_yday>365)return 0;
    struct writer w={s,0,n,0};
    fmt(&w,f,t);
    if(w.failed){s[0]=0;return 0;}
    s[w.n]=0;return w.n;
}


/* Traditional C calendar text: exactly 25 characters plus NUL.
 * Local time is currently UTC. Reject years that cannot fit the legacy
 * fixed-size buffer rather than overflowing the caller's storage. */
char *asctime_r(const struct tm *t,char *buf){
    if(!t||!buf){errno=EINVAL;return 0;}
    long year=(long)t->tm_year+1900;
    if(year<0||year>9999){errno=EOVERFLOW;return 0;}
    if(t->tm_wday<0||t->tm_wday>6||t->tm_mon<0||t->tm_mon>11||
       t->tm_mday<1||t->tm_mday>31||t->tm_hour<0||t->tm_hour>23||
       t->tm_min<0||t->tm_min>59||t->tm_sec<0||t->tm_sec>60){
        errno=EINVAL;return 0;
    }
    struct writer w={buf,0,26,0};
    fmt(&w,"%a %b %e %T %Y\n",t);
    if(w.failed||w.n!=25){errno=EOVERFLOW;return 0;}
    buf[w.n]=0;
    return buf;
}
char *ctime_r(const time_t *t,char *buf){
    struct tm calendar;
    if(!localtime_r(t,&calendar))return 0;
    return asctime_r(&calendar,buf);
}
/* The non-reentrant interfaces share the traditional static buffer. */
static char calendar_text[26];
char *asctime(const struct tm *t){return asctime_r(t,calendar_text);}
char *ctime(const time_t *t){return ctime_r(t,calendar_text);}
