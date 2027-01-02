/*
 * vane C API (draft v0).
 *
 * One call runs one arm64 Linux program on the host CPU: `vane_run` loads the
 * guest ELF from a host directory that becomes the guest's `/`, runs it until
 * it exits (or stops on an error), and reports the exit code. The guest is a
 * static Linux aarch64 executable; see README.md for what is supported.
 */
#ifndef VANE_H
#define VANE_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* ABI version of this header; bump on incompatible changes. */
#define VANE_ABI_VERSION 0

/* vane_run() return values. */
#define VANE_OK 0  /* guest exited; result->exit_code is valid */
#define VANE_ERR (-1) /* setup or guest error; result->error explains */

typedef struct vane_options {
    /* Must be sizeof(vane_options): lets the library detect a newer caller. */
    uint32_t struct_size;
    /* Host directory that becomes the guest's "/" (read/write). */
    const char *root;
    /* NULL-terminated array of NUL-terminated strings; argv[0] is the guest
       program path (absolute, e.g. "/bin/prog", or relative to "/"). */
    const char *const *argv;
    /* NULL-terminated array of "KEY=VALUE" strings, or NULL for none. */
    const char *const *envp;
    /* Guest address-space arena in bytes; 0 selects the default (512 MiB). */
    uint64_t arena_bytes;
    /* JIT code region in bytes; 0 selects the default (32 MiB). Ignored when
       jit_region is not NULL. */
    uint64_t jit_bytes;
    /* Optional pre-mapped executable memory for the JIT (for hosts where the
       library cannot allocate executable memory itself, such as iOS apps that
       obtain a region from the debugger). NULL means map it internally. */
    void *jit_region;
    /* Writable alias of jit_region for code writes; NULL means jit_region is
       both readable/writable and executable (a single RWX mapping). */
    void *jit_region_write;
    /* Size of jit_region in bytes (required when jit_region is not NULL). */
    uint64_t jit_region_size;
} vane_options;

typedef struct vane_result {
    /* Guest exit code (status & 0xff), valid when vane_run() returns VANE_OK. */
    int exit_code;
    /* NUL-terminated message, valid when vane_run() returns VANE_ERR. */
    char error[256];
} vane_result;

/*
 * Runs one guest program to exit.
 *
 * Returns VANE_OK when the guest exited (result->exit_code holds its status)
 * and VANE_ERR otherwise (result->error holds a message). The call is
 * synchronous; it must not share `options`, `result` or the guest files with
 * other threads while it runs.
 */
int vane_run(const vane_options *options, vane_result *result);

#ifdef __cplusplus
}
#endif

#endif /* VANE_H */
