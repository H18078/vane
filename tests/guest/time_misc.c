#include <stdio.h>
#include <time.h>
#include <unistd.h>
#include <sys/utsname.h>
#include <sys/sysinfo.h>
#include <sys/random.h>
#include <sys/wait.h>
#include <fcntl.h>
int main(void) {
    struct timespec a, b;
    clock_gettime(CLOCK_MONOTONIC, &a);
    struct timespec req = {0, 30 * 1000 * 1000};
    nanosleep(&req, 0);
    clock_gettime(CLOCK_MONOTONIC, &b);
    long ms = (b.tv_sec - a.tv_sec) * 1000 + (b.tv_nsec - a.tv_nsec) / 1000000;
    printf("sleep_ms_at_least_30=%d\n", ms >= 30);
    struct timespec rt;
    clock_gettime(CLOCK_REALTIME, &rt);
    printf("realtime_positive=%d\n", rt.tv_sec > 1000000000);
    struct utsname u;
    int un = uname(&u);
    printf("uname=%d %s %s\n", un, u.sysname, u.machine);
    printf("pidpos=%d ppidok=%d\n", getpid() > 0, getppid() >= 0);
    printf("ids_consistent=%d\n", getuid() == geteuid() && getgid() == getegid());
    unsigned char rb[16];
    ssize_t gr = getrandom(rb, sizeof rb, 0);
    printf("getrandom=%zd\n", gr);
    int p[2];
    int pr = pipe(p);
    write(p[1], "pipe-ok", 7);
    char pb[16] = {0};
    read(p[0], pb, 7);
    printf("pipe=%d %s\n", pr, pb);
    close(p[0]); close(p[1]);
    struct sysinfo si;
    int sy = sysinfo(&si);
    printf("sysinfo=%d total_positive=%d unit=%u\n", sy, si.totalram > 0, si.mem_unit);
    long t = time(NULL);
    printf("time_positive=%d\n", t > 1000000000);
    return 0;
}
