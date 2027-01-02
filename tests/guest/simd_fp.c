#include <stdio.h>
#include <stdint.h>
#include <string.h>
#include <math.h>
#include <arm_neon.h>
int main(void) {
    double x = 2.0;
    for (int i = 0; i < 20; i++) x = x * 1.5 + 0.25;
    printf("%.6f\n", x);
    float f = 1.0f;
    for (int i = 0; i < 30; i++) f = f * 0.999f + 0.001f;
    printf("%.6f\n", f);
    double s = sqrt(2.0);
    printf("%.12f\n", s);
    long l = (long)(x * 1000.0);
    printf("conv=%ld\n", l);
    uint16_t a[8] = {1, 2, 3, 1000, 5000, 7, 8, 9}, b[8] = {9, 8, 7, 3, 4, 5, 6, 10}, c[8];
    uint16x8_t va = vld1q_u16(a), vb = vld1q_u16(b);
    vst1q_u16(c, vaddq_u16(va, vb));
    for (int i = 0; i < 8; i++) printf("%u ", c[i]);
    putchar('\n');
    float m[4] = {1.5f, 2.5f, 3.5f, 4.5f}, n[4] = {2.0f, -1.0f, 0.5f, 4.0f}, o[4];
    float32x4_t vm = vld1q_f32(m), vn = vld1q_f32(n);
    vst1q_f32(o, vmulq_f32(vm, vn));
    for (int i = 0; i < 4; i++) printf("%.2f ", o[i]);
    putchar('\n');
    uint8_t src[37], dst[37];
    for (int i = 0; i < 37; i++) src[i] = (uint8_t)(i * 7);
    memcpy(dst, src, 37);
    printf("memcpy_ok=%d\n", memcmp(src, dst, 37) == 0);
    memset(dst, 0x55, 37);
    int all = 1;
    for (int i = 0; i < 37; i++) all &= dst[i] == 0x55;
    printf("memset_ok=%d\n", all);
    return 0;
}
