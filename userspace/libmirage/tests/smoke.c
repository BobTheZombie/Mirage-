#define _GNU_SOURCE 1
#include <assert.h>
#include <regex.h>
#include <setjmp.h>
#include <locale.h>
#include <langinfo.h>
#include <wchar.h>
#include <wctype.h>
#include <sys/mman.h>
#include <ctype.h>
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <getopt.h>
#include <endian.h>
#include <byteswap.h>
#include <alloca.h>
#include <stdalign.h>
#include <stdnoreturn.h>
#include <sys/param.h>
#include <inttypes.h>
#include <limits.h>
#include <malloc.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <pthread.h>
#include <stdio_ext.h>
#include <stdlib.h>
#include <string.h>
#include <strings.h>
#include <sys/stat.h>
#include <sys/utsname.h>
#include <sys/resource.h>
#include <utime.h>
#include <sys/utime.h>
#include <sys/time.h>
#include <sys/select.h>
#include <poll.h>
#include <sys/statvfs.h>
#include <sys/statfs.h>
#include <sys/vfs.h>
#include <sys/socket.h>
#include <netinet/in.h>
#include <arpa/inet.h>
#include <netdb.h>
#include <mntent.h>
#include <pwd.h>
#include <grp.h>
#include <sys/types.h>
#include <time.h>
#include <unistd.h>
#include <mirage/syscall.h>
_Static_assert(sizeof(struct stat)==120,"CStat size");
_Static_assert(sizeof(struct statvfs)==112,"typed statvfs size");
_Static_assert(sizeof(struct statfs)==112,"native statfs size");
_Static_assert(sizeof(socklen_t)==4,"native socket length");
_Static_assert(sizeof(struct sockaddr)==16,"socket address layout");
_Static_assert(sizeof(struct sockaddr_storage)==128,"socket storage layout");
_Static_assert(_Alignof(struct sockaddr_storage)>=8,"socket storage alignment");
_Static_assert(offsetof(struct stat,st_mode)==16,"CStat mode");
_Static_assert(offsetof(struct stat,st_nlink)==24,"CStat links");
_Static_assert(offsetof(struct stat,st_atim)==72,"CStat timestamps");
_Static_assert(sizeof(struct dirent)==56,"CDirEntry size");
_Static_assert(offsetof(struct dirent,d_name)==19,"CDirEntry name");
_Static_assert(sizeof(struct timespec)==16,"MirageTimespec");
_Static_assert(MIRAGE_SYS_WRITE==19,"Mirage ABI, not Linux");
_Static_assert(CHARCLASS_NAME_MAX >= 14,"POSIX character class name limit");
static int test_vsprintf(char *out,const char *fmt,...){
    va_list ap;va_start(ap,fmt);int n=vsprintf(out,fmt,ap);va_end(ap);return n;
}
/* Exercise exact bounds, vector tails and overlap in both directions.
 * Scalar expected values are independent of the libc functions under test. */
static void memory_processing_smoke(void){
    unsigned char src[176],dst[176],original[176];
    for(size_t i=0;i<sizeof src;i++)src[i]=(unsigned char)(i*37+11);
    for(size_t n=0;n<=128;n++)for(size_t off=0;off<16;off++){
        for(size_t i=0;i<sizeof dst;i++)dst[i]=0x6d;
        assert(memcpy(dst+off,src+15-off,n)==dst+off);
        for(size_t i=0;i<sizeof dst;i++)
            assert(dst[i]==(i>=off&&i-off<n?src[15-off+i-off]:0x6d));
        assert(memset(dst+off,0x1a5,n)==dst+off);
        for(size_t i=0;i<sizeof dst;i++)
            assert(dst[i]==(i>=off&&i-off<n?0xa5:0x6d));
        for(size_t direction=0;direction<2;direction++){
            size_t from=direction?16+off:16,to=direction?16:16+off;
            for(size_t i=0;i<sizeof dst;i++)dst[i]=original[i]=src[i];
            assert(memmove(dst+to,dst+from,n)==dst+to);
            for(size_t i=0;i<sizeof dst;i++)
                assert(dst[i]==(i>=to&&i-to<n?original[from+i-to]:original[i]));
        }
    }
}
int main(int argc,char **argv) {
    memory_processing_smoke();
    /* Exercise the retained anonymous mapping path before other allocations.
     * This size exceeds the arena threshold but fits the cache. */
    unsigned char *cache_first=malloc(80*1024);
    assert(cache_first);memset(cache_first,0xa5,80*1024);
    uintptr_t cached_address=(uintptr_t)cache_first;free(cache_first);
    unsigned char *cache_second=calloc(1,80*1024);
    assert(cache_second && (uintptr_t)cache_second==cached_address);
    for(size_t i=0;i<80*1024;i++)assert(cache_second[i]==0);
    free(cache_second);
    /* Exact byte-order result for each mismatch, unaligned and tail sizes. */
    unsigned char cmp_a[80],cmp_b[80];
    for(size_t n=0;n<=64;n++)for(size_t off=0;off<8;off++){
        for(size_t i=0;i<80;i++)cmp_a[i]=cmp_b[i]=(unsigned char)(i*17+11);
        assert(memcmp(cmp_a+off,cmp_b+off,n)==0);
        for(size_t j=0;j<n;j++){
            unsigned char old=cmp_b[off+j];
            cmp_b[off+j]=(unsigned char)(old^0x80);
            assert(memcmp(cmp_a+off,cmp_b+off,n)==(int)old-(int)cmp_b[off+j]);
            cmp_b[off+j]=old;
        }
    }
    div_t d_result=div(-17,5);assert(d_result.quot==-3&&d_result.rem==-2);
    ldiv_t ld_result=ldiv(17,-5);assert(ld_result.quot==-3&&ld_result.rem==2);
    lldiv_t lld_result=lldiv(17LL,5LL);assert(lld_result.quot==3&&lld_result.rem==2);
    assert(llabs(-123LL)==123&&atoll("-123456789012")==-123456789012LL);
    FILE *position_stream=fopen("/usr/bin/true","r");assert(position_stream);
    fpos_t position;assert(fgetpos(position_stream,&position)==0);
    int first_byte=getc(position_stream);assert(first_byte!=EOF);
    assert(fsetpos(position_stream,&position)==0&&getc(position_stream)==first_byte);
    assert(fclose(position_stream)==0);
    struct statvfs compiler_test_fs;
    if(statvfs("/",&compiler_test_fs)==0&&!(compiler_test_fs.f_flag&ST_RDONLY)){
        FILE *temporary=tmpfile();assert(temporary);
        assert(putc('G',temporary)=='G');rewind(temporary);assert(getc(temporary)=='G');
        assert(fclose(temporary)==0);
    }
    srand(123);int first_random=rand(),second_random=rand();
    srand(123);assert(rand()==first_random&&rand()==second_random);
    assert(first_random>=0&&second_random>=0);
    char temporary[]="/tmp/mirage-sdk-XXXXXX";
    int temporary_fd=mkstemp(temporary);
    assert(temporary_fd>=0&&strcmp(temporary+sizeof temporary-7,"XXXXXX"));
    struct stat temporary_stat;
    assert(fchmod(temporary_fd,0640)==0);
    assert(fstat(temporary_fd,&temporary_stat)==0&&(temporary_stat.st_mode&0777)==0640);
    assert(write(temporary_fd,"x",1)==1&&close(temporary_fd)==0);
    assert(fchmod(-1,0600)==-1&&errno==EBADF);
    assert(unlink(temporary)==0);
    char directory[]="/tmp/mirage-sdk-dir-XXXXXX";
    assert(mkdtemp(directory)==directory&&rmdir(directory)==0);
    char invalid[]="invalid";
    assert(mkstemp(invalid)==-1&&errno==EINVAL);
    char msg[64];
    struct utsname identity;
    char hostname_buf[HOST_NAME_MAX+1];
    assert(uname(&identity)==0);
    assert(!strcmp(identity.sysname,"Mirage") && !strcmp(identity.machine,"x86_64"));
    assert(identity.release[0] && identity.version[0]);
    assert(gethostname(hostname_buf,sizeof hostname_buf)==0 && !strcmp(hostname_buf,identity.nodename));
    errno=0;assert(gethostname(hostname_buf,0)==-1 && errno==ENAMETOOLONG);
    errno=0;assert(uname(NULL)==-1 && errno==EFAULT);
    errno=0;assert(sethostname(hostname_buf,HOST_NAME_MAX+1)==-1 && errno==EINVAL);
    struct stat nullst, nullfdst;
    assert(stat("/dev/null",&nullst)==0&&S_ISCHR(nullst.st_mode));
    assert(access("/dev/null",R_OK|W_OK)==0);
    int nullfd=open("/dev/null",O_RDWR);assert(nullfd>=0);
    assert(fstat(nullfd,&nullfdst)==0&&nullfdst.st_ino==nullst.st_ino&&nullfdst.st_rdev==nullst.st_rdev);
    assert(read(nullfd,msg,sizeof msg)==0&&write(nullfd,"discard",7)==7);
    struct pollfd nullpoll={nullfd,POLLIN|POLLOUT,0};
    assert(poll(&nullpoll,1,0)==1&&(nullpoll.revents&(POLLIN|POLLOUT))==(POLLIN|POLLOUT));
    assert(lseek(nullfd,0,SEEK_CUR)==0);
    int nullcopy=dup(nullfd);assert(nullcopy>=0&&close(nullfd)==0);
    assert(write(nullcopy,"x",1)==1&&close(nullcopy)==0);
    nullfd=open("/dev/null",O_WRONLY);assert(nullfd>=0);
    errno=0;assert(read(nullfd,msg,1)==-1&&errno==EBADF);
    assert((fcntl(nullfd,F_GETFL)&O_ACCMODE)==O_WRONLY);
    assert(close(nullfd)==0);
    nullfd=open("/dev/null",O_RDONLY);assert(nullfd>=0);
    errno=0;assert(write(nullfd,"x",1)==-1&&errno==EBADF);
    assert(close(nullfd)==0);
    _Static_assert(sizeof(struct pollfd)==8,"native pollfd layout");
    fd_set readers;FD_ZERO(&readers);FD_SET(3,&readers);
    assert(FD_ISSET(3,&readers));FD_CLR(3,&readers);assert(!FD_ISSET(3,&readers));
    struct timeval immediate={0,0};
    assert(select(0,0,0,0,&immediate)==0);
    struct timespec bad_sleep={0,1000000000L};
    errno=0;assert(nanosleep(&bad_sleep,0)==-1&&errno==EINVAL);
    struct timespec zero_sleep={0,0};assert(nanosleep(&zero_sleep,0)==0);
    int readyfd=open("/usr/bin/m1-terminal",O_RDONLY);assert(readyfd>=0);
    struct pollfd readycheck={readyfd,POLLIN,0};
    assert(poll(&readycheck,1,0)==1&&(readycheck.revents&POLLIN));
    FD_SET(readyfd,&readers);
    assert(select(readyfd+1,&readers,0,0,&immediate)==1&&FD_ISSET(readyfd,&readers));
    assert(close(readyfd)==0);
    errno=0;assert(select(readyfd+1,&readers,0,0,&immediate)==-1&&errno==EBADF);
    struct rlimit descriptors;
    assert(getrlimit(RLIMIT_NOFILE,&descriptors)==0);
    assert(descriptors.rlim_cur==MIRAGE_OPEN_MAX&&descriptors.rlim_max==MIRAGE_OPEN_MAX);
    assert(getdtablesize()==(int)MIRAGE_OPEN_MAX);
    pthread_mutex_t mutex=PTHREAD_MUTEX_INITIALIZER;
    pthread_cond_t cond=PTHREAD_COND_INITIALIZER;
    assert(pthread_mutex_init(&mutex,NULL)==0);
    assert(pthread_cond_init(&cond,NULL)==0);
    assert(pthread_mutex_lock(&mutex)==0);
    assert(pthread_mutex_trylock(&mutex)==EBUSY);
    assert(pthread_mutex_destroy(&mutex)==EBUSY);
    assert(pthread_cond_signal(&cond)==0 && pthread_cond_broadcast(&cond)==0);
    assert(pthread_mutex_unlock(&mutex)==0);
    assert(pthread_cond_destroy(&cond)==0 && pthread_mutex_destroy(&mutex)==0);
    /* A missing explicit path must preserve the execve error. */
    errno=0;assert(execl("/no-mirage-such-file","missing",(char *)NULL)==-1 && errno==ENOENT);
    errno=0;assert(execlp("/no-mirage-such-file","missing",(char *)NULL)==-1 && errno==ENOENT);
    char *missing_env[]={NULL};
    errno=0;assert(execle("/no-mirage-such-file","missing",(char *)NULL,missing_env)==-1 && errno==ENOENT);
    /* 65 non-null arguments exceed the shared 64-entry ABI limit. */
    errno=0;
    assert(execl("/no-mirage-such-file","arg0",
        "a","a","a","a","a","a","a","a",
        "a","a","a","a","a","a","a","a",
        "a","a","a","a","a","a","a","a",
        "a","a","a","a","a","a","a","a",
        "a","a","a","a","a","a","a","a",
        "a","a","a","a","a","a","a","a",
        "a","a","a","a","a","a","a","a",
        "a","a","a","a","a","a","a","a",
        (char *)NULL)==-1 && errno==E2BIG);
    mode_t oldmask=umask(0077);
    assert(oldmask!=(mode_t)-1);
    assert(umask(0170027)==0077);
    assert(umask(oldmask)==0027);
    errno=0;assert(fchown(-1,0,0)==-1 && errno==EBADF);
    errno=0;
    assert(getpagesize()==(int)MIRAGE_PAGE_SIZE && errno==0);
    assert(sysconf(_SC_PAGESIZE)==getpagesize() && errno==0);
    assert(sysconf(_SC_PAGE_SIZE)==getpagesize() && errno==0);
    assert(sysconf(_SC_OPEN_MAX)==getdtablesize() && errno==0);
    assert(sysconf(-1)==-1 && errno==EINVAL);
    assert(setrlimit(RLIMIT_NOFILE,&descriptors)==0);
    struct rlimit lower={MIRAGE_OPEN_MAX-1,MIRAGE_OPEN_MAX};
    errno=0;assert(setrlimit(RLIMIT_NOFILE,&lower)==-1&&errno==ENOTSUP);
    errno=0;assert(getrlimit(RLIMIT_CPU,&descriptors)==-1&&errno==ENOTSUP);
    errno=0;assert(getrlimit(-1,&descriptors)==-1&&errno==EINVAL);
    _Static_assert(sizeof(struct sockaddr_in)==16,"IPv4 address layout");
    _Static_assert(sizeof(struct sockaddr_in6)==28,"IPv6 address layout");
    struct in_addr ipv4;
    struct in6_addr ipv6;
    assert(ntohs(htons(443))==443 && ntohl(htonl(0x12345678))==0x12345678);
    assert(inet_pton(AF_INET,"127.0.0.1",&ipv4)==1);
    assert(inet_ntop(AF_INET,&ipv4,msg,sizeof msg)&&!strcmp(msg,"127.0.0.1"));
    assert(inet_pton(AF_INET,"256.0.0.1",&ipv4)==0);
    assert(inet_pton(AF_INET6,"2001:db8::1",&ipv6)==1);
    assert(inet_ntop(AF_INET6,&ipv6,msg,sizeof msg));
    struct in6_addr roundtrip;
    assert(inet_pton(AF_INET6,msg,&roundtrip)==1&&!memcmp(&ipv6,&roundtrip,16));
    assert(inet_pton(AF_INET6,"1::2::3",&ipv6)==0);
    struct hostent *host=gethostbyname("127.0.0.1");
    assert(host&&host->h_addrtype==AF_INET&&host->h_length==4&&host->h_addr_list[0]);
    host=gethostbyname("localhost");assert(host&&host->h_addr_list[0]);
    FILE *services=fopen("/etc/services","r");
    if(services){fclose(services);struct servent *svc=getservbyname("https","tcp");
        assert(svc&&ntohs((uint16_t)svc->s_port)==443);}

    struct utimbuf requested_times={.actime=100,.modtime=200};
    struct statvfs time_fs;
    if(statvfs("/",&time_fs)==0&&(time_fs.f_flag&ST_RDONLY)){
        errno=0;assert(utime("/usr/bin/m1-terminal",&requested_times)==-1&&errno==EROFS);
    }
    struct timeval wall={.tv_sec=123,.tv_usec=456};
    errno=0;
    if(gettimeofday(&wall,0)==0){
        assert(wall.tv_sec>0&&wall.tv_usec>=0&&wall.tv_usec<1000000);
        struct timespec realtime;assert(clock_gettime(CLOCK_REALTIME,&realtime)==0);
        assert(realtime.tv_sec>=wall.tv_sec);
    }else{
        assert(errno==ENOTSUP&&wall.tv_sec==123&&wall.tv_usec==456);
    }
    struct timespec mono;assert(clock_gettime(CLOCK_MONOTONIC,&mono)==0);
    assert(mono.tv_sec>=0&&mono.tv_nsec>=0&&mono.tv_nsec<1000000000L);
    struct timespec sleep_for={0,20000000L},after;
    assert(nanosleep(&sleep_for,0)==0);
    assert(clock_gettime(CLOCK_MONOTONIC,&after)==0);
    assert((after.tv_sec-mono.tv_sec)*1000000000L+after.tv_nsec-mono.tv_nsec>=20000000L);
    errno=0;assert(clock_gettime(-1,&mono)==-1&&errno==EINVAL);
    assert(UTIME_NOW!=UTIME_OMIT&&UTIME_OMIT>=1000000000L);
    /* Account tables are staged by boot-rootfs-image, not host NSS. */
    FILE *account_file=fopen("/etc/passwd","r");
    if(account_file){
        fclose(account_file);
        struct passwd pw,*pr=0;
        char abuf[256];
        assert(getpwuid_r(0,&pw,abuf,sizeof abuf,&pr)==0&&pr==&pw);
        assert(!strcmp(pw.pw_name,"root")&&pw.pw_gid==0);
        assert(getpwnam("root")&&getpwnam("root")->pw_uid==0);
        assert(getpwuid_r(0,&pw,abuf,1,&pr)==ERANGE&&!pr);
        setpwent();assert(getpwent());endpwent();
    }
    account_file=fopen("/etc/group","r");
    if(account_file){
        fclose(account_file);
        struct group gr,*grr=0;
        char gbuf[256];
        assert(getgrgid_r(0,&gr,gbuf,sizeof gbuf,&grr)==0&&grr==&gr);
        assert(!strcmp(gr.gr_name,"root")&&gr.gr_mem);
        assert(getgrnam("root")&&getgrnam("root")->gr_gid==0);
        assert(getgrgid_r(0,&gr,gbuf,1,&grr)==ERANGE&&!grr);
        setgrent();assert(getgrent());endgrent();
    }
    const char *initial=argc>0&&argv[0]&&*argv[0]?argv[0]:"?";
    const char *short_name=strrchr(initial,'/');
    assert(!strcmp(program_invocation_name,initial));
    assert(!strcmp(getprogname(),short_name?short_name+1:initial));
    assert(getprogname()==program_invocation_short_name);
    setprogname("/usr/bin/progname-test");
    assert(!strcmp(getprogname(),"progname-test"));
    assert(!strcmp(program_invocation_name,"/usr/bin/progname-test"));
    setprogname(initial);
    struct tm calendar;
    time_t epoch=0,pre=-1,leap=951782400;
    assert(gmtime_r(&epoch,&calendar)==&calendar);
    assert(calendar.tm_year==70 && calendar.tm_mon==0 && calendar.tm_mday==1 && calendar.tm_wday==4);
    assert(strftime(msg,sizeof msg,"%F %T %z",&calendar)==25);
    assert(!strcmp(msg,"1970-01-01 00:00:00 +0000"));
    assert(gmtime_r(&pre,&calendar) && calendar.tm_year==69 && calendar.tm_mon==11 &&
           calendar.tm_mday==31 && calendar.tm_sec==59);
    assert(timegm(&calendar)==pre);
    char calendar_buf[26], independent_buf[26];
    assert(ctime_r(&epoch,calendar_buf)==calendar_buf);
    assert(!strcmp(calendar_buf,"Thu Jan  1 00:00:00 1970\n"));
    assert(ctime_r(&pre,independent_buf)==independent_buf);
    assert(!strcmp(independent_buf,"Wed Dec 31 23:59:59 1969\n"));
    assert(!strcmp(calendar_buf,"Thu Jan  1 00:00:00 1970\n"));
    assert(!strcmp(ctime(&epoch),calendar_buf));
    assert(asctime_r(&calendar,independent_buf)==independent_buf);
    assert(!strcmp(independent_buf,"Wed Dec 31 23:59:59 1969\n"));
    assert(!strcmp(asctime(&calendar),independent_buf));
    struct tm too_late=calendar;too_late.tm_year=8100;
    errno=0;assert(!asctime_r(&too_late,independent_buf)&&errno==EOVERFLOW);
    assert(gmtime_r(&leap,&calendar) && calendar.tm_mon==1 && calendar.tm_mday==29);
    assert(timegm(&calendar)==leap);
    calendar.tm_mon=12;calendar.tm_mday=1;
    assert(timegm(&calendar)==978307200);
    assert(calendar.tm_year==101 && calendar.tm_mon==0 && calendar.tm_mday==1);
    assert(strftime(msg,4,"%Y",&calendar)==0);
    FILE *mounts=setmntent(MOUNTED,"r");
    if(mounts){
        /* Both supported root profiles must agree with the mount table,
         * typed filesystem statistics and descriptor-based queries. */
        struct statvfs usage;
        assert(statvfs("/",&usage)==0);
        int qfs_root=!strcmp(usage.f_basetype,"qfs");
        const char *root_type=qfs_root?"qfs":"ext4";
        unsigned long root_magic=qfs_root?0x514653UL:0xef53UL;
        assert(!strcmp(usage.f_basetype,root_type) && usage.f_type==root_magic);
        assert(usage.f_bsize>0 && usage.f_blocks>=usage.f_bfree &&
               usage.f_bfree>=usage.f_bavail);
        assert(!!(usage.f_flag&ST_RDONLY)==!qfs_root);
        struct mntent *m=getmntent(mounts);
        assert(m && !strcmp(m->mnt_dir,"/") && !strcmp(m->mnt_type,root_type));
        assert(hasmntopt(m,qfs_root?"rw":"ro") && !hasmntopt(m,qfs_root?"ro":"rw"));
        assert(!getmntent(mounts));endmntent(mounts);
        struct statfs fs_usage;
        assert(statfs("/",&fs_usage)==0);
        assert(fs_usage.f_type==root_magic && !strcmp(fs_usage.f_fstypename,root_type));
        assert(fs_usage.f_blocks==usage.f_blocks && fs_usage.f_frsize==usage.f_frsize);
        assert(fs_usage.f_namelen==usage.f_namemax && fs_usage.f_fsid==usage.f_fsid);
        int fs_fd=open("/",O_RDONLY|O_DIRECTORY);assert(fs_fd>=0);
        assert(fstatfs(fs_fd,&fs_usage)==0 && fs_usage.f_type==root_magic &&
               !strcmp(fs_usage.f_fstypename,root_type));
        assert(fstatvfs(fs_fd,&usage)==0 && usage.f_type==root_magic &&
               !strcmp(usage.f_basetype,root_type) &&
               !!(usage.f_flag&ST_RDONLY)==!qfs_root);
        assert(close(fs_fd)==0);
        errno=0;assert(statfs("/no-mirage-such-file",&fs_usage)==-1 && errno==ENOENT);
        errno=0;assert(fstatfs(-1,&fs_usage)==-1 && errno==EBADF);
    }
    sigjmp_buf sj;
    switch(sigsetjmp(sj,1)){case 0:siglongjmp(sj,17);case 17:break;default:assert(0);}
    jmp_buf jb;
    switch(setjmp(jb)){case 0:longjmp(jb,0);case 1:break;default:assert(0);}
    switch(_setjmp(jb)){case 0:_longjmp(jb,37);case 37:break;default:assert(0);}
    assert(setlocale(LC_ALL,"C") && !setlocale(LC_ALL,"unsupported"));
    assert(MB_CUR_MAX==1 && MB_CUR_MAX<=MB_LEN_MAX);
    char encoded[2]={0,42};
    assert(wctomb(NULL,(wchar_t)-1)==0);
    for(unsigned int byte=0;byte<=UCHAR_MAX;byte++){
        assert(wctomb(encoded,(wchar_t)byte)==1);
        assert((unsigned char)encoded[0]==byte && encoded[1]==42);
    }
    encoded[0]=42;errno=0;
    assert(wctomb(encoded,(wchar_t)(UCHAR_MAX+1))==-1 && errno==EILSEQ);
    assert(encoded[0]==42 && encoded[1]==42);
    errno=0;
    assert(wctomb(encoded,(wchar_t)-1)==-1 && errno==EILSEQ);
    assert(encoded[0]==42 && encoded[1]==42);
    assert(setlocale(LC_CTYPE,"POSIX") && MB_CUR_MAX==1);
    mbstate_t state={0};
    wchar_t decoded=42;
    assert(mbsinit(NULL) && mbsinit(&state));
    assert(mbtowc(&decoded,NULL,0)==0 && decoded==42);
    errno=0;assert(mbtowc(&decoded,"x",0)==-1 && errno==EILSEQ && decoded==42);
    assert(mbrtowc(&decoded,"x",0,&state)==(size_t)-2 && decoded==42);
    assert(mbrtowc(&decoded,NULL,0,&state)==0 && decoded==42);
    for(unsigned int byte=0;byte<=UCHAR_MAX;byte++){
        encoded[0]=(char)byte;
        assert(mbtowc(&decoded,encoded,1)==(byte?1:0) && decoded==(wchar_t)byte);
        assert(mbrtowc(&decoded,encoded,1,&state)==(byte?1U:0U));
        assert(mbrlen(encoded,1,&state)==(byte?1U:0U));
        assert(mblen(encoded,1)==(byte?1:0));
        assert(wcrtomb(encoded,decoded,&state)==1 && (unsigned char)encoded[0]==byte);
        assert(btowc((int)byte)==byte && wctob(byte)==(int)byte);
    }
    assert(wcrtomb(NULL,(wchar_t)-1,&state)==1 && mbsinit(&state));
    errno=0;assert(wcrtomb(encoded,(wchar_t)-1,&state)==(size_t)-1 && errno==EILSEQ);
    assert(btowc(-1)==WEOF && wctob(WEOF)==-1);
    const char bytes[]="a\377";
    const char *mbsrc=bytes;
    wchar_t wide[4]={42,42,42,42};
    assert(mbsrtowcs(NULL,&mbsrc,0,&state)==2 && mbsrc==bytes);
    assert(mbsrtowcs(wide,&mbsrc,1,&state)==1 && mbsrc==bytes+1 && wide[1]==42);
    assert(mbsrtowcs(wide+1,&mbsrc,3,&state)==1 && !mbsrc && wide[1]==255 && wide[2]==0 && wide[3]==42);
    const wchar_t *wcsrc=wide;
    char mb_roundtrip[4]={42,42,42,42};
    assert(wcsrtombs(NULL,&wcsrc,0,&state)==2 && wcsrc==wide);
    assert(wcsrtombs(mb_roundtrip,&wcsrc,1,&state)==1 && wcsrc==wide+1 && mb_roundtrip[1]==42);
    assert(wcsrtombs(mb_roundtrip+1,&wcsrc,3,&state)==1 && !wcsrc && !memcmp(mb_roundtrip,bytes,3) && mb_roundtrip[3]==42);
    assert(mbstowcs(wide,bytes,4)==2 && wcslen(wide)==2);
    assert(wcstombs(mb_roundtrip,wide,4)==2 && !memcmp(mb_roundtrip,bytes,3));
    const wchar_t badwide[]={65,(wchar_t)-1,0};
    wcsrc=badwide;errno=0;
    assert(wcsrtombs(mb_roundtrip,&wcsrc,4,&state)==(size_t)-1 && errno==EILSEQ && wcsrc==badwide+1);
    assert(iswalpha(L'A')&&iswalnum(L'7')&&iswspace(L'\t'));
    assert(!iswalpha(WEOF)&&!iswprint(0x100u)&&!iswalpha(255u));
    assert(towlower(L'Z')==L'z'&&towupper(L'z')==L'Z'&&towupper(WEOF)==WEOF);
    assert(wctype("alpha")&&iswctype(L'a',wctype("alpha")));
    assert(!wctype("invalid")&&!iswctype(L'a',0));
    assert(towctrans(L'a',wctrans("toupper"))==L'A'&&!wctrans("invalid"));
    wchar_t widebuf[16];
    assert(wcscpy(widebuf,L"abc")==widebuf);
    assert(wcscat(widebuf,L"def")==widebuf&&!wcscmp(widebuf,L"abcdef"));
    assert(wcsstr(widebuf,L"cd")==widebuf+2&&wcsrchr(widebuf,L'f')==widebuf+5);
    assert(wmemmove(widebuf+1,widebuf,6)==widebuf+1&&!wmemcmp(widebuf+1,L"abcdef",6));
    assert(wmemmove(widebuf,widebuf+1,6)==widebuf&&!wmemcmp(widebuf,L"abcdef",6));
    assert(wmemset(widebuf,L'x',3)==widebuf&&wmemchr(widebuf,L'x',3)==widebuf);
    assert(wcwidth(L'A')==1&&wcwidth(0)==0&&wcwidth(L'\n')==-1&&wcswidth(L"abc",2)==2);
    assert(!strcmp(localeconv()->decimal_point,"."));
    assert(!strcmp(nl_langinfo(CODESET),"ANSI_X3.4-1968"));
    assert(!strcmp(nl_langinfo(RADIXCHAR),localeconv()->decimal_point));
    assert(!strcmp(nl_langinfo(THOUSEP),localeconv()->thousands_sep));
    assert(!strcmp(nl_langinfo(DAY_1),"Sunday")&&!strcmp(nl_langinfo(DAY_7),"Saturday"));
    assert(!strcmp(nl_langinfo(ABDAY_3),"Tue")&&!strcmp(nl_langinfo(MON_12),"December"));
    assert(!strcmp(nl_langinfo(ABMON_2),"Feb")&&!strcmp(nl_langinfo(T_FMT),"%H:%M:%S"));
    assert(!strcmp(nl_langinfo(YESEXPR),"^[yY]")&&!strcmp(nl_langinfo(NOEXPR),"^[nN]"));
    assert(!*nl_langinfo(ERA)&&!*nl_langinfo(-1)&&!*nl_langinfo(INT_MAX));
    char words[]="a:b::c";char *save=0;
    assert(!strcmp(strtok_r(words,":",&save),"a"));
    assert(!strcmp(strtok_r(0,":",&save),"b"));
    assert(!strcmp(strtok_r(0,":",&save),"c")&&!strtok_r(0,":",&save));
    char signal_names[]=",INT,,TERM,HUP,";
    assert(!strcmp(strtok(signal_names,","),"INT"));
    char independent_tokens[]="one:two";char *independent_save=NULL;
    assert(!strcmp(strtok_r(independent_tokens,":",&independent_save),"one"));
    assert(!strcmp(strtok(NULL,","),"TERM"));
    assert(!strcmp(strtok_r(NULL,":",&independent_save),"two"));
    assert(!strcmp(strtok(NULL,","),"HUP"));
    assert(strtok(NULL,",")==NULL && strtok(NULL,",")==NULL);
    char changed_delims[]="first:second,third";
    assert(!strcmp(strtok(changed_delims,":"),"first"));
    assert(!strcmp(strtok(NULL,","),"second"));
    assert(!strcmp(strtok(NULL,""),"third") && !strtok(NULL,""));
    char no_tokens[]=",,,";
    assert(strtok(no_tokens,",")==NULL);
    char empty_tokens[]="";
    assert(strtok(empty_tokens,",")==NULL);
    char new_tokens[]="reset";
    assert(strtok(new_tokens,",")==new_tokens && !strtok(NULL,","));
    char endbuf[8];assert(stpcpy(endbuf,"xyz")==endbuf+3);
    assert(memrchr(endbuf,'y',3)==endbuf+1);
    unsigned char *large=calloc(1,192*1024);assert(large && large[0]==0 && large[192*1024-1]==0);
    large[192*1024-1]=123;large=realloc(large,256*1024);
    assert(large && large[192*1024-1]==123);free(large);
    unsigned char *page=mmap(0,(size_t)getpagesize(),PROT_READ|PROT_WRITE,MAP_PRIVATE|MAP_ANONYMOUS,-1,0);
    assert(page!=MAP_FAILED && page[0]==0);page[0]=42;
    assert(munmap(page,(size_t)getpagesize())==0);
    page=mmap(0,(size_t)getpagesize(),PROT_READ|PROT_WRITE,MAP_PRIVATE|MAP_ANONYMOUS,-1,0);
    assert(page!=MAP_FAILED && page[0]==0);assert(munmap(page,(size_t)getpagesize())==0);
    regex_t re;regmatch_t match[3];
    assert(regcomp(&re,"(ab|a)+[[:digit:]]",REG_EXTENDED|REG_ICASE)==0);
    assert(regexec(&re,"xxABa7z",3,match,0)==0 && match[0].rm_so==2 && match[0].rm_eo==6);
    regfree(&re);
    assert(regcomp(&re,"^\\(ab\\)\\1$",0)==0);
    assert(regexec(&re,"abab",3,match,0)==0 && match[1].rm_so==0 && match[1].rm_eo==2);
    assert(regexec(&re,"abac",0,0,0)==REG_NOMATCH);regfree(&re);
    assert(regcomp(&re,"[",REG_EXTENDED)!=0);
    assert(regcomp(&re,"^(ab)\\1$",REG_EXTENDED|REG_ICASE)==0);
    assert(regexec(&re,"abAB",0,0,0)==0);regfree(&re);
    assert(regcomp(&re,"\\<\\w+\\>",REG_EXTENDED)==0);
    assert(regexec(&re,"!abc!",1,match,0)==0 && match[0].rm_so==1 && match[0].rm_eo==4);regfree(&re);
    assert(regcomp(&re,".",REG_EXTENDED)==0);
    assert(regexec(&re,"\377",1,match,0)==0 && match[0].rm_eo==1);regfree(&re);
    assert(regcomp(&re,"^[[:alpha:][:digit:]_]+$",REG_EXTENDED)==0);
    assert(regexec(&re,"Ab_7",0,0,0)==0);
    assert(regexec(&re,"Ab-7",0,0,0)==REG_NOMATCH);regfree(&re);
    assert(regcomp(&re,"^[a-z]+$",REG_EXTENDED|REG_ICASE)==0);
    assert(regexec(&re,"AbZ",0,0,0)==0);
    assert(regexec(&re,"Ab7",0,0,0)==REG_NOMATCH);regfree(&re);
    assert(regcomp(&re,"[[:notaclass:]]",REG_EXTENDED)==REG_ECTYPE);
    assert(regcomp(&re,"[[:abcdefghijklmn:]]",REG_EXTENDED)==REG_ECTYPE);
    assert(regcomp(&re,"[[:abcdefghijklmno:]]",REG_EXTENDED)==REG_ECTYPE);
    assert(setenv("MIRAGE_SMOKE","MiXeD",1)==0);
    assert(!strcmp(getenv("MIRAGE_SMOKE"),"MiXeD"));
    assert(setenv("MIRAGE_SMOKE","wrong",0)==0);
    assert(!strcmp(getenv("MIRAGE_SMOKE"),"MiXeD"));
    assert(unsetenv("MIRAGE_SMOKE")==0 && !getenv("MIRAGE_SMOKE"));
    char env_entry[]="MIRAGE_PUTENV=one";
    assert(setenv("MIRAGE_PUTENV","owned",1)==0);
    assert(putenv(env_entry)==0);
    assert(getenv("MIRAGE_PUTENV")==strchr(env_entry,'=')+1);
    memcpy(strchr(env_entry,'=')+1,"two",4);
    assert(!strcmp(getenv("MIRAGE_PUTENV"),"two"));
    assert(setenv("MIRAGE_PUTENV","ignored",0)==0);
    assert(!strcmp(getenv("MIRAGE_PUTENV"),"two"));
    assert(setenv("MIRAGE_PUTENV","copied",1)==0);
    assert(!strcmp(getenv("MIRAGE_PUTENV"),"copied"));
    assert(!strcmp(env_entry,"MIRAGE_PUTENV=two"));
    char env_empty[]="MIRAGE_PUTENV=";
    assert(putenv(env_empty)==0 && getenv("MIRAGE_PUTENV")==strchr(env_empty,'=')+1);
    char env_remove[]="MIRAGE_PUTENV";
    assert(putenv(env_remove)==0 && !getenv("MIRAGE_PUTENV"));
    char env_invalid[]="=bad";
    errno=0;assert(putenv(env_invalid)==-1&&errno==EINVAL);
    char *args[]={"test","-ab","--output=file","rest",0};
    const struct option options[]={{"output",required_argument,0,'o'},{0,0,0,0}};
    optind=0;opterr=0;
    assert(getopt_long(4,args,"ab",options,0)=='a');
    assert(getopt_long(4,args,"ab",options,0)=='b');
    assert(getopt_long(4,args,"ab",options,0)=='o' && !strcmp(optarg,"file"));
    assert(getopt_long(4,args,"ab",options,0)==-1 && optind==3);
    assert(be32toh(htobe32(UINT32_C(0x12345678)))==UINT32_C(0x12345678));
    assert(mirage_error_to_errno(MIRAGE_SYSCALL_ERROR_BIT|MIRAGE_ERR_FileNotFound)==ENOENT);
    assert(mirage_error_to_errno((unsigned long)-EINVAL)==EINVAL);
    assert(mirage_error_to_errno(0)==0);
    char *p=strdup("GNU/Mirage");
    assert(p && !strcmp(p,"GNU/Mirage"));
    p=realloc(p,64);assert(p);strcat(p," libc");
    assert(snprintf(msg,sizeof msg,"%s: %d",p,42)==19);
    assert(!strcmp(msg,"GNU/Mirage libc: 42"));
    assert(sprintf(msg,"/proc/self/fd/%d/../fd",12)==22);
    assert(!strcmp(msg,"/proc/self/fd/12/../fd"));
    assert(test_vsprintf(msg,"%s:%ld","fd",42L)==5);
    assert(!strcmp(msg,"fd:42"));
    /* Formatter regression: native libc, not GNU printf's parser. */
    assert(snprintf(msg,sizeof msg,"%8d",123)==8&&!strcmp(msg,"     123"));
    assert(snprintf(msg,sizeof msg,"%-8d",123)==8&&!strcmp(msg,"123     "));
    assert(snprintf(msg,sizeof msg,"%.8d",123)==8&&!strcmp(msg,"00000123"));
    assert(snprintf(msg,sizeof msg,"%08x",255U)==8&&!strcmp(msg,"000000ff"));
    assert(snprintf(msg,sizeof msg,"%*d",8,123)==8&&!strcmp(msg,"     123"));
    assert(snprintf(msg,sizeof msg,"%*.*d",-8,4,12)==8&&!strcmp(msg,"0012    "));
    assert(snprintf(msg,sizeof msg,"%8s","abc")==8&&!strcmp(msg,"     abc"));
    assert(snprintf(msg,sizeof msg,"%-8.2s","abc")==8&&!strcmp(msg,"ab      "));
    assert(snprintf(msg,sizeof msg,"%+08d",-123)==8&&!strcmp(msg,"-0000123"));
    assert(snprintf(msg,sizeof msg,"%#08x",255U)==8&&!strcmp(msg,"0x0000ff"));
    assert(snprintf(msg,sizeof msg,"%#.0o",0U)==1&&!strcmp(msg,"0"));
    assert(snprintf(msg,sizeof msg,"%.0d",0)==0&&!strcmp(msg,""));
    assert(snprintf(msg,sizeof msg,"%hhd %hu %jd %zu %td",(int)-1,(int)65535,(intmax_t)-42,(size_t)7,(ptrdiff_t)-8)==17&&!strcmp(msg,"-1 65535 -42 7 -8"));
    assert(snprintf(msg,sizeof msg,"%lld",LLONG_MIN)==20&&!strcmp(msg,"-9223372036854775808"));
    assert(snprintf(msg,4,"%08d",123)==8&&!strcmp(msg,"000"));
    assert(snprintf(NULL,0,"%08d",123)==8);
    assert(snprintf(msg,1,"%8s","abc")==8&&msg[0]==0);
    assert(printf("formatter stream: [%8d] [%-8s]\n",123,"abc")==40);
    char *allocated=0;
    assert(asprintf(&allocated,"%s/%d","fd",12)==5);
    assert(allocated && !strcmp(allocated,"fd/12"));free(allocated);
    int dir_fd=open("/usr/bin",O_SEARCH|O_DIRECTORY|O_NOCTTY|O_NONBLOCK);
    assert(dir_fd>=0);
    assert(pathconf("/usr/bin",_PC_NAME_MAX)==NAME_MAX);
    assert(fpathconf(dir_fd,_PC_NAME_MAX)==NAME_MAX);
    assert(fpathconf(dir_fd,_PC_PATH_MAX)==PATH_MAX);
    assert(fpathconf(dir_fd,_PC_NO_TRUNC)==1);
    errno=0;assert(fpathconf(dir_fd,_PC_LINK_MAX)==-1 && errno==0);
    errno=0;assert(fpathconf(dir_fd,-1)==-1 && errno==EINVAL);
    errno=0;assert(fpathconf(-1,_PC_NAME_MAX)==-1 && errno!=0);
    errno=0;assert(pathconf("/no-mirage-such-file",_PC_NAME_MAX)==-1 && errno!=0);
    int child_fd=openat(dir_fd,"m1-terminal",O_RDONLY);
    assert(child_fd>=0);assert(close(child_fd)==0);assert(close(dir_fd)==0);
    free(p);
    void *aligned=0;assert(posix_memalign(&aligned,64,32)==0);assert(!((uintptr_t)aligned%64));free(aligned);
    errno=0;assert(close(-1)==-1 && errno!=0);
    int fd=open("/usr/bin/m1-terminal",O_RDONLY|O_BINARY);
    if(fd<0){perror("open");return 1;}
    unsigned char magic[4];assert(read(fd,magic,4)==4);assert(!memcmp(magic,"\177ELF",4));assert(close(fd)==0);
    struct stat st;assert(stat("/usr/bin/m1-terminal",&st)==0 && S_ISREG(st.st_mode));
    struct stat lst;assert(lstat("/usr/bin/m1-terminal",&lst)==0 && lst.st_ino==st.st_ino);
    assert(!strcmp(strerror(EAFNOSUPPORT),"Address family not supported"));
    assert(__freading(stdin)&&!__fwriting(stdin));
    assert(__fwriting(stdout)&&!__freading(stdout));
    assert(__fpending(stdout)==0);
    FILE *probe=fopen("/usr/bin/m1-terminal","r");assert(probe);
    assert(__freading(probe)&&__freadable(probe)&&!__fwritable(probe));
    int first=fgetc(probe);assert(first==127);
    assert(ungetc('X',probe)=='X'&&__freadahead(probe)==1);
    size_t ahead=0;const char *next=__freadptr(probe,&ahead);
    assert(next&&ahead==1&&*next=='X');
    __freadptrinc(probe,1);assert(__freadahead(probe)==0&&fgetc(probe)=='E');
    assert(ungetc('Y',probe)=='Y'&&ftello(probe)==1);
    assert(fflush(probe)==0&&__freadahead(probe)==0&&ftello(probe)==1);
    assert(fgetc(probe)=='E');
    assert(ungetc('Z',probe)=='Z');__fpurge(probe);
    assert(__freadahead(probe)==0&&fgetc(probe)=='L');
    __fseterr(probe);assert(ferror(probe));clearerr(probe);assert(!ferror(probe));
    assert(fclose(probe)==0);
    char read_buffer[16];
    probe=fopen("/usr/bin/m1-terminal","r");assert(probe);
    assert(setvbuf(probe,read_buffer,_IOFBF,sizeof read_buffer)==0);
    assert(__fbufsize(probe)==sizeof read_buffer&&fgetc(probe)==127);
    assert(__freadahead(probe)==15&&ftello(probe)==1);
    ahead=0;next=__freadptr(probe,&ahead);
    assert(next&&ahead==15&&*next=='E');
    __freadptrinc(probe,1);assert(ftello(probe)==2);
    assert(ungetc('Q',probe)=='Q'&&__freadahead(probe)==15);
    assert(fflush(probe)==0&&ftello(probe)==1&&__freadahead(probe)==0);
    assert(fgetc(probe)=='E');
    assert(fseeko(probe,1,SEEK_CUR)==0&&fgetc(probe)=='F');
    assert(fclose(probe)==0);
    probe=fopen("/usr/bin/m1-terminal","r");assert(probe);
    assert(setvbuf(probe,0,_IOFBF,32)==0&&fgetc(probe)==127);
    assert(fclose(probe)==0);
    /* freopen must retain stream identity and descriptor, reset the
       buffered state, and close the original descriptor on failure. */
    probe=fopen("/usr/bin/m1-terminal","r");assert(probe);
    int reopen_fd=fileno(probe);
    assert(setvbuf(probe,0,_IOFBF,32)==0 && fgetc(probe)==127);
    assert(ungetc('X',probe)=='X' && __freadahead(probe)>0);
    __fseterr(probe);
    assert(freopen("/dev/null","r",probe)==probe && fileno(probe)==reopen_fd);
    assert(!feof(probe) && !ferror(probe) && __freadahead(probe)==0 && __fbufsize(probe)==0);
    assert(fgetc(probe)==EOF && feof(probe));
    assert(freopen("/usr/bin/m1-terminal","rb",probe)==probe);
    assert(fileno(probe)==reopen_fd && !feof(probe) && fgetc(probe)==127);
    assert(fclose(probe)==0);
    /* Force open to allocate a lower descriptor than the old stream. */
    int gap_fd=open("/usr/bin/m1-terminal",O_RDONLY);assert(gap_fd>=0);
    probe=fopen("/usr/bin/m1-terminal","r");assert(probe);
    reopen_fd=fileno(probe);assert(reopen_fd>gap_fd && close(gap_fd)==0);
    assert(freopen("/dev/null","w",probe)==probe && fileno(probe)==reopen_fd);
    assert(fcntl(gap_fd,F_GETFD)==-1 && errno==EBADF);
    assert(fputc('x',probe)=='x' && fclose(probe)==0);
    probe=fopen("/usr/bin/m1-terminal","r");assert(probe);
    reopen_fd=fileno(probe);
    errno=0;assert(freopen("/no-mirage-such-file","r",probe)==NULL && errno==ENOENT);
    errno=0;assert(fcntl(reopen_fd,F_GETFD)==-1 && errno==EBADF);
    assert(fflush(stdout)==0);
    FILE *buffered_null=fopen("/dev/null","w");assert(buffered_null);
    assert(setvbuf(buffered_null,0,_IOLBF,BUFSIZ)==0);
    assert(fputc('x',buffered_null)=='x'&&__fpending(buffered_null)==1);
    assert(fputc('\n',buffered_null)=='\n'&&__fpending(buffered_null)==0);
    assert(fclose(buffered_null)==0);
    FILE *unit=fopen("/etc/spider/units/default.target","r");assert(unit);
    char *line=0;size_t cap=0;ssize_t count=getline(&line,&cap,unit);
    assert(count>0 && line[count]==0 && (size_t)count<cap);
    free(line);assert(fclose(unit)==0);
    DIR *dir=opendir("/usr/bin");assert(dir);assert(readdir(dir));assert(closedir(dir)==0);
    printf("GNU/Mirage C runtime: pid=%d argc=%d %s\n",(int)getpid(),argc,argc?argv[0]:"");
    return 0;
}

