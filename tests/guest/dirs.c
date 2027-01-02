#include <stdio.h>
#include <fcntl.h>
#include <string.h>
#include <stdlib.h>
#include <dirent.h>
#include <sys/stat.h>
#include <unistd.h>
static int cmpstr(const void *a, const void *b) { return strcmp(*(char *const *)a, *(char *const *)b); }
int main(void) {
    mkdir("d", 0755);
    mkdir("d/sub", 0755);
    const char *names[] = {"alpha", "beta", "gamma", "delta"};
    for (int i = 0; i < 4; i++) {
        char p[64];
        snprintf(p, sizeof p, "d/%s", names[i]);
        int fd = open(p, 0x241, 0644);
        write(fd, "zz", 1);
        close(fd);
    }
    DIR *dp = opendir("d");
    if (!dp) { puts("opendir failed"); return 1; }
    char *got[64];
    int count = 0, dot = 0, dotdot = 0;
    struct dirent *e;
    while ((e = readdir(dp))) {
        if (!strcmp(e->d_name, ".")) { dot++; continue; }
        if (!strcmp(e->d_name, "..")) { dotdot++; continue; }
        if (e->d_name[0] == '.') continue;
        got[count++] = strdup(e->d_name);
    }
    closedir(dp);
    qsort(got, count, sizeof got[0], cmpstr);
    for (int i = 0; i < count; i++) {
        struct stat st;
        char p[64];
        snprintf(p, sizeof p, "d/%s", got[i]);
        stat(p, &st);
        printf("%s regular=%d\n", got[i], S_ISREG(st.st_mode) ? 1 : 0);
    }
    printf("count=%d dot=%d dotdot=%d\n", count, dot, dotdot);
    char cwd[128];
    char *g = getcwd(cwd, sizeof cwd);
    printf("getcwd_abs=%d\n", g == cwd && cwd[0] == '/');
    chdir("d");
    g = getcwd(cwd, sizeof cwd);
    size_t l = g ? strlen(g) : 0;
    printf("getcwd2=%d\n", l >= 2 && !strcmp(g + l - 2, "/d"));
    int fd = open("alpha", 0);
    printf("relative_open=%d\n", fd >= 0);
    close(fd);
    chdir("..");
    return 0;
}
