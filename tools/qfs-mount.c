/* Linux FUSE access to offline QFS images and QFS partition devices.
 * Intentionally not a Linux syscall emulator or a security sandbox. */
#define _GNU_SOURCE
#define FUSE_USE_VERSION 31
#include <fuse3/fuse.h>
#include <errno.h>
#include <fcntl.h>
#include <linux/fs.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/file.h>
#include <sys/ioctl.h>
#include <sys/stat.h>
#include <sys/statvfs.h>
#include <unistd.h>

typedef struct qfs qfs;
struct qstat {
    uint64_t dev, ino;
    uint32_t mode;
    uint64_t nlink;
    uint32_t uid, gid;
    uint64_t rdev;
    int64_t size, blksize, blocks, at, at_ns, mt, mt_ns, ct, ct_ns;
};
extern qfs *qfs_mount_open(int, int);
extern int qfs_mount_close(qfs *);
extern int qfs_mount_stat(qfs *, const char *, uint64_t, struct qstat *);
extern int qfs_mount_usage(qfs *, uint64_t *);
extern int qfs_mount_file_open(qfs *, const char *, uint32_t, uint16_t, uint64_t *);
extern int qfs_mount_file_release(qfs *, uint64_t);
extern int qfs_mount_read(qfs *, uint64_t, void *, size_t, uint64_t);
extern int qfs_mount_write(qfs *, uint64_t, const void *, size_t, uint64_t);
extern int qfs_mount_sync(qfs *);
extern int qfs_mount_dirent(qfs *, const char *, size_t, void *);
extern int qfs_mount_mkdir(qfs *, const char *, uint16_t);
extern int qfs_mount_remove(qfs *, const char *, int);
extern int qfs_mount_rename(qfs *, const char *, const char *, int);
extern int qfs_mount_symlink(qfs *, const char *, const char *);
extern int qfs_mount_readlink(qfs *, const char *, void *, size_t);
extern int qfs_mount_truncate(qfs *, const char *, uint64_t, uint64_t);
extern int qfs_mount_chmod(qfs *, const char *, uint64_t, uint16_t);
extern int qfs_mount_chown(qfs *, const char *, uint64_t, uint32_t, uint32_t);
extern int qfs_mount_utime(qfs *, const char *, uint64_t, int64_t, int64_t, int64_t, int64_t);

static qfs *volume(void) { return fuse_get_context()->private_data; }
static uint64_t handle(struct fuse_file_info *f) { return f ? f->fh : 0; }
static int getattr_qfs(const char *p, struct stat *s, struct fuse_file_info *f) {
    struct qstat a;
    int r = qfs_mount_stat(volume(),p,handle(f),&a);
    if (r < 0) return r;
    memset(s,0,sizeof(*s));
    s->st_ino=a.ino; s->st_mode=a.mode; s->st_nlink=a.nlink;
    s->st_uid=a.uid; s->st_gid=a.gid; s->st_size=a.size;
    s->st_blksize=a.blksize; s->st_blocks=a.blocks;
    s->st_atim=(struct timespec){a.at,a.at_ns};
    s->st_mtim=(struct timespec){a.mt,a.mt_ns};
    s->st_ctim=(struct timespec){a.ct,a.ct_ns};
    return 0;
}
static int statfs_qfs(const char *p, struct statvfs *s) {
    (void)p;
    uint64_t a[4];
    int r=qfs_mount_usage(volume(),a);
    if (r < 0) return r;
    memset(s,0,sizeof(*s));
    s->f_bsize=s->f_frsize=512;
    s->f_blocks=a[0]; s->f_bfree=s->f_bavail=a[1];
    s->f_files=a[2]; s->f_ffree=s->f_favail=a[3]; s->f_namemax=32;
    return 0;
}
static uint32_t flags_qfs(int f) {
    uint32_t r = (f & O_ACCMODE)==O_RDWR ? 4 : (f & O_ACCMODE)==O_WRONLY ? 2 : 1;
    if (f&O_CREAT) r|=8;
    if (f&O_EXCL) r|=16;
    if (f&O_TRUNC) r|=32;
    if (f&O_APPEND) r|=64;
    if (f&O_DIRECTORY) r|=128;
    if (f&O_NOFOLLOW) r|=256;
    return r;
}
static int open_qfs(const char *p, struct fuse_file_info *f) {
    return qfs_mount_file_open(volume(),p,flags_qfs(f->flags),0,&f->fh);
}
static int create_qfs(const char *p, mode_t m, struct fuse_file_info *f) {
    return qfs_mount_file_open(volume(),p,flags_qfs(f->flags|O_CREAT),m,&f->fh);
}
static int release_qfs(const char *p, struct fuse_file_info *f) {
    (void)p; return qfs_mount_file_release(volume(),f->fh);
}
static int read_qfs(const char *p, char *b, size_t n, off_t o, struct fuse_file_info *f) {
    (void)p; if (o<0) return -EINVAL; return qfs_mount_read(volume(),f->fh,b,n,o);
}
static int write_qfs(const char *p, const char *b, size_t n, off_t o, struct fuse_file_info *f) {
    (void)p; if (o<0) return -EINVAL; return qfs_mount_write(volume(),f->fh,b,n,o);
}
static int flush_qfs(const char *p, struct fuse_file_info *f) {
    (void)p; (void)f; return qfs_mount_sync(volume());
}
static int fsync_qfs(const char *p, int datasync, struct fuse_file_info *f) {
    (void)datasync; return flush_qfs(p,f);
}
static int readdir_qfs(const char *p, void *b, fuse_fill_dir_t fill, off_t off,
                       struct fuse_file_info *f, enum fuse_readdir_flags flags) {
    (void)f; (void)flags;
    if (off<0) return -EINVAL;
    for (;;) {
        char name[33];
        int r=qfs_mount_dirent(volume(),p,(size_t)off,name);
        if (r<=0) return r;
        if (fill(b,name,NULL,off+1,0)) return 0;
        ++off;
    }
}
static int mkdir_qfs(const char *p, mode_t m) { return qfs_mount_mkdir(volume(),p,m); }
static int unlink_qfs(const char *p) { return qfs_mount_remove(volume(),p,0); }
static int rmdir_qfs(const char *p) { return qfs_mount_remove(volume(),p,1); }
static int rename_qfs(const char *a,const char *b,unsigned int flags) {
    if (flags) return -EINVAL;
    return qfs_mount_rename(volume(),a,b,0);
}
static int link_qfs(const char *a,const char *b) { return qfs_mount_rename(volume(),a,b,1); }
static int symlink_qfs(const char *a,const char *b) { return qfs_mount_symlink(volume(),a,b); }
static int readlink_qfs(const char *p,char *b,size_t n) { return qfs_mount_readlink(volume(),p,b,n); }
static int truncate_qfs(const char *p,off_t n,struct fuse_file_info *f) {
    if (n<0) return -EINVAL;
    return qfs_mount_truncate(volume(),p,handle(f),n);
}
static int chmod_qfs(const char *p,mode_t m,struct fuse_file_info *f) {
    return qfs_mount_chmod(volume(),p,handle(f),m);
}
static int chown_qfs(const char *p,uid_t u,gid_t g,struct fuse_file_info *f) {
    return qfs_mount_chown(volume(),p,handle(f),u,g);
}
static int64_t ns(long n) { return n==UTIME_NOW ? -1 : n==UTIME_OMIT ? -2 : n; }
static int utimens_qfs(const char *p,const struct timespec t[2],struct fuse_file_info *f) {
    if (!t) return qfs_mount_utime(volume(),p,handle(f),0,-1,0,-1);
    return qfs_mount_utime(volume(),p,handle(f),t[0].tv_sec,ns(t[0].tv_nsec),t[1].tv_sec,ns(t[1].tv_nsec));
}
static const struct fuse_operations ops = {
    .getattr=getattr_qfs, .statfs=statfs_qfs, .open=open_qfs, .create=create_qfs,
    .release=release_qfs, .read=read_qfs, .write=write_qfs,
    .flush=flush_qfs, .fsync=fsync_qfs, .readdir=readdir_qfs, .mkdir=mkdir_qfs,
    .unlink=unlink_qfs, .rmdir=rmdir_qfs, .rename=rename_qfs, .link=link_qfs,
    .symlink=symlink_qfs, .readlink=readlink_qfs, .truncate=truncate_qfs,
    .chmod=chmod_qfs, .chown=chown_qfs, .utimens=utimens_qfs,
};
int main(int argc,char **argv) {
    int rw=argc==4 && strcmp(argv[1],"--rw")==0;
    if (argc != 3 && !rw) {
        fprintf(stderr,"usage: qfs-mount [--rw] QFS_IMAGE_OR_PARTITION MOUNTPOINT\n"
                "Read-only by default; --rw requires root and an offline volume.\n");
        return 2;
    }
    if (rw && geteuid()!=0) { fprintf(stderr,"qfs-mount: --rw requires root\n"); return 1; }
    const char *source=argv[1+rw], *mountpoint=argv[2+rw];
    if (mountpoint[0]=='-' || source[0]=='-') return 2;
    // The Linux block layer protects against already claimed partitions.
    // Advisory flock also blocks another instance of this helper.
    int fd=open(source,(rw?O_RDWR:O_RDONLY)|O_EXCL|O_CLOEXEC);
    if (fd<0) { perror(source); return 1; }
    struct stat s;
    if (fstat(fd,&s)<0 || (!S_ISREG(s.st_mode) && !S_ISBLK(s.st_mode))) {
        fprintf(stderr,"qfs-mount: expected a regular image or block partition\n"); close(fd); return 1;
    }
    if (S_ISBLK(s.st_mode)) {
        int sector=0;
        if (ioctl(fd,BLKSSZGET,&sector)<0 || sector!=512) {
            fprintf(stderr,"qfs-mount: 512-byte logical sectors required\n"); close(fd); return 1;
        }
    }
    if (flock(fd,LOCK_EX|LOCK_NB)<0) { perror("qfs-mount: lock"); close(fd); return 1; }
    qfs *fs=qfs_mount_open(fd,!rw);
    if (!fs) return 1;
    // Foreground, single threaded; no allow_other, no native Linux execution.
    char *args[]={argv[0],"-f","-s","-o",
        rw?"default_permissions,nodev,nosuid,noexec":"ro,default_permissions,nodev,nosuid,noexec",
        (char *)mountpoint,NULL};
    int r=fuse_main(6,args,&ops,fs);
    int sync=qfs_mount_close(fs);
    if (sync<0) { fprintf(stderr,"qfs-mount: final sync failed: %s\n",strerror(-sync)); return 1; }
    return r;
}
