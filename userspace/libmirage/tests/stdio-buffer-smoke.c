/* Native guest-only acceptance for the output buffer and QFS barriers. */
#include <assert.h>
#include <stdio.h>
#include <stdio_ext.h>
#include <unistd.h>
#include <fcntl.h>
#include <string.h>
#include <sys/stat.h>

int main(void) {
    char path[64];
    assert(snprintf(path,sizeof path,"/tmp/stdio-buffer-%d",(int)getpid())>0);
    int fd=open(path,O_CREAT|O_EXCL|O_RDWR,0600);
    assert(fd>=0);
    FILE *f=fdopen(fd,"r+");
    assert(f);
    struct stat st;
    assert(fwrite("abc",1,3,f)==3);
    assert(__fbufsize(f)>=4096 && __fpending(f)==3);
    assert(fstat(fd,&st)==0 && st.st_size==0);
    assert(ftello(f)==3);
    assert(fflush(NULL)==0 && __fpending(f)==0);
    assert(fstat(fd,&st)==0 && st.st_size==3);
    assert(fseeko(f,0,SEEK_SET)==0);
    char readback[8]={0};
    assert(fread(readback,1,3,f)==3 && !memcmp(readback,"abc",3));
    /* The input buffer was entirely consumed. Writing must not replay it. */
    assert(fwrite("def",1,3,f)==3 && ftello(f)==6);
    assert(fflush(f)==0 && fdatasync(fd)==0);
    assert(fseeko(f,0,SEEK_SET)==0);
    assert(fread(readback,1,6,f)==6 && !memcmp(readback,"abcdef",6));
    assert(fclose(f)==0);

    f=fopen(path,"a");
    assert(f);
    char buffer[32];
    assert(setvbuf(f,buffer,_IOLBF,sizeof buffer)==0 && __flbf(f));
    assert(fwrite("x",1,1,f)==1 && __fpending(f)==1);
    assert(fputc('\n',f)=='\n' && __fpending(f)==0);
    assert(fstat(fileno(f),&st)==0 && st.st_size==8);
    assert(fwrite("tail",1,4,f)==4 && __fpending(f)==4);
    assert(fclose(f)==0);

    fd=open(path,O_RDONLY);
    assert(fd>=0);
    char tail[12];
    assert(read(fd,tail,sizeof tail)==sizeof tail);
    assert(!memcmp(tail,"abcdefx\ntail",sizeof tail));
    assert(close(fd)==0);

    f=fopen(path,"w");
    assert(f);
    static unsigned char payload[32768];
    for(unsigned i=0;i<sizeof payload;i++)payload[i]=(unsigned char)(i%251);
    assert(fwrite(payload,1,sizeof payload,f)==sizeof payload);
    assert(fflush(f)==0 && fsync(fileno(f))==0 && fclose(f)==0);
    sync();
    fd=open(path,O_RDONLY);assert(fd>=0);
    unsigned char chunk[4096];
    for(unsigned off=0;off<sizeof payload;off+=sizeof chunk) {
        assert(read(fd,chunk,sizeof chunk)==sizeof chunk);
        assert(!memcmp(chunk,payload+off,sizeof chunk));
    }
    assert(close(fd)==0 && unlink(path)==0);
    puts("Mirage buffered stdio/QFS durability smoke passed");
    return 0;
}
