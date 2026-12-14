#include <libgen.h>
#include <string.h>

/* Mirage treats leading // identically to /. The input is writable as
 * permitted by POSIX; constant fallback strings have static storage. */
char *basename(char *path)
{
    static char dot[] = ".";
    if (!path || !*path) return dot;
    char *end = path + strlen(path);
    while (end > path + 1 && end[-1] == '/') --end;
    *end = '\0';
    char *base = end;
    while (base > path && base[-1] != '/') --base;
    if (base == end) return path; /* all slashes */
    return base;
}

char *dirname(char *path)
{
    static char dot[] = ".";
    if (!path || !*path) return dot;
    char *end = path + strlen(path);
    while (end > path && end[-1] == '/') --end;
    if (end == path) {
        path[1] = '\0';
        return path;
    }
    while (end > path && end[-1] != '/') --end;
    if (end == path) return dot;
    while (end > path + 1 && end[-1] == '/') --end;
    *end = '\0';
    return path;
}
