#include <stdio.h>
#include <string.h>
#include <stdlib.h>
int main(int argc, char **argv, char **envp) {
    printf("argc=%d\n", argc);
    for (int i = 0; i < argc; i++) printf("argv[%d]=%s\n", i, argv[i]);
    const char *a = getenv("VANE_TEST_VAR");
    const char *b = getenv("HOME");
    printf("VAR=%s HOME=%s\n", a ? a : "(unset)", b ? b : "(unset)");
    int n = 0;
    for (char **e = envp; *e; e++) n++;
    printf("envp_count_positive=%d\n", n > 0);
    return argc;
}
