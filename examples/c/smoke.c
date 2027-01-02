/*
 * C API smoke test: runs one guest program through include/vane.h and checks
 * its exit code.
 *
 *   usage: smoke ROOT EXPECTED_EXIT /bin/prog [args...]
 */
#include <stdio.h>
#include <string.h>
#include "vane.h"

int main(int argc, char **argv) {
    if (argc < 4) {
        fprintf(stderr, "usage: smoke ROOT EXPECTED_EXIT /bin/prog [args...]\n");
        return 2;
    }
    int expected = 0;
    if (sscanf(argv[2], "%d", &expected) != 1) {
        fprintf(stderr, "smoke: EXPECTED_EXIT is not a number: %s\n", argv[2]);
        return 2;
    }
    static const char *env[] = {"HOME=/", "PATH=/bin", NULL};
    vane_options opts;
    memset(&opts, 0, sizeof opts);
    opts.struct_size = (uint32_t)sizeof opts;
    opts.root = argv[1];
    opts.argv = (const char *const *)&argv[3];
    opts.envp = env;

    vane_result res;
    int rc = vane_run(&opts, &res);
    if (rc != VANE_OK) {
        printf("smoke: vane_run failed: %s\n", res.error);
        return 1;
    }
    if (res.exit_code != expected) {
        printf("smoke: exit_code=%d, expected %d\n", res.exit_code, expected);
        return 1;
    }
    printf("smoke ok: exit=%d\n", res.exit_code);
    return 0;
}
