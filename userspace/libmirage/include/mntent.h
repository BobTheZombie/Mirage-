#ifndef _MIRAGE_MNTENT_H
#define _MIRAGE_MNTENT_H
#include <stdio.h>
#include <features.h>
__BEGIN_DECLS
#define MOUNTED "/etc/mtab"
#define MNTTAB "/etc/fstab"
#define MNTTYPE_IGNORE "ignore"
#define MNTOPT_RO "ro"
#define MNTOPT_RW "rw"
struct mntent {
    char *mnt_fsname,*mnt_dir,*mnt_type,*mnt_opts;
    int mnt_freq,mnt_passno;
};
FILE *setmntent(const char *,const char *);
struct mntent *getmntent(FILE *);
struct mntent *getmntent_r(FILE *,struct mntent *,char *,int);
int endmntent(FILE *);
char *hasmntopt(const struct mntent *,const char *);
__END_DECLS
#endif
