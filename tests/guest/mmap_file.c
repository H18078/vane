#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <fcntl.h>
#include <unistd.h>
int main(void) {
    int fd = open("mapdata.bin", O_CREAT | O_WRONLY | O_TRUNC, 0644);
    for (int i = 0; i < 4096 + 100; i++) {
        unsigned char c = (unsigned char)(i * 31 + 7);
        write(fd, &c, 1);
    }
    close(fd);
    fd = open("mapdata.bin", O_RDONLY);
    size_t len = 8192;
    char *p = mmap(0, len, PROT_READ, MAP_PRIVATE, fd, 0);
    if (p == MAP_FAILED) { puts("mmap failed"); return 1; }
    long sum = 0;
    for (int i = 0; i < 4096 + 100; i++) sum += (unsigned char)p[i];
    printf("map_sum=%ld b0=%d b4195=%d\n", sum, (unsigned char)p[0], (unsigned char)p[4195]);
    printf("tail_zero=%d\n", p[4096 + 500]);
    munmap(p, len);
    close(fd);
    return 0;
}
