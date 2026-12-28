/* Native x86-64 hardware entropy for the initial CPython port.
 * Do not fall back to clocks, PIDs, or libc rand() when RDRAND is absent
 * or fails. The caller must handle an entropy-source failure explicitly. */
#include <stdint.h>
#include <stddef.h>
#include <errno.h>
#include <unistd.h>

int getentropy(void *buffer,size_t len){
    if(len>256){errno=EIO;return -1;}
    if(!len)return 0;
    if(!buffer){errno=EFAULT;return -1;}
    uint32_t a=1,b,c=0,d;
    __asm__ volatile("cpuid":"+a"(a),"=b"(b),"+c"(c),"=d"(d));
    if(!(c&(1u<<30))){errno=ENOSYS;return -1;}
    unsigned char *out=buffer;
    for(size_t at=0;at<len;){
        uint64_t value;
        unsigned char ok=0;
        for(unsigned attempt=0;attempt<32;attempt++){
            __asm__ volatile("rdrand %0; setc %1":"=r"(value),"=qm"(ok)::"cc");
            if(ok)break;
            __asm__ volatile("pause");
        }
        if(!ok){
            /* Do not return partial entropy as successful. */
            while(at)out[--at]=0;
            errno=EIO;return -1;
        }
        for(unsigned i=0;i<8&&at<len;i++,at++){
            out[at]=(unsigned char)value;value>>=8;
        }
    }
    return 0;
}
