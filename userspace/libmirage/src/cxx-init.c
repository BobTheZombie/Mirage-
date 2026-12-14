/* Shared native C/C++ ELF initialization, after TLS and progname setup. */
#include <stdlib.h>
typedef void (*initializer)(void);
extern initializer __preinit_array_start[],__preinit_array_end[];
extern initializer __init_array_start[],__init_array_end[];
extern initializer __fini_array_start[],__fini_array_end[];
static void finish_arrays(void){
    initializer *p=__fini_array_end;
    while(p!=__fini_array_start){--p;if(*p)(*p)();}
}
void __mirage_run_init_arrays(void){
    if(&__fini_array_start[0]!=&__fini_array_end[0] && atexit(finish_arrays)!=0)abort();
    for(initializer *p=__preinit_array_start;p!=__preinit_array_end;++p)if(*p)(*p)();
    for(initializer *p=__init_array_start;p!=__init_array_end;++p)if(*p)(*p)();
}

/* Retain the existing C++ startup symbol for the C++ CRT. */
void __mirage_cxx_startup(void){__mirage_run_init_arrays();}
