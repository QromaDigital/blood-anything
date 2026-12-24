#include "text.h"

int64_t gcd64(int64_t a, int64_t b) {
    while (b != 0) {
        int64_t r = b == -1 ? 0 : a % b;
        a = b;
        b = r;
    }
    return a;
}

int32_t count_words(const char *text) {
    int32_t n = 0;
    int in = 0;
    for (; *text; text++) {
        int space = *text == ' ' || *text == '\n' || *text == '\t';
        if (!space && !in) n++;
        in = !space;
    }
    return n;
}

double lerp1(double a, double b, double t) { return a + (b - a) * t; }
