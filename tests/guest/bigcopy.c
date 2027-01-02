#include <stdio.h>
#include <string.h>
#include <stdlib.h>
int main(void) {
    size_t n = 1 << 20;
    unsigned char *a = malloc(n), *b = malloc(n);
    if (!a || !b) return 1;
    for (size_t i = 0; i < n; i++) a[i] = (unsigned char)(i * 131 + (i >> 8));
    memcpy(b, a, n);
    unsigned long h = 0;
    for (size_t i = 0; i < n; i++) h = h * 31 + b[i];
    printf("hash=%lu cmp=%d\n", h, memcmp(a, b, n));
    memset(a, 0xAB, n);
    unsigned long s = 0;
    for (size_t i = 0; i < n; i += 64) s += a[i];
    printf("fill=%lu\n", s);
    free(a); free(b);
    return 0;
}
