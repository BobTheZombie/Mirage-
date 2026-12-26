/* Linux-host companion to Mirage qfsprogs. No external disk-writer command.
 * Only a whole, removable USB disk may be opened for destructive writing.
 * Regular-file testing uses a separate, explicitly named --test-file option.
 */
#define _GNU_SOURCE
#define _FILE_OFFSET_BITS 64
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <linux/fs.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/stat.h>
#include <sys/sysmacros.h>
#include <unistd.h>

#define SECTOR 512U
#define TABLE_BYTES (128U * 128U)
#define MIB (1024U * 1024U)
#define CHUNK (4U * MIB)
static const unsigned char qfs_type[16] = {0x51,0x52,0x49,0x4d,0x53,0x46,0x52,0x4d,0x89,0x52,0x4f,0x4f,0x54,0,0,1};
static const unsigned char esp_type[16] = {0x28,0x73,0x2a,0xc1,0x1f,0xf8,0xd2,0x11,0xba,0x4b,0x00,0xa0,0xc9,0x3e,0xc9,0x3b};

static void die(const char *message) { fprintf(stderr, "qfsflash: %s\n", message); exit(1); }
static void syserr(const char *message) { perror(message); exit(1); }
static uint32_t le32(const unsigned char *p) { return (uint32_t)p[0] | (uint32_t)p[1]<<8 | (uint32_t)p[2]<<16 | (uint32_t)p[3]<<24; }
static uint64_t le64(const unsigned char *p) { return (uint64_t)le32(p) | (uint64_t)le32(p+4)<<32; }
static uint32_t crc32(const unsigned char *p, size_t n) {
    uint32_t crc = ~0u;
    for (size_t i=0;i<n;i++) { crc ^= p[i]; for (int j=0;j<8;j++) crc=(crc>>1)^(0xedb88320u & (0u-(crc&1u))); }
    return ~crc;
}
static void read_exact(int fd, void *out, size_t n, uint64_t offset) {
    unsigned char *p=out;
    while(n) { ssize_t r=pread(fd,p,n,(off_t)offset); if(r<0 && errno==EINTR) continue; if(r<0)syserr("pread"); if(!r)die("unexpected end of image/device"); p+=r; n-=(size_t)r; offset+=(uint64_t)r; }
}
static void write_exact(int fd, const void *in, size_t n, uint64_t offset) {
    const unsigned char *p=in;
    while(n) { ssize_t r=pwrite(fd,p,n,(off_t)offset); if(r<0 && errno==EINTR)continue; if(r<0)syserr("pwrite"); if(!r)die("short write"); p+=r; n-=(size_t)r; offset+=(uint64_t)r; }
}
static void gpt_header(unsigned char *h, uint64_t self, uint64_t other, uint64_t table, uint64_t last, uint32_t crc) {
    if(memcmp(h,"EFI PART",8) || le32(h+8)!=0x10000 || le32(h+12)!=92 || le64(h+24)!=self || le64(h+32)!=other ||
       le64(h+40)!=34 || le64(h+48)!=last || le64(h+72)!=table || le32(h+80)!=128 || le32(h+84)!=128 || le32(h+88)!=crc)
        die("invalid Mirage GPT geometry");
    uint32_t hc=le32(h+16); memset(h+16,0,4);
    if(crc32(h,92)!=hc)die("GPT header checksum mismatch");
}
static int named(const unsigned char *p, const char *name) {
    size_t n=strlen(name);
    for(size_t i=0;i<36;i++)if(p[i*2]!=(i<n?(unsigned char)name[i]:0) || p[i*2+1])return 0;
    return 1;
}
struct layout { uint64_t esp_start, esp_len, root_start, root_len; };
static void validate_esp(int fd, uint64_t offset) {
    unsigned char boot[SECTOR]; read_exact(fd,boot,sizeof boot,offset);
    if(boot[510]!=0x55 || boot[511]!=0xaa || memcmp(boot+82,"FAT32   ",8))
        die("EFI partition missing FAT32 boot sector");
}
static struct layout validate_image(int fd, uint64_t size) {
    if(size%SECTOR || size < 4096*SECTOR || size/SECTOR>UINT32_MAX)die("invalid disk image size");
    uint64_t last=size/SECTOR-1, last_usable=last-33;
    unsigned char h[SECTOR], b[SECTOR], table[TABLE_BYTES], backup[TABLE_BYTES];
    read_exact(fd,h,SECTOR,0);
    if(h[510]!=0x55 || h[511]!=0xaa || h[450]!=0xee || le32(h+454)!=1 || le32(h+458)!=last)die("missing protective MBR");
    read_exact(fd,h,SECTOR,SECTOR); read_exact(fd,b,SECTOR,last*SECTOR);
    read_exact(fd,table,sizeof table,2*SECTOR); read_exact(fd,backup,sizeof backup,(last-32)*SECTOR);
    uint32_t crc=crc32(table,sizeof table);
    if(memcmp(table,backup,sizeof table) || memcmp(h+56,b+56,16))die("GPT backup differs from primary");
    gpt_header(h,1,last,2,last_usable,crc); gpt_header(b,last,1,last-32,last_usable,crc);
    if(memcmp(table,esp_type,16) || memcmp(table+128,qfs_type,16) || !named(table+56,"Mirage EFI") || !named(table+128+56,"Mirage QFS root"))die("not a Mirage two-partition USB image");
    for(size_t i=256;i<sizeof table;i++)if(table[i])die("unexpected extra GPT entry");
    uint64_t es=le64(table+32),ee=le64(table+40),rs=le64(table+160),re=le64(table+168);
    if(es<34 || es>ee || ee>=rs || rs>re || re>last_usable)die("overlapping or out-of-bounds partitions");
    validate_esp(fd,es*SECTOR);
    read_exact(fd,h,SECTOR,rs*SECTOR);
    if(memcmp(h,"MIRQFS\0\0",8) || h[10]!=0 || h[11]!=2 || !le64(h+48) || le64(h+48)>re-rs+1)die("invalid QFS partition superblock");
    return (struct layout){es*SECTOR,(ee-es+1)*SECTOR,rs*SECTOR,(re-rs+1)*SECTOR};
}
static void ensure_usb(dev_t dev) {
    char link[PATH_MAX], path[PATH_MAX], candidate[PATH_MAX], sub[PATH_MAX];
    snprintf(link,sizeof link,"/sys/dev/block/%u:%u",major(dev),minor(dev));
    if(!realpath(link,path))syserr("resolve sysfs block device");
    if(snprintf(candidate,sizeof candidate,"%s/partition",path)>=(int)sizeof candidate)die("sysfs path too long");
    if(access(candidate,F_OK)==0 || errno!=ENOENT)die("target must be a whole disk, not a partition");
    if(snprintf(candidate,sizeof candidate,"%s/removable",path)>=(int)sizeof candidate)die("sysfs path too long");
    FILE *f=fopen(candidate,"r"); int removable=0;
    if(!f)syserr("removable check");
    int parsed=fscanf(f,"%d",&removable); fclose(f);
    if(parsed!=1 || removable!=1)die("target must report itself as removable");
    /* Walk the actual kernel device ancestry, not a user-supplied name. */
    int usb=0;
    for(;;){
        if(snprintf(candidate,sizeof candidate,"%s/subsystem",path)>=(int)sizeof candidate)die("sysfs path too long");
        if(realpath(candidate,sub) && !strcmp(sub,"/sys/bus/usb")){usb=1;break;}
        char *slash=strrchr(path,'/'); if(!slash || slash==path)break; *slash=0;
    }
    if(!usb)die("target is not a USB storage device");
}
/* Each range has independent source/destination offsets (ESP updates use a
 * standalone FAT image). The full mode still verifies the entire disk;
 * fast mode verifies every byte of both partitions and both GPT copies. */
struct range { uint64_t source, target, length; };
static void process_ranges(int in, int out, const struct range *ranges, size_t count,
    unsigned char *a, unsigned char *b, int compare, int readback) {
    uint64_t total=0, done=0, written=0;
    for(size_t i=0;i<count;i++)total+=ranges[i].length;
    for(size_t i=0;i<count;i++){
        const struct range r=ranges[i];
        for(uint64_t pos=0;pos<r.length;){
            size_t n=r.length-pos<CHUNK?(size_t)(r.length-pos):CHUNK;
            read_exact(in,a,n,r.source+pos);
            if(compare || readback)read_exact(out,b,n,r.target+pos);
            if(readback){
                if(memcmp(a,b,n)){
                    fprintf(stderr,"\nVerification mismatch at target byte %llu\n",
                        (unsigned long long)(r.target+pos));
                    die("read-back verification failed");
                }
            }else if(!compare || memcmp(a,b,n)){
                write_exact(out,a,n,r.target+pos); written+=n;
            }
            pos+=n; done+=n;
            if(readback)fprintf(stderr,"\rVerifying: %llu/%llu MiB",
                (unsigned long long)(done/MIB),(unsigned long long)((total+MIB-1)/MIB));
            else fprintf(stderr,"\rProcessing: %llu/%llu MiB (%llu MiB written)",
                (unsigned long long)(done/MIB),(unsigned long long)((total+MIB-1)/MIB),
                (unsigned long long)(written/MIB));
        }
    }
    fputc('\n',stderr);
    if(!readback)fprintf(stderr,"qfsflash: wrote %llu bytes of %llu selected bytes\n",
        (unsigned long long)written,(unsigned long long)total);
}
static void usage(void) {
    die("usage: qfsflash (--image IMAGE [--fast] | --esp ESP_IMAGE) "
        "(--device /dev/WHOLE_USB | --test-file EXISTING_FILE) --verify");
}
int main(int argc,char **argv){
    const char *image=NULL,*target=NULL; int test=0,verify=0,fast=0,esp_only=0;
    for(int i=1;i<argc;i++){
        if(!strcmp(argv[i],"--image") && i+1<argc && !image)image=argv[++i];
        else if(!strcmp(argv[i],"--esp") && i+1<argc && !image){image=argv[++i];esp_only=1;}
        else if(!strcmp(argv[i],"--fast") && !fast)fast=1;
        else if((!strcmp(argv[i],"--device") || !strcmp(argv[i],"--test-file")) && i+1<argc && !target){test=!strcmp(argv[i],"--test-file");target=argv[++i];}
        else if(!strcmp(argv[i],"--verify") && !verify)verify=1;
        else usage();
    }
    if(!image || !target || !verify || (fast && esp_only))usage();
    int in=open(image,O_RDONLY|O_CLOEXEC|O_NOFOLLOW); if(in<0)syserr("open image");
    struct stat is,ts; if(fstat(in,&is)<0)syserr("stat image");
    if(!S_ISREG(is.st_mode) || is.st_size<=0)die("source must be an ordinary image file");
    uint64_t size=(uint64_t)is.st_size;
    struct layout source={0};
    if(esp_only){
        if(size%SECTOR || size<SECTOR)die("ESP must be a sector-aligned FAT32 image");
        validate_esp(in,0);
    }else source=validate_image(in,size);
    /* O_EXCL on a Linux block device rejects mounted/in-use devices, including
       whole disks with claimed partitions. No automatic unmount is attempted. */
    if(!test && strncmp(target,"/dev/",5))die("use a direct /dev device path");
    int out=open(target,O_RDWR|O_CLOEXEC|O_NOFOLLOW|O_EXCL); if(out<0)syserr("open exclusive target (unmount partitions first)");
    if(fstat(out,&ts)<0)syserr("stat target");
    if(is.st_dev==ts.st_dev && is.st_ino==ts.st_ino)die("source and target are the same file");
    uint64_t capacity=0;
    if(test){if(!S_ISREG(ts.st_mode) || ts.st_size<0)die("test target must be a regular file");capacity=(uint64_t)ts.st_size;}
    else{
        if(!S_ISBLK(ts.st_mode))die("target is not a block device");
        ensure_usb(ts.st_rdev);
        unsigned int logical=0;
        if(ioctl(out,BLKGETSIZE64,&capacity)<0 || ioctl(out,BLKSSZGET,&logical)<0)syserr("read target geometry");
        if(logical!=SECTOR)die("current Mirage USB profile requires 512-byte logical sectors");
    }
    struct range ranges[4]; size_t count=0;
    if(esp_only){
        struct layout existing=validate_image(out,capacity);
        if(size!=existing.esp_len)die("ESP image size does not match the existing Mirage EFI partition");
        ranges[count++]=(struct range){0,existing.esp_start,size};
        fprintf(stderr,"qfsflash: updating only the existing EFI partition; QFS root and GPT are preserved\n");
    }else{
        if(capacity!=size){fprintf(stderr,"qfsflash: image=%llu bytes, target=%llu bytes; rebuild with USB_DISK_BYTES=%llu\n",(unsigned long long)size,(unsigned long long)capacity,(unsigned long long)capacity);return 1;}
        if(fast){
            /* Write all partition bytes, including zero-filled free space.
             * Only unpartitioned sectors are deliberately left untouched. */
            ranges[count++]=(struct range){0,0,34*SECTOR};
            ranges[count++]=(struct range){source.esp_start,source.esp_start,source.esp_len};
            ranges[count++]=(struct range){source.root_start,source.root_start,source.root_len};
            ranges[count++]=(struct range){size-33*SECTOR,size-33*SECTOR,33*SECTOR};
            fprintf(stderr,"qfsflash: fast mode verifies GPT and both partitions; unpartitioned space is NOT erased or verified\n");
        }else ranges[count++]=(struct range){0,0,size};
    }
    if(!test){
        if(!isatty(STDIN_FILENO))die("interactive confirmation on a terminal required");
        if(esp_only)fprintf(stderr,"The EFI partition on %s will be replaced (QFS root preserved). Type the exact path to continue: ",target);
        else fprintf(stderr,"ALL EXISTING PARTITIONS on %s (%llu bytes) will be replaced. Type the exact path to continue: ",target,(unsigned long long)capacity);
        fflush(stderr);
        char answer[PATH_MAX];if(!fgets(answer,sizeof answer,stdin))die("confirmation cancelled");answer[strcspn(answer,"\n")]=0;
        if(strcmp(answer,target))die("confirmation cancelled");
    }
    unsigned char *a=malloc(CHUNK),*b=malloc(CHUNK);if(!a||!b)die("out of memory");
    process_ranges(in,out,ranges,count,a,b,fast||esp_only,0);
    if(fsync(out)<0)syserr("fsync target");
    if(!test && ioctl(out,BLKFLSBUF,0)<0)syserr("flush block buffers before verification");
    process_ranges(in,out,ranges,count,a,b,0,1);
    // Revalidate the on-disk layout after any write.
    validate_image(out,capacity);
    free(a);free(b);if(close(out)<0)syserr("close target");close(in);
    puts(esp_only?"qfsflash: EFI partition byte-for-byte verified; QFS and GPT preserved":
        fast?"qfsflash: both GPT copies and partitions byte-for-byte verified; unpartitioned space untouched":
        "qfsflash: write and byte-for-byte read-back verified");
    return 0;
}
