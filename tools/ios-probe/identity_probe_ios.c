// Identity-window probe for an iOS app process.
//
// Answers: how much contiguous VA can this app reserve (identity window),
// what do the V8-shaped pieces (4 GiB cage, 128 GiB lazy reservation, low
// guard page) do, and can a SIGSEGV handler retry the faulting instruction
// after making the page accessible (the identity fault path needs that).
//
// Pure C, no third-party deps. Call ios_identity_probe() once (e.g. from
// application:didFinishLaunching...) and print/return the JSON-ish lines.

#include <fcntl.h>
#include <pthread.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/resource.h>
#include <sys/sysctl.h>
#include <sys/types.h>
#include <unistd.h>
#include <errno.h>
#include <stdarg.h>

#if __has_include(<os/proc.h>)
#include <os/proc.h>
#endif

#ifndef MAP_JIT
#define MAP_JIT 0x0800
#endif

static char g_out[16384];
static size_t g_len;

static void line(const char *fmt, ...) {
    va_list ap;
    va_start(ap, fmt);
    int n = vsnprintf(g_out + g_len, sizeof g_out - g_len, fmt, ap);
    va_end(ap);
    if (n > 0 && g_len + (size_t)n + 1 < sizeof g_out) {
        g_len += (size_t)n;
        g_out[g_len++] = '\n';
        g_out[g_len] = 0;
    }
}

static void probe_window(const char *name, uintptr_t base, uint64_t len, size_t page) {
    // Hint, never MAP_FIXED over someone else's memory.
    void *r = mmap((void *)base, (size_t)len, PROT_NONE,
                   MAP_PRIVATE | MAP_ANON | MAP_NORESERVE, -1, 0);
    if (r == MAP_FAILED) {
        line("%s=mmap_failed errno=%d", name, errno);
        return;
    }
    if ((uintptr_t)r != base) {
        line("%s=relocated to %p", name, r);
        munmap(r, (size_t)len);
        return;
    }
    int ok = 0;
    if (mprotect(r, page, PROT_READ | PROT_WRITE) == 0) {
        *(volatile uint64_t *)r = 0x1122334455667788ULL;
        ok = *(volatile uint64_t *)r == 0x1122334455667788ULL;
    }
    line("%s=identity touch_ok=%d", name, ok);
    munmap(r, (size_t)len);
}

// ---- SIGSEGV retry: map PROT_NONE, handler mprotects, instruction retries.
static volatile sig_atomic_t g_faults;
static void *g_fault_page;
static size_t g_fault_len;

static void segv_handler(int sig, siginfo_t *si, void *uctx) {
    (void)sig;
    (void)uctx;
    g_faults++;
    if ((char *)si->si_addr >= (char *)g_fault_page &&
        (char *)si->si_addr < (char *)g_fault_page + g_fault_len) {
        mprotect(g_fault_page, g_fault_len, PROT_READ | PROT_WRITE);
        return; // retry the faulting instruction
    }
    _exit(99);
}

static void probe_fault_retry(size_t page) {
    g_fault_len = page * 2;
    g_fault_page = mmap(NULL, g_fault_len, PROT_READ | PROT_WRITE,
                        MAP_PRIVATE | MAP_ANON, -1, 0);
    if (g_fault_page == MAP_FAILED) {
        line("fault_retry=mmap_failed");
        return;
    }
    volatile uint64_t *p = (volatile uint64_t *)g_fault_page;
    *p = 0xfeedfacecafebeefULL;
    mprotect(g_fault_page, g_fault_len, PROT_NONE);
    struct sigaction sa;
    memset(&sa, 0, sizeof sa);
    sa.sa_sigaction = segv_handler;
    sa.sa_flags = SA_SIGINFO | SA_NODEFER;
    sigemptyset(&sa.sa_mask);
    struct sigaction old;
    sigaction(SIGSEGV, &sa, &old);
    g_faults = 0;
    uint64_t v = *p; // faults; handler opens the page; instruction retries
    sigaction(SIGSEGV, &old, NULL);
    line("fault_retry=%s faults=%d value_ok=%d",
         (g_faults == 1 && v == 0xfeedfacecafebeefULL) ? "ok" : "failed",
         (int)g_faults, v == 0xfeedfacecafebeefULL);
    munmap(g_fault_page, g_fault_len);
}

// ---- threads
struct gate { pthread_mutex_t m; pthread_cond_t c; int open; };
static struct gate g_gate = {PTHREAD_MUTEX_INITIALIZER, PTHREAD_COND_INITIALIZER, 0};
static void *gate_thread(void *arg) {
    (void)arg;
    pthread_mutex_lock(&g_gate.m);
    while (!g_gate.open) pthread_cond_wait(&g_gate.c, &g_gate.m);
    pthread_mutex_unlock(&g_gate.m);
    return NULL;
}

static void probe_threads(void) {
    enum { N = 128 };
    pthread_t th[N];
    pthread_attr_t attr;
    pthread_attr_init(&attr);
    pthread_attr_setstacksize(&attr, 128 * 1024);
    int n = 0;
    for (; n < N; n++) {
        if (pthread_create(&th[n], &attr, gate_thread, NULL) != 0) break;
    }
    pthread_mutex_lock(&g_gate.m);
    g_gate.open = 1;
    pthread_cond_broadcast(&g_gate.c);
    pthread_mutex_unlock(&g_gate.m);
    for (int i = 0; i < n; i++) pthread_join(th[i], NULL);
    pthread_attr_destroy(&attr);
    line("threads_created=%d", n);
}

const char *ios_identity_probe(void) {
    g_len = 0;
    g_out[0] = 0;
    size_t page = (size_t)getpagesize();
    line("page_size=%zu", page);

    uint64_t mem = 0;
    size_t sz = sizeof mem;
    sysctlbyname("hw.memsize", &mem, &sz, NULL, 0);
    line("hw_memsize=%llu", (unsigned long long)mem);
#if __has_include(<os/proc.h>)
    line("os_proc_available_memory=%llu",
         (unsigned long long)os_proc_available_memory());
#endif
    struct rlimit rl;
    if (getrlimit(RLIMIT_NOFILE, &rl) == 0) {
        line("nofile_soft=%llu nofile_hard=%llu",
             (unsigned long long)rl.rlim_cur, (unsigned long long)rl.rlim_max);
    }

    // Low 4 GiB: __PAGEZERO on the main executable, expected to fail.
    probe_window("low_4m", 0x400000, 256u << 20, page);
    // High holes: where an identity window could live.
    probe_window("high_1t_1g", 0x10000000000ULL, 1ULL << 30, page);
    probe_window("high_1t_16g", 0x10000000000ULL, 16ULL << 30, page);
    probe_window("high_1t_64g", 0x10000000000ULL, 64ULL << 30, page);
    probe_window("high_1t_128g", 0x10000000000ULL, 128ULL << 30, page);
    probe_window("high_1t_256g", 0x10000000000ULL, 256ULL << 30, page);
    probe_window("high_1t_1t", 0x10000000000ULL, 1024ULL << 30, page);
    probe_window("high_16t_1t", 0x100000000000ULL, 1024ULL << 30, page);
    // V8 shapes.
    probe_window("cage_4g_at_4g", 0x100000000ULL, 4ULL << 30, page);
    probe_window("lazy_128g_at_8g", 0x200000000ULL, 128ULL << 30, page);
    {
        void *g = mmap(NULL, page, PROT_READ,
                       MAP_PRIVATE | MAP_ANON | MAP_FIXED, -1, 0);
        line("guard_at_0=%s errno=%d", g == MAP_FAILED ? "failed" : "ok",
             errno);
        if (g != MAP_FAILED) munmap(g, page);
    }
    // JIT state: RWX anonymous and MAP_JIT probes (no execution).
    {
        void *j = mmap(NULL, page * 4, PROT_READ | PROT_WRITE | PROT_EXEC,
                       MAP_PRIVATE | MAP_ANON, -1, 0);
        line("rwx_anon=%s errno=%d", j == MAP_FAILED ? "failed" : "ok", errno);
        if (j != MAP_FAILED) munmap(j, page * 4);
        j = mmap(NULL, page * 4, PROT_READ | PROT_WRITE,
                 MAP_PRIVATE | MAP_ANON | MAP_JIT, -1, 0);
        line("map_jit=%s errno=%d", j == MAP_FAILED ? "failed" : "ok", errno);
        if (j != MAP_FAILED) munmap(j, page * 4);
    }
    probe_fault_retry(page);
    probe_threads();
    return g_out;
}

#ifdef PROBE_STANDALONE
int main(void) {
    fputs(ios_identity_probe(), stdout);
    return 0;
}
#endif
