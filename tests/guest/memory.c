#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <stdint.h>
static int cmpi(const void *a, const void *b) { return *(const int *)a - *(const int *)b; }
int main(void) {
    // small allocs on the heap (brk / mmap)
    size_t total = 0;
    for (int i = 1; i <= 500; i++) {
        unsigned char *p = malloc((size_t)i * 37 + 1);
        if (!p) { printf("oom at %d\n", i); return 1; }
        memset(p, i & 0xff, (size_t)i * 37);
        for (size_t j = 0; j < (size_t)i * 37; j += 97) total += p[j];
        total += p[(size_t)i * 37 - 1];
        free(p);
    }
    printf("malloc_total=%zu\n", total);
    int vals[1000];
    for (int i = 0; i < 1000; i++) vals[i] = (i * 7919) % 1009 - 500;
    qsort(vals, 1000, sizeof(int), cmpi);
    long s = 0;
    for (int i = 0; i < 1000; i++) s += (long)vals[i] * (i + 1);
    printf("qsort_check=%d,%d sum=%ld\n", vals[0], vals[999], s);
    // big allocation (mmap)
    char *big = calloc(1, 8 << 20);
    if (!big) { puts("big oom"); return 1; }
    big[0] = 1; big[(8 << 20) - 1] = 2; big[(4 << 20) + 12345] = 3;
    long chk = big[0] + big[(8 << 20) - 1] + big[(4 << 20) + 12345];
    for (int i = 0; i < (8 << 20); i += 4096) chk += big[i];
    printf("big_check=%ld\n", chk);
    char *re = realloc(big, 4096);
    printf("realloc=%s\n", re && re[0] == 1 ? "ok" : "bad");
    free(re);
    return 0;
}
