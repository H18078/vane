#include <stdio.h>
#include <string.h>
#include <stddef.h>
#include <stdint.h>
int main(void) {
    char buf[128];
    int n = snprintf(buf, sizeof buf, "%d|%5d|%-5d|%05d|%x|%X|%o|%u|%lld|%llu|%s|%c|%p",
        -42, 42, 42, 42, 0xbeef, 0xBEEF, 0755u, 4000000000u,
        -123456789012345LL, 123456789012345ULL, "str", 'Z', (void *)0x1234);
    printf("%s (%d)\n", buf, n);
    printf("%.3f|%.0f|%e|%g|%10.4f|%f\n", 3.14159, 2.5, 12345.678, 0.0001234, -1.5, 1.0 / 3.0);
    printf("%*d|%-*s|%%|%hhd|%hd|%zu|%td\n", 6, 7, 4, "ab", (signed char)-5, (short)-300, sizeof(uint64_t), (ptrdiff_t)-9);
    char big[300];
    memset(big, 'x', sizeof big);
    big[299] = 0;
    printf("len=%zu\n", strlen(big));
    return 0;
}
