#ifndef MIRAGE_TEST_GL_TIME_H
#define MIRAGE_TEST_GL_TIME_H
#include_next <time.h>
struct mirage_test_time_t_is_integer {
    unsigned int integer_time_t : (time_t)1;
};
#endif
