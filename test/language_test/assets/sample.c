#include <stdio.h>
#include "sample.h"

#define MAX(a, b) ((a) > (b) ? (a) : (b))
#ifdef DEBUG
#  define LOG(...) fprintf(stderr, __VA_ARGS__)
#endif

// TODO: keyword in a comment
typedef struct point {
    double x, y;
    const char *label;
} point_t;

enum color { RED, GREEN = 2, BLUE };

static inline int clamp(int value, int low, int high) {
    return value < low ? low : MAX(low, value > high ? high : value);
}

/* TODO a block comment
 * over several lines */
int main(int argc, char **argv) {
    point_t p = {.x = 1.5f, .y = 0x1F, .label = "origin\n"};
    unsigned long total = 0UL;
    for (size_t i = 0; i < (size_t)argc; ++i) {
        total += sizeof(argv[i]) + 'a';
    }
    switch (clamp((int)total, 0, 10)) {
    case RED: goto done;
    default: break;
    }
done:
    printf("%s %lu\n", p.label, total);
    return NULL == argv;
}
