#include <stdio.h>
#include <stdint.h>
#include <string.h>
#define OUT(name, val) printf("%s=%llx\n", name, (unsigned long long)(val))
int main(void) {
    uint64_t a = 0x123456789abcdef0ULL, b = 0xfedcba9876543210ULL, r = 0xdeadbeefcafebabeULL;
    uint64_t x = 0x10;
    // adc/sbc with carry
    __asm__ volatile(
        "cmp %2, %3\n"
        "adc %0, %2, %3\n"
        "cset %1, cs\n" : "=&r"(r), "=&r"(x) : "r"(a), "r"(b) : "cc");
    OUT("adc_a+b", r); OUT("adc_cs", x);
    __asm__ volatile(
        "subs xzr, %2, %3\n"
        "sbc %0, %2, %3\n"
        "cset %1, cs\n" : "=&r"(r), "=&r"(x) : "r"(a), "r"(b) : "cc");
    OUT("sbc", r); OUT("sbc_cs", x);
    // csel family
    __asm__ volatile(
        "cmp %2, %3\n"
        "csel %0, %2, %3, lo\n"
        "csinc %1, %2, %3, hi\n" : "=&r"(r), "=&r"(x) : "r"(a), "r"(b) : "cc");
    OUT("csel_lo", r); OUT("csinc_hi", x);
    __asm__ volatile(
        "cmp %2, %3\n"
        "csinv %0, %2, %3, eq\n"
        "csneg %1, %2, %3, ne\n" : "=&r"(r), "=&r"(x) : "r"(a), "r"(b) : "cc");
    OUT("csinv_eq", r); OUT("csneg_ne", x);
    // ccmp/ccmn immediate and register
    __asm__ volatile(
        "cmp %2, %3\n"
        "ccmp %2, #7, #4, lo\n"
        "cset %0, lt\n"
        "cset %1, ne\n" : "=&r"(r), "=&r"(x) : "r"(a), "r"(b) : "cc");
    OUT("ccmp_lt", r); OUT("ccmp_ne", x);
    __asm__ volatile(
        "cmp %1, %2\n"
        "ccmp %1, %2, #2, eq\n"
        "cset %0, mi\n" : "=r"(r) : "r"(a), "r"(b) : "cc");
    OUT("ccmp_reg_mi", r);
    __asm__ volatile(
        "cmp %1, #5\n"
        "ccmn %1, #3, #0, gt\n"
        "cset %0, eq\n" : "=r"(r) : "r"(a) : "cc");
    OUT("ccmn_eq", r);
    // bitfield family
    __asm__("sbfx %0, %1, #9, #23" : "=r"(r) : "r"(a)); OUT("sbfx", r);
    __asm__("sbfiz %0, %1, #11, #37" : "=r"(r) : "r"(a)); OUT("sbfiz", r);
    __asm__("ubfiz %0, %1, #5, #33" : "=r"(r) : "r"(a)); OUT("ubfiz", r);
    r = 0x5555555555555555ULL;
    __asm__("bfi %0, %1, #12, #17" : "+r"(r) : "r"(a)); OUT("bfi", r);
    r = 0x5555555555555555ULL;
    __asm__("bfxil %0, %1, #7, #19" : "+r"(r) : "r"(a)); OUT("bfxil", r);
    __asm__("extr %0, %1, %2, #23" : "=r"(r) : "r"(a), "r"(b)); OUT("extr", r);
    uint32_t r32;
    __asm__("sbfiz %w0, %w1, #5, #9" : "=r"(r32) : "r"((uint32_t)a)); OUT("sbfiz32", r32);
    __asm__("bfi %w0, %w1, #3, #12" : "+r"(r32) : "r"((uint32_t)0x12345678)); OUT("bfi32", (uint32_t)r32);
    // DP immediate
    __asm__("add %0, %1, #0xfff, lsl #12" : "=r"(r) : "r"(a)); OUT("add_imm_lsl12", r);
    __asm__("sub %0, %1, #0xabc" : "=r"(r) : "r"(a)); OUT("sub_imm", r);
    __asm__("and %0, %1, #0x00ff00ff00ff00ff" : "=r"(r) : "r"(a)); OUT("and_imm", r);
    __asm__("orr %0, %1, #0x8000000000000001" : "=r"(r) : "r"(a)); OUT("orr_imm", r);
    __asm__("eor %0, %1, #0x5555555555555555" : "=r"(r) : "r"(a)); OUT("eor_imm", r);
    __asm__("ands %0, %1, #0xf0f0f0f0f0f0f0f0" : "=r"(r) : "r"(a)); OUT("ands_imm", r);
    __asm__("movz %w0, #0x1234, lsl #16" : "=r"(r32)); OUT("movz32", r32);
    __asm__("movn %0, #0x1234" : "=r"(r)); OUT("movn", r);
    __asm__("movz %0, #0xabcd, lsl #32" : "=r"(r)); OUT("movz_lsl32", r);
    // 32-bit ands with zd
    __asm__("ands %w0, %w1, #0xff00ff00" : "=r"(r32) : "r"((uint32_t)a)); OUT("ands32", r32);
    return 0;
}
