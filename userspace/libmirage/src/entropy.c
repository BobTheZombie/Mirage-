/* Entropy is supplied by the privileged native hardware RNG driver. */
#include <stddef.h>
#include <errno.h>
#include <unistd.h>
#include <string.h>
#include <mirage/syscall.h>

int getentropy(void *buffer,size_t len){
    if(len>256){errno=EIO;return -1;}
    if(!len)return 0;
    if(!buffer){errno=EFAULT;return -1;}
    unsigned char *out=buffer;
    size_t at=0;
    while(at<len){
        unsigned long result=mirage_syscall6(MIRAGE_SYS_GET_RANDOM,
            (unsigned long)(out+at),len-at,0,0,0,0);
        int error=mirage_error_to_errno(result);
        if(error || !result || result>len-at){
            /* Never report success for a partial entropy request. */
            if(at)memset(out,0,at);
            errno=error?error:EIO;
            return -1;
        }
        at+=result;
    }
    return 0;
}
