// cc: -march=armv8.1-a
#include <stdio.h>
#include <stdint.h>
#include <string.h>
#define OUT(name, val) printf("%s=%llx\n", name, (unsigned long long)(val))
static uint64_t mem[32] __attribute__((aligned(64)));
int main(void) {
    for (int i = 0; i < 32; i++) mem[i] = 0x0102030405060708ULL * (uint64_t)(i + 1);
    uint64_t r, x, y;
    // ldrb/ldrh/ldrsw/ldrsb/ldrsh sizes & signs
    uint64_t a = (uint64_t)mem;
    OUT("ldrb", ({ uint32_t t; __asm__("ldrb %w0, [%1, #3]" : "=r"(t) : "r"(a)); (uint64_t)t; }));
    OUT("ldrsb", ({ int32_t t; __asm__("ldrsb %w0, [%1, #9]" : "=r"(t) : "r"(a)); (uint64_t)(int64_t)t; }));
    OUT("ldrh", ({ uint32_t t; __asm__("ldrh %w0, [%1, #6]" : "=r"(t) : "r"(a)); (uint64_t)t; }));
    OUT("ldrsh", ({ int32_t t; __asm__("ldrsh %w0, [%1, #12]" : "=r"(t) : "r"(a)); (uint64_t)(int64_t)t; }));
    OUT("ldrsw", ({ int64_t t; __asm__("ldrsw %0, [%1, #17]" : "=r"(t) : "r"(a)); (uint64_t)t; }));
    OUT("ldr_w", ({ uint32_t t; __asm__("ldr %w0, [%1, #20]" : "=r"(t) : "r"(a)); (uint64_t)t; }));
    OUT("ldr_x_uoff", ({ uint64_t t; __asm__("ldr %0, [%1, #248]" : "=r"(t) : "r"(a)); t; }));
    OUT("ldur_x", ({ uint64_t t; uint64_t p = a + 60; __asm__("ldur %0, [%1, #-7]" : "=r"(t) : "r"(p)); t; }));
    OUT("ldur_w", ({ uint32_t t; uint64_t p = a + 60; __asm__("ldur %w0, [%1, #-7]" : "=r"(t) : "r"(p)); (uint64_t)t; }));
    // pre/post indexed
    x = a + 16;
    __asm__("ldr %0, [%1, #8]!" : "=r"(r), "+r"(x)); OUT("ldr_pre", r); OUT("ldr_pre_x", x);
    __asm__("ldr %0, [%1], #-8" : "=r"(r), "+r"(x)); OUT("ldr_post", r); OUT("ldr_post_x", x);
    { uint64_t sp = a + 24; __asm__ volatile("str %1, [%0, #-8]!" : "+r"(sp) : "r"(0x1122334455667788ULL) : "memory"); OUT("str_pre_x", sp - a); }
    OUT("str_pre_mem", mem[2]);
    // register offset variants
    uint64_t idx = 2;
    OUT("ldr_reg", ({ uint64_t t; __asm__("ldr %0, [%1, %2, lsl #3]" : "=r"(t) : "r"(a), "r"(idx)); t; }));
    OUT("ldr_reg_uxtw", ({ uint64_t t; uint32_t i32 = 3; __asm__("ldr %0, [%1, %w2, uxtw #3]" : "=r"(t) : "r"(a), "r"(i32)); t; }));
    OUT("ldr_reg_sxtw", ({ uint64_t t; __asm__("ldr %0, [%1, %w2, sxtw #3]" : "=r"(t) : "r"(a), "r"((uint32_t)-1)); t; }));
    OUT("ldr_reg_plain", ({ uint32_t t; __asm__("ldr %w0, [%1, %2]" : "=r"(t) : "r"(a), "r"(4)); (uint64_t)t; }));
    // pair forms
    uint64_t v1, v2;
    __asm__("ldp %0, %1, [%2, #16]" : "=r"(v1), "=r"(v2) : "r"(a)); OUT("ldp_off", v1 ^ v2);
    x = a + 24;
    __asm__("ldp %0, %1, [%2], #16" : "=r"(v1), "=r"(v2), "+r"(x) : : ); OUT("ldp_post", v1 ^ v2); OUT("ldp_post_x", x);
    x = a + 40;
    __asm__("ldp %0, %1, [%2, #-16]!" : "=r"(v1), "=r"(v2), "+r"(x)); OUT("ldp_pre", v1 ^ v2); OUT("ldp_pre_x", x);
    { int64_t p1, p2; __asm__("ldpsw %0, %1, [%2, #8]" : "=r"(p1), "=r"(p2) : "r"(a)); v1 = (uint64_t)p1; v2 = (uint64_t)p2; }
    OUT("ldpsw", v1 ^ v2);
    __asm__("ldnp %0, %1, [%2, #32]" : "=r"(v1), "=r"(v2) : "r"(a)); OUT("ldnp", v1 ^ v2);
    // stp variants
    uint64_t t1 = 0xaaaaaaaaaaaaaaaaULL, t2 = 0xbbbbbbbbbbbbbbbbULL;
    uint64_t dst = (uint64_t)&mem[24];
    __asm__ volatile("stp %1, %2, [%0, #-16]!" : "+r"(dst) : "r"(t1), "r"(t2) : "memory"); OUT("stp_pre_mem", mem[22] ^ mem[23]); OUT("stp_pre_dst", dst - a);
    __asm__ volatile("stp %1, %2, [%0], #16" : "+r"(dst) : "r"(t1), "r"(t2) : "memory"); OUT("stp_post_mem", mem[22] ^ mem[23]); OUT("stp_post_dst", dst - a);
    // byte/half stores
    __asm__ volatile("strb w1, [x0, #1]; strh w2, [x0, #2]" : : "r"((uint64_t)&mem[20]), "r"(0x99), "r"(0x7788) : "memory");
    OUT("strb_strh", mem[20]);
    // ldr literal
    static const uint64_t lit = 0xfeedfacecafebeefULL;
    uint64_t at = (uint64_t)&mem[28];
    mem[28] = 5;
    __asm__ volatile("1: ldaxr %0, [%1]\n add %0, %0, #1\n stlxr w2, %0, [%1]\n cbnz w2, 1b" : "=&r"(r), "+r"(at) : : "x2", "memory");
    OUT("ldxr_stxr", mem[28]);
    __asm__ volatile("mov %0, #3\n mov x1, %1\n casal %0, x1, [%1]" : "=&r"(r), "+r"(at) : : "x1", "memory");
    OUT("casal", mem[28]); OUT("casal_old", r);
    __asm__ volatile("mov %0, #10\n ldaddal %0, %0, [%1]" : "=&r"(r), "+r"(at) : : "memory");
    OUT("ldaddal", mem[28]); OUT("ldaddal_old", r);
    __asm__ volatile("mov %0, #0x66\n swpal %0, %0, [%1]" : "=&r"(r), "+r"(at) : : "memory");
    OUT("swpal", mem[28]); OUT("swpal_old", r);
    __asm__ volatile("stsetl xzr, [%0]" : : "r"(at) : "memory");
    OUT("stsetl", mem[28]);
    __asm__ volatile("mov %0, #0x0f\n stclrl %0, [%1]" : "=&r"(r), "+r"(at) : : "memory");
    OUT("stclrl", mem[28]);
    return 0;
}
