#ifndef _MIRAGE_TLS_H
#define _MIRAGE_TLS_H
#include <pthread.h>
struct mirage_tls {
    struct mirage_tls *self;
    void *worker;
    int error_number;
    char *strtok_cursor;
    char tty_name[sizeof "/dev/console"];
    struct {pthread_key_t key;void *value;} keys[PTHREAD_KEYS_MAX];
};
struct mirage_tls *__mirage_tls_current(void);
int __mirage_pthread_fork_prepare(void);
#endif
