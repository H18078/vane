#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <fcntl.h>
#include <unistd.h>
int main(void) {
    size_t len = 12 * 4096;
    char *p = mmap(0, len, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (p == MAP_FAILED) { puts("mmap failed"); return 1; }
    memset(p, 0x5a, len);
    long sum = 0;
    for (size_t i = 0; i < len; i += 997) sum += p[i];
    printf("anon_sum=%ld\n", sum);
    int mr = mprotect(p + 4096, 4096, PROT_READ);
    printf("mprotect=%d\n", mr);
    printf("still_readable=%d\n", p[4096] == 0x5a);
    munmap(p, len);
    printf("unmapped\n");
    return 0;
}
