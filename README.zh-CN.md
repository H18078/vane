# vane

**在 iPhone 和 iPad 上运行 arm64 Linux 用户态 —— 不模拟整台 VM，不跑内核。**

vane 是一个用户态引擎：装载 arm64 Linux ELF 程序，给它一套 Linux 系统调用接口，
在 arm64→arm64 的 JIT 上运行。没有要引导的机器：没有固件、设备树、中断控制器、
客机内核。客机程序直接在宿主 CPU 上跑；JIT 只重写那些碰到"机器"的指令 ——
访存、`svc`、TLS、PC 相对地址、缓存维护。

[English](README.md) | 简体中文

## 和 crate 的关系

vane 沿用 [crate](https://github.com/oneamendez/crate) 的架构路线
（Rust、基于指令复制的 arm64→arm64 JIT、带版本的 C API、iOS 上同样的 W^X
区域约定），但把对象从整台机器换成了用户态。crate 的文档写明了它的时间花在哪；
`docs/DESIGN.md` 里有一张表，逐条对照 crate 记录的慢点和 vane 的重新设计：
客机 MMU、跨 CPU 的 TLB 维护、设备退出、异常级在 vane 里不存在；剩下的开销
（访存翻译、块退出、自修改代码、翻译器速度）则逐项直接处理。

## 状态：v0.1（进行中）

- 静态 arm64 Linux ELF（musl）在 JIT 上跑通：ELF 装载、栈与 auxv、基础系统调用、退出。
- 宿主：Linux arm64（开发与 CI，宿主原语直通）和 Darwin（macOS 与 iOS，Linux 系统调用翻译到 Darwin）。
- C API draft v0（`include/vane.h`）和 XCFramework 打包脚本。
- 尚未做：fork/exec、线程、信号、动态链接、解释器后端。见 [docs/PLAN.md](docs/PLAN.md)。

## 目录

    include/vane.h        C API（draft v0）
    crates/
      vane-host           宿主原语与 W^X JIT 内存（Linux、Darwin）
      vane-core           客机内存：arena、页表、VMA、ELF 装载
      vane-jit            解码器、翻译器、软件 TLB、代码缓存、调度器
      vane-abi            Linux arm64 ABI：syscall、fd、rootfs、进程启动
      vane-ffi            C API 实现（静态库 libvane.a）
    tools/
      vane-run            命令行运行客机程序
      vane-bench          为客机运行计时（只记录，不设门槛）
    examples/c/smoke.c    C API 冒烟程序
    tests/guest/          静态客机测试程序（原生 vs vane 对比）
    tests/run-guest-tests.sh
    tests/run-c-smoke.sh
    tests/busybox.sh
    docs/                 设计、计划、决定、来源说明

## 构建与测试

需要 Rust 1.83 或更高、一个 C 编译器，以及（跑客机测试时）
`musl-gcc`/`musl-tools`。

    cargo build --release
    cargo test
    tests/run-guest-tests.sh          # 编译客机程序，原生与 vane 逐字节对比
    tests/run-c-smoke.sh              # 链接 C API 并跑一个客机程序

运行一个程序：

    target/release/vane-run --root /path/to/rootfs /bin/prog arg1 arg2

`--root` 是作为客机 `/` 的宿主目录。
`target/release/vane-bench --root /path/to/rootfs --runs 5 /bin/prog`
输出一行 JSON，含每次运行的最小/中位/平均毫秒数。

## C API

`include/vane.h` 为 draft v0：一次调用把一个客机程序跑到退出。

```c
#include <vane.h>

vane_options opt = {0};
opt.struct_size = sizeof opt;
opt.root = "/path/to/rootfs";
const char *argv[] = {"/bin/hello", "arg1", 0};
opt.argv = argv;
vane_result res;
if (vane_run(&opt, &res) == VANE_OK)
    printf("exit %d\n", res.exit_code);
else
    printf("error: %s\n", res.error);
```

在 iOS 上通过 `jit_region` / `jit_region_write` / `jit_region_size` 传入
可执行内存（由 app 让 debugger 准备区域，沿用 crate 的约定）；Linux 与
macOS 上把 `jit_region` 留空即可让 vane 自行映射。

## 许可证

[Mozilla Public License 2.0](LICENSE)。
