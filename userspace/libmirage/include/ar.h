#ifndef _MIRAGE_AR_H
#define _MIRAGE_AR_H

/* Portable Unix archive wire format used by GNU ar and Make.
 * All member fields are fixed-width ASCII, not native integer fields. */
#define ARMAG "!<arch>\n"
#define SARMAG 8
#define ARFMAG "`\n"

struct ar_hdr {
    char ar_name[16];
    char ar_date[12];
    char ar_uid[6];
    char ar_gid[6];
    char ar_mode[8];
    char ar_size[10];
    char ar_fmag[2];
};

#endif /* _MIRAGE_AR_H */
