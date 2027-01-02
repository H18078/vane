#include <stdio.h>
#include <string.h>
#include <fcntl.h>
#include <unistd.h>
#include <sys/stat.h>
#include <errno.h>
int main(void) {
    mkdir("work", 0755);
    int fd = open("work/data.txt", O_CREAT | O_TRUNC | O_RDWR, 0644);
    if (fd < 0) { perror("open"); return 1; }
    const char *msg = "first line\nsecond line\n";
    ssize_t w = write(fd, msg, strlen(msg));
    printf("wrote=%zd\n", w);
    off_t pos = lseek(fd, 0, SEEK_END);
    printf("size=%ld\n", (long)pos);
    lseek(fd, 6, SEEK_SET);
    char buf[64];
    ssize_t r = read(fd, buf, 5);
    buf[r] = 0;
    printf("read=%zd data=%s\n", r, buf);
    struct stat st;
    int sr = fstat(fd, &st);
    printf("fstat=%d regular=%d size=%ld\n", sr, S_ISREG(st.st_mode) ? 1 : 0, (long)st.st_size);
    printf("pread=%zd ", pread(fd, buf, 6, 11));
    buf[6] = 0;
    puts(buf);
    ssize_t pw = pwrite(fd, "SECOND", 6, 11);
    printf("pwrite=%zd\n", pw);
    close(fd);
    fd = open("work/data.txt", O_RDONLY);
    char all[128];
    ssize_t n = read(fd, all, sizeof all - 1);
    all[n] = 0;
    printf("all(%zd)=%s", n, all);
    close(fd);
    printf("stat=%d\n", stat("work/data.txt", &st));
    printf("access=%d %d\n", access("work/data.txt", F_OK), access("work/nope", F_OK));
    int rn = rename("work/data.txt", "work/data2.txt");
    printf("rename=%d\n", rn);
    printf("open_old=%d unlink=%d\n", open("work/data.txt", O_RDONLY), unlink("work/data2.txt"));
    int fd2 = open("work/new.bin", O_CREAT | O_WRONLY | O_TRUNC, 0600);
    write(fd2, "x", 1);
    close(fd2);
    truncate("work/new.bin", 0);
    stat("work/new.bin", &st);
    printf("trunc_size=%ld\n", (long)st.st_size);
    errno = 0;
    int bad = open("work", O_WRONLY);
    printf("open_dir_write=%d errno=%d\n", bad, errno);
    errno = 0;
    int nf = open("work/missing", O_RDONLY);
    printf("open_missing=%d errno_noent=%d\n", nf, errno == ENOENT);
    rmdir("work");
    printf("rmdir_after_unlink=%d\n", unlink("work/new.bin"));
    rmdir("work");
    return 0;
}
