#include <stdio.h>
#include <stdint.h>
#define OUT(name, val) printf("%s=%llx\n", name, (unsigned long long)(val))
int main(void) {
    uint64_t a = 0x123456789abcdef0ULL, b = 0xfedcba9876543210ULL;
    uint64_t r;
    // DP register
    __asm__("add %0, %1, %2" : "=r"(r) : "r"(a), "r"(b)); OUT("add", r);
    __asm__("adds %0, %1, %2" : "=r"(r) : "r"(a), "r"(b)); OUT("adds", r);
    __asm__("sub %0, %1, %2" : "=r"(r) : "r"(a), "r"(b)); OUT("sub", r);
    __asm__("subs %0, %1, %2" : "=r"(r) : "r"(a), "r"(b)); OUT("subs", r);
    __asm__("and %0, %1, %2" : "=r"(r) : "r"(a), "r"(b)); OUT("and", r);
    __asm__("ands %0, %1, %2" : "=r"(r) : "r"(a), "r"(b)); OUT("ands", r);
    __asm__("orr %0, %1, %2" : "=r"(r) : "r"(a), "r"(b)); OUT("orr", r);
    __asm__("orn %0, %1, %2" : "=r"(r) : "r"(a), "r"(b)); OUT("orn", r);
    __asm__("eor %0, %1, %2" : "=r"(r) : "r"(a), "r"(b)); OUT("eor", r);
    __asm__("eon %0, %1, %2" : "=r"(r) : "r"(a), "r"(b)); OUT("eon", r);
    __asm__("bic %0, %1, %2" : "=r"(r) : "r"(a), "r"(b)); OUT("bic", r);
    __asm__("bics %0, %1, %2" : "=r"(r) : "r"(a), "r"(b)); OUT("bics", r);
    __asm__("add %0, %1, %2, lsl #17" : "=r"(r) : "r"(a), "r"(b)); OUT("add_lsl", r);
    __asm__("sub %0, %1, %2, lsr #33" : "=r"(r) : "r"(a), "r"(b)); OUT("sub_lsr", r);
    __asm__("add %0, %1, %2, asr #41" : "=r"(r) : "r"(a), "r"(b)); OUT("add_asr", r);
    __asm__("add %0, %1, %2, uxtb" : "=r"(r) : "r"(a), "r"(b)); OUT("add_uxtb", r);
    __asm__("add %0, %1, %2, sxth #3" : "=r"(r) : "r"(a), "r"(b)); OUT("add_sxth3", r);
    __asm__("sub %0, %1, %2, sxtw #2" : "=r"(r) : "r"(a), "r"(b)); OUT("sub_sxtw2", r);
    __asm__("add %0, %1, %2, uxtx #4" : "=r"(r) : "r"(a), "r"(b)); OUT("add_uxtx4", r);
    // 32-bit forms
    uint32_t a32 = (uint32_t)a, b32 = (uint32_t)b, r32;
    __asm__("add %w0, %w1, %w2" : "=r"(r32) : "r"(a32), "r"(b32)); OUT("add32", r32);
    __asm__("subs %w0, %w1, %w2" : "=r"(r32) : "r"(a32), "r"(b32)); OUT("subs32", r32);
    __asm__("lsl %w0, %w1, #7" : "=r"(r32) : "r"(a32)); OUT("lsl32", r32);
    __asm__("ubfx %w0, %w1, #5, #12" : "=r"(r32) : "r"(a32)); OUT("ubfx32", r32);
    // multiplies / div
    __asm__("mul %0, %1, %2" : "=r"(r) : "r"(a), "r"(b)); OUT("mul", r);
    __asm__("madd %0, %1, %2, %3" : "=r"(r) : "r"(a), "r"(b), "r"(0x1111111111111111ULL)); OUT("madd", r);
    __asm__("msub %0, %1, %2, %3" : "=r"(r) : "r"(a), "r"(b), "r"(0x1111111111111111ULL)); OUT("msub", r);
    __asm__("umulh %0, %1, %2" : "=r"(r) : "r"(a), "r"(b)); OUT("umulh", r);
    __asm__("smulh %0, %1, %2" : "=r"(r) : "r"(a), "r"(b)); OUT("smulh", r);
    __asm__("udiv %0, %1, %2" : "=r"(r) : "r"(a), "r"(b)); OUT("udiv", r);
    __asm__("sdiv %0, %1, %2" : "=r"(r) : "r"(a), "r"(b)); OUT("sdiv", r);
    __asm__("udiv %w0, %w1, %w2" : "=r"(r32) : "r"(a32), "r"(b32)); OUT("udiv32", r32);
    __asm__("sdiv %w0, %w1, %w2" : "=r"(r32) : "r"(a32), "r"(b32)); OUT("sdiv32", r32);
    // shifts variable & bit ops
    __asm__("lsl %0, %1, %2" : "=r"(r) : "r"(a), "r"(b)); OUT("lslv", r);
    __asm__("lsr %0, %1, %2" : "=r"(r) : "r"(a), "r"(b)); OUT("lsrv", r);
    __asm__("asr %0, %1, %2" : "=r"(r) : "r"(a), "r"(b)); OUT("asrv", r);
    __asm__("ror %0, %1, %2" : "=r"(r) : "r"(a), "r"(b)); OUT("rorv", r);
    __asm__("lsl %w0, %w1, %w2" : "=r"(r32) : "r"(a32), "r"(b32)); OUT("lslv32", r32);
    __asm__("ror %w0, %w1, %w2" : "=r"(r32) : "r"(a32), "r"(b32)); OUT("rorv32", r32);
    __asm__("clz %0, %1" : "=r"(r) : "r"(a)); OUT("clz", r);
    __asm__("cls %0, %1" : "=r"(r) : "r"(a)); OUT("cls", r);
    __asm__("rbit %0, %1" : "=r"(r) : "r"(a)); OUT("rbit", r);
    __asm__("rev %0, %1" : "=r"(r) : "r"(a)); OUT("rev", r);
    __asm__("rev16 %0, %1" : "=r"(r) : "r"(a)); OUT("rev16", r);
    __asm__("rev32 %0, %1" : "=r"(r) : "r"(a)); OUT("rev32", r);
    __asm__("clz %w0, %w1" : "=r"(r32) : "r"(a32)); OUT("clz32", r32);
    __asm__("rbit %w0, %w1" : "=r"(r32) : "r"(a32)); OUT("rbit32", r32);
    __asm__("rev %w0, %w1" : "=r"(r32) : "r"(a32)); OUT("rev32b", r32);
    return 0;
}
