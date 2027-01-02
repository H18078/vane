# vane 设计（直映优先版）

> 设计原则（一句话）：**能直接执行的指令不展开，能直映的内存不查软件页表，
> 能交给 Darwin 的工作不重复实现，只在 Linux 与 Darwin 的语义边界付费。**

目标形态：user-mode 引擎，跑未修改的 Linux arm64 用户态（Alpine musl /
Debian、Ubuntu glibc rootfs），多进程、线程、信号、epoll、pty、socket、
动态链接；iOS 为主宿主（JIT 通过 StikDebug/debugger 附加授权），macOS
桌面先验证；性能主路径是 Node.js（Claude Code / Codex）。

本文取代 v0.1 的 framed-only 设计。v0.1 已实现的部分（拷贝 JIT、慢路径、
jump cache、软件页表/TLB 原型）保留并按下文改造。

> **阅读说明（定稿）**：§10 与 §11 是最终定稿。冲突时以 §10/§11 为准：
> iOS 无 extended-VA 权限 ⇒ **Compat 是 iOS 唯一主后端**；Direct 只作
> macOS/Linux 桌面与“探针证明有洞”的可选加速。§0–§8 中“进程默认整体
> Direct”的措辞请按此理解。

---

## 0. 四条原则与不变量

| 原则 | 落点 | 不变量 |
|---|---|---|
| 能直接执行的指令不展开 | 指令层 | 普通 ALU/DP/分支/FP/SIMD/原子指令原样发射；只有语义真不同（SP、X18、X15–X17 写透、svc、系统寄存器）才改写 |
| 能直映的内存不查软件页表 | 内存层 | 进程的地址空间默认整体 **Direct**：guest VA == host VA 在直映窗口内，宿主硬件 MMU 完成翻译，访存指令零额外指令 |
| 能交给 Darwin 的不重复实现 | 宿主层 | 物理页/文件页/COW/线程调度/VFS/socket/kqueue/pty/时钟/随机数交给 Darwin；vane 只维护 guest 页表语义与结构翻译 |
| 只在语义边界付费 | 全部 | 付费点穷举为：① Direct 不可行的进程降级 Compat（偶发）② Compat 的 TLB 检查（仅在 Compat 进程里）③ svc 边界 ④ 结构/errno/信号编号翻译 ⑤ Darwin 缺失语义（futex/epoll/inotify/signal 队列/fork） |

两条硬性纪律：

1. **不允许“静默降级/静默成功”**：任何 mmap/mprotect/brk/fork 请求如果
   不能在 Direct 下保持 Linux 语义，必须在系统调用返回前明确决定走
   Compat（语义仍正确、性能有记录）或返回错误；绝不假装成功。
2. **一个客机地址空间同一时刻只有一种模式**（Direct 或 Compat）。这样翻译器
   对每条访存静态知道要不要发检查指令，不需要运行期判地址范围。模式切换只
   发生在明确的边界点（系统调用、fork、exec，见 §2.6）。

---

## 1. 总体结构

```
+--------------------------------------------------------------+
| Minis / 宿主 App（一个宿主进程，App 授权 JIT 区域）           |
|                                                              |
|  vane-jit      拷贝 JIT：块翻译、chained branch、原生 svc 桩  |
|  vane-core     地址空间：Direct 切片 + Compat 软件页表        |
|  vane-abi      假内核：Linux arm64 ABI、进程/线程/信号/fs/net |
|  vane-host     Darwin 直通：mmap/mprotect、pthread、kqueue、  |
|                socket、posix_openpt、时钟、getentropy        |
+--------------------------------------------------------------+
        │ svc / 缺页 / 慢路径退出              ▲ 直映窗口 / 宿主 VM
        ▼                                      │
   翻译后的宿主代码在 MAP_JIT 区执行  ───────────┘
```

- 所有客机进程/线程都住在**同一个宿主进程**里（iOS 无宿主 fork/exec）。
  客机线程 = 宿主 pthread（各自 `CpuState` + TLS + 可选的每线程 TLB）。
- 客机进程 = 一个地址空间对象（Direct 切片或 Compat 软件页表）+ 一个
  宿主线程组；假内核调度 fork/exec/wait/signal/futex。
- 宿主地址空间里只有三块属于 vane：**直映窗口**（Direct 客机内存）、
  **Compat 宿主 backing 区**（Compat 进程的匿名/文件内存）、**MAP_JIT
  代码区**。其余留给 App。

---

## 2. 内存：Direct 优先，Compat 兼容

### 2.1 Direct（直映）

- 宿主启动时（或首个客机进程创建时）用 hint（绝不 `MAP_FIXED` 覆盖已有
  映射）保留**一块大窗口**：`[W, W+S)`，整段 `PROT_NONE` 归 vane 专有。
  候选 `W = 0x100_0000_0000`（1 TiB 基址；macOS 上实测可保留 4 TiB）。
  iOS 实际可保留大小由签名 entitlements（`extended-virtual-addressing`
  等）与设备决定：启动时探测，窗口大小 = 实得值。
- **每个 Direct 客机进程占窗口里一块互不重叠的切片**（4 GiB 对齐，方便
  V8 指针压缩笼；初始 8/16 GiB，可按空闲表增长）。切片内 guest VA 与
  host VA 完全相同。
- 页大小：**宿主页 = 客机页 = 16 KiB**（全平台统一，`AT_PAGESZ=16384`；
  Darwin 16 KiB；Linux 开发宿主也按 16 KiB 跑，保持单一 ABI）。
- Direct 的映射操作直接落到宿主页：
  - `mmap(匿名)` → 在切片内 `mmap(MAP_FIXED, RW)`（零页按需）
  - `mmap(文件)` → `mmap(file, MAP_FIXED, MAP_PRIVATE/MAP_SHARED)`，
    零拷贝、Darwin page cache 共享
  - `mprotect` → 宿主 `mprotect`（16 KiB 粒度；`PROT_EXEC` 去掉——客机
    可执行页对我们是可读数据，不需要宿主 exec）
  - `munmap`/`mremap` → 宿主 `munmap`/`mremap`（切片内回到 PROT_NONE）
- **访存指令原样执行**：不查 TLB、不加 delta、不借寄存器。
- **页错误交给 Darwin**：Direct 进程的 `SIGSEGV/SIGBUS` 由每线程处理器
  按 `si_addr + si_code` 变成：
  - 守卫页 / PROT_NONE / 权限违例 → 投递 guest SIGSEGV/SIGBUS（含正确
    `si_addr`、`si_code` 映射）；
  - 栈增长/按需提交的 VMA → `mprotect(RW)` 后返回，指令重试；
  - 其余宿主错误 → 进程崩溃（引擎 bug）。
  文件私有页/COW（同进程内 `MAP_PRIVATE`）由 Darwin 自己处理。
- 布局（切片内）：4 GiB 对齐槽放 PIE/动态库笼；栈放切片顶；`mmap`
  自顶向下在下方；`brk` 在 ELF 之后。假内核是所有地址的分配者，地址
  对客机可见但 Linux 允许内核任意选（auxv 告知）。

### 2.2 Compat（兼容路径）

- 软件地址空间：每进程独立的 48 位页表（4 级 / 9+9+9+9 或等价的哈希
  多级表），VMA 表，**guest VA 是纯软件数字**，不占宿主 VA；V8 的
  128 GiB `PROT_NONE` 懒保留、Go 的大保留在这里只是一个 VMA 记录。
- 物理页交给 Darwin：匿名页来自宿主 `mmap`（或分块 acquire/释放），
  文件页用宿主 `mmap(file MAP_PRIVATE/SHARED)` 的 chunk 作为 backing，
  PTE 只用 `delta = host - guest` 指向它（不把文件读进“帧”）；COW 用
  软件只读 PTE + 写时复制（或对文件私有映射直接依靠 Darwin COW）。
  读多页共享缓存：同一文件同一偏移只保留一个宿主 backing 区。
- 软件 TLB（仅 Compat 进程需要）：每线程 8192–16384 项 × 16 B，
  `{ tag/asid, delta, perms }`；**持久跨系统调用**；条目带进程 ASID，
  进程切换不整表清；按页失效（mprotect/munmap/写时复制）。
  - 索引：低 15 位 vpn（32K 表）或折叠索引 + 2-way 组相联，避免
    “高位不同、低位相同”的热页互撞（v0.1 踩过）。
  - 快路径 6 条左右指令：

      ubfx  x15, addr, #12, #15        ; 或折叠 1–2 条
      sub   x15, sp, x15, lsl #4       ; 取 TLB 槽
      ldp   x16, x17, [x15]            ; tag, delta
      and   x15, addr, #~0xfff
      cmp   x16, x15
      b.ne  cold
      ldr   wt, [addr, x17]            ; 单寄存器访问
      （LDP/STP：先 add host,addr,x17 再零偏移访问）

  - **stretch 优化**：块内同一基址、连续、中间没有分支/写基址的多次
    访问（结构体字段、函数序言/尾声的保存）只查一次页，算出宿主基址，
    其余访问直接零偏移。
  - 权限只在 TLB 填充（慢路径）时查软件 PTE，命中不再查。
- 慢路径（共享 stub）：TLB 未命中 → 查软件页表/VMA：
  - 匿名：分配宿主页、清零、填 PTE（`delta`）；
  - 文件：按块挂宿主 `mmap(file)`，算 delta；私有写触发 COW；
  - 权限不足/未映射 → 生成 guest 缺页信号（`si_code=SEGV_MAPERR/ACCERR`）；
  - 返回“重试点”让原访问重跑（v0.1 已有）。
- `mremap/munmap/mprotect` 更新 PTE/VMA 并按页失效 TLB（ASID/代际）。

### 2.3 进程模式判定（在系统调用边界一次性决定）

```
新建进程/exec：若窗口有空切片且需要的 VA 布局可放（PIE/栈/mmap 均在切片内）
    → Direct；否则 → Compat（语义相同，性能不同，stats 记录原因）
Direct 进程运行中遇到任何 mmap/mprotect/brk/mremap 请求：
    能在该进程切片内直接表达（含 16K 对齐、无 4K/16K 粒度冲突）
    → 继续 Direct；
    不能（超出切片/窗口、保留区过大、需要宿主没有的语义）
    → 整个地址空间降级 Compat：暂停其线程（在安全点），把现有 Direct
      页拷入 Compat 宿主 backing、重建软件页表、切到 compat 翻译缓存，
      然后按 Compat 语义完成这次系统调用。
Compat 进程的映射永不升级回 Direct（除 exec 重建）。
```

- 关键点：**降级一次、代价一次**（拷贝该进程已驻留页），之后都在 Compat；
  不是每个访问判断。
- `stats` 记 `mode=direct|compat`、降级原因、拷贝字节数。
- **fork**：子进程一律以 Compat 起步（父进程的切片不能共享给子进程：
  同一批 VA 在同一宿主窗口里只能有一份）。实现＝把父进程 VMA/页快照
  复制到子进程的 Compat 空间（COW 可后续优化，先测拷贝成本）；
  子进程的代码页按 Compat 重翻译（按 (asid, mode) 分缓存）。
- **exec**：销毁旧地址空间内容，在新地址空间里加载 ELF；按 §2.3 重新
  尝试 Direct → **exec 后尽量恢复直映**。
- 跨进程共享内存/process-shared futex：Direct 进程的 `MAP_SHARED` 文件
  映射在宿主页缓存上天然共享（同一宿主 VA？不同进程切片不同 → 改成：
  两进程各自映射同一宿主 backing 的同一物理页需要不同 VA，Direct 不能
  别名 → 这种映射对 Direct 进程不适用，涉及时走 Compat；Compat 进程
  用同一宿主 backing 不同 delta 即可别名共享，语义正确）。

### 2.4 内存语义边界（不得静默成功）

- 固定地址映射落在 Direct 切片外、COW/共享映射无法由 Direct 表达、
  客机要求的页粒度与宿主冲突（我们已统一 16K，4K 对齐请求按 Linux
  16K 内核方式返回 EINVAL）、超出 48 位 VA、地址 0 附近（`__PAGEZERO`）
  → 显式 Compat 或错误码。
- Direct 进程的 `mprotect(PROT_EXEC)` 永远只设 `PROT_READ`（客机代码
  由翻译器执行）；`ic ivau`/`mprotect`/`munmap` 触发的代码失效见 §3.5。

### 2.5 数据结构（示意）

```rust
enum AsMode { Direct { slice: SliceId, base: u64, end: u64 }, Compat }

struct AddressSpace {
    mode: AsMode,
    vmas: RangeMap<Vma>,
    pt: Option<PageTable>,         // 仅 Compat
    asid: u16,
    brk: u64, stack_top: u64, mmap_top: u64, pie_base: u64,
}

struct Vma {
    start: u64, end: u64,
    perms: Perm,                   // R/W/X
    kind: VmaKind,                 // Anon | File{file, off, shared} | …
    direct: bool,                  // Direct 进程里映射落在宿主切片内（总是 true）
}

// Compat 页表项
struct Pte { backing: HostChunk, off: u32, perms: Perm, cow: bool }

// 每线程（Compat 才有意义）
struct Tlb { entries: [TlbEntry; 8192], asid: u16 }
struct TlbEntry { tag_vpn_and_asid: u64, delta: i64, perms: u8 }
```
---

## 3. 指令层（vane-jit）

### 3.1 翻译单元与模式

- 基本块按 4 KiB 代码页切，不跨页，每块 ≤128 条 guest 指令；遇到分支、
  svc、系统寄存器/ic ivau、慢路径类指令终止。
- 翻译缓存条目键 `(asid, mode, guest_pc)`；一个地址空间模式改变（降级、
  exec）或页失效（ic ivau/mprotect 代码页）时对应条目整体丢弃。
- 块分两套发射模板：
  - **Direct**：访存不检查（§3.2）；
  - **Compat**：访存前发 TLB 快路径检查（§2.2 的 6 条序列），miss 走
    冷路径（共享慢桩）再重试。
  其余指令（ALU/DP/分支/FP/SIMD/原子）两种模式完全相同。

### 3.2 访存发射

- 解码出的地址形态先归一化（Base/Off/Pre/Post/Reg/Literal），再发射。
- **Direct 模式**：
  - 单寄存器 Base/`Off(imm>=0` 且为缩放无符号偏移`)` → 一条原样
    `LDR/STR`（`ldst_uoff`），立即数直接落在编码里；
  - 其他形态（非缩放 LDUR/STUR、Pre/Post 写回、寄存器偏移、字面量）
    → 计算地址到寄存器后一条零偏移访问（最多 2 条）；
  - 对 `LDP/STP/LDPSW`、独占/LSE 原子、结构化 SIMD（Raw 类）：把原指令
    Rn 换成计算出的基址寄存器直接执行（成对指令强制 offset 模式编码，
    写回由生成代码做）；`X15–X17` 作数据寄存器时先按写透规则同步；
  - `SP` 基址：借用寄存器装入 guest SP；`X18`：借用寄存器装入。
- **Compat 模式**：
  - 地址归一化后，发 6 条 TLB 检查；命中：
    - 单寄存器：`ldst_reg(..., a_reg, delta_reg)` 一条（reg-offset 形式）；
    - Raw 类：`add host, a_reg, delta; 原指令 [host]` 两条；
  - 未命中：冷路径 → 慢桩（保存必要状态、调 Rust `slow_mem`：软件页表
    查/填、COW、文件块挂接、权限缺页），返回重试点重试；
  - 块内 stretch：同一基址连续访问序列只做一次检查（复用 host base），
    其后的偏移访问直接零偏移；本设计把它作为块构建时的局部优化 pass。

### 3.3 分支与控制流

- 块尾不再一律走 epilogue：
  - 静态目标（`B`、条件分支的两目标、`CBZ/CBNZ`、`TBZ/TBNZ`）→
    **chained branch**：块尾直接 `b`/`b.cond` 进目标块入口，寄存器
    保持在宿主寄存器里，不落 state、不查 cache；目标块未翻译时先落到
    “翻译桩”，由调度器翻译后回填直接跳转（单后继链接）。
  - `BL`：目标若已知→链式直跳 + 把返回地址（guest `pc+4`）压入
    **返回地址栈**（宿主内存中的每线程小栈）；未知/间接→普通调用退出。
  - `RET`：弹出返回地址栈顶（校验与目标一致），直接跳回；不匹配才走
    间接分支路径。
  - 其他间接（`BR`/`BLR` 寄存器目标）：**站点内联缓存**：每站点一组
    `{tag: guest_pc, target: host_entry}`，命中直接 `br`，未命中退出
    翻译新目标。
- 所有“退出到 Rust”的固定路径（epilogue）只留给：svc、系统指令退出、
  慢路径/缺页、翻译桩未命中、模式切换点；epilogue 保存全部 GPR
  （X0–X14、X19–X30 直接映射；X15–X17 走 state）、NZCV；向量寄存器按
  `fp_flag` 惰性保存（v0.1 已有）。
- 自修改/失效：`ic ivau`、`mprotect` 改代码页、`munmap`、`exec` 按代码页
  丢弃翻译缓存并失效站点缓存；跨线程安全用**纪元/隔离回收**（见 §3.5）。

### 3.4 svc：原生快路径 + 紧凑分派

- Linux arm64 `svc #0`：调用号在 `x8`。翻译器在块内做**常量追踪**
  （`mov/movz/movk/orr/add` 等对 x8 的赋值，遇到分支/标签/不确定就
  放弃），块尾 svc 时若 x8 为常量 → 直接把该 svc 站点链到**专用原生
  适配桩** `stub_<nr>`；否则链通用紧凑分派桩。
- 专用桩（每 syscall 号一份，生成一次、放 MAP_JIT 区）：
  1. 只保存该调用会破坏、且 Linux ABI 要求跨 svc 保留的寄存器；
  2. 取 guest 参数（x0–x5），按需翻译结构/标志（表驱动：`write(fd, buf,
     len)` 的 buf 若在 Direct 页且连续，可**直接把 guest 指针交给宿主**
     `write`；在 Compat 页则拷出/按页走）；
  3. `bl` 宿主函数（如 Darwin `write`）；
  4. 返回值 → `x0`（负 errno 直接返回；宿主 errno 用内联表转成 Linux
     errno）；恢复寄存器、`br` 回 guest 的下一条指令（pc+4）。
  典型 `write` 快桩：零“整机保存”，零内核模拟，零缓冲区复制（Direct
  缓冲）；生命周期/语义需要时（如宿主异步持有缓冲）才复制。
- 通用分派桩（x8 未知时）：保存完整 `CpuState` → Rust `syscall_dispatch`
  → 返回恢复。慢路径由“紧凑编号表”分发，不作为热路径。
- 语义边界（永远在这层付费）：参数约定差异、结构体布局（`stat`、
  `termios`、`sockaddr`、`sigaction`）、标志位、errno 编号、信号编号、
  `ioctl` 号、路径/文件系统元数据。

### 3.5 JIT 代码内存与并发

- 翻译代码放在 App 已授权的可执行区（`MAP_JIT` + `pthread_jit_write_protect_np`
  写保护切换；iOS 由 StikDebug/debugger 附加打开 JIT，macOS 用
  `allow-jit`）。代码缓存**跨线程共享**，写时按线程关/开保护；
  分配器按块粒度高水位增长，满时按 AST/RCU 纪元回收（执行中的块不能
  立即复用）。
- 自修改代码：
  - 客机 V8 原地修补/写代码页：写是普通 guest store（Direct 页 RW 或
    Compat 页可写），随后 `ic ivau`（或 `mprotect` 变更）退出到假内核
    → 按地址范围丢弃缓存（含该页所有块的 Direct/Compat 变体与站点内联
    缓存）、把失效事件挂到全局纪元；
  - 多线程：目标线程在块入口/回边检查纪元或通过安全点退出；
  - **客机 `PROT_EXEC` 只是数据权限**：宿主侧永远不要求 PROT_EXEC；
    V8 的“双映射写代码（same physical code page writable at alias,
    executable at original）”属于内存语义（共享映射/别名），按 §2.4
    决定 Direct 或 Compat（Compat 的共享 backing 可自然表达别名）。
- 翻译器不在信号处理器里运行；慢路径与翻译都在调度器上下文。

### 3.6 寄存器/状态约定（沿用 v0.1 并精炼）

- 宿主 `SP` = `CpuState*`（spill 用 `[sp,#imm]`）；guest SP 在 state。
- 直接映射：guest x0–x14、x19–x30 在宿主同名寄存器；NZCV 在宿主标志；
  向量 v0–v31 用 `fp_flag` 惰性保存到线程上下文。
- `X15–X17`：guest 值在 state 写透（Compat 作 TLB 检查 scratch；
  Direct 也可作改写/临时寄存器）；只有**命名它们的指令**付
  `ldr/str`。
- `X18`：Darwin 平台寄存器，命名它的指令借用其他寄存器替换。
- 借用寄存器：从 X19–X29 里排除本指令命名寄存器后取，块内只在需要时
  存/取，块尾前全部归位——fault 时 guest 寄存器精确。

---

## 4. 假内核（vane-abi）

### 4.1 交付面

- 动态链接：`PT_INTERP` 加载 `ld-musl-aarch64.so.1` / `ld-linux-aarch64.so.1`，
  auxv（`AT_PHDR/ENTRY/BASE/PAGESZ=16384/HWCAP=0/EXECFN/RANDOM`），
  ld.so 的 `mmap/mprotect/madvise`；musl 与 glibc 两套都过。
- 进程：`fork/clone(CLONE_VM)/execve/wait4/exit/exit_group`、进程组/会话、
  `pipe2`、`SIGCHLD`。fork 子进程按 §2.3 走 Compat 拷贝；exec 恢复
  Direct 尝试。
- 线程：`clone` 带 `CLONE_VM` → 宿主 pthread；`set_tid_address`、
  `set_robust_list`、TLS（`TPIDR_EL0` 由翻译器模拟的 mrs/msr 维护）、
  独立栈/guard。
- 同步：`futex`（等待队列用宿主等待/唤醒机制：pthread cond/ulock），
  `FUTEX_WAIT_BITSET/PRIVATE` 常用集；
- 信号：自管挂起队列（rt 信号+`sigqueue` payload、排队、`sigaltstack`、
  `rt_sigaction`、`rt_sigreturn`）；宿主信号只用于打断阻塞中的宿主调用
  （每个阻塞点可中断），handler 在 guest 栈上 trampoline 执行。
- 事件：`epoll`（→kqueue 语义层，ET/LT/ONESHOT 差异文档化）、
  `eventfd/timerfd` 自建、`poll/select`、`signalfd` 可选。
- 终端：pty（`posix_openpt` 等）、`termios` 翻译、`TIOCGWINSZ`、
  作业控制用信号。
- 网络：socket 直通（`socket/bind/connect/listen/accept/send/recv/
  getsockopt/…`，`sockaddr_un` 长度等 ABI 转换，`SCM_RIGHTS` 传递），
  `/etc/resolv.conf` 给 guest 自己解析 DNS（不自建协议栈）。
- 文件系统：rootfs 目录直通宿主 VFS（`openat/statx→stat/
  getdents64→dirent/readlink/rename/unlink/…`），16 KiB 页对齐检查；
  合成 `/proc`（`self/stat、maps、status、cpuinfo、meminfo` 等最小集）、
  `/dev/{null,zero,full,random,urandom,tty,ptmx}`。
- 线程/时钟/随机：`clock_gettime/gettimeofday/clock_nanosleep`、
  `getrandom` 直接调宿主。
- **ENOSYS 清单**（文档化）：`rseq`（glibc 会优雅关闭）、`io_uring`、
  `bpf`、`perf_event_open`、`seccomp`、`keyctl`、namespace/mount、
  `ptrace`、`userfaultfd`、`memfd_create`（可用 tmpfile 垫）、
  `process_vm_*`、`kcmp`…

### 4.2 复用 Darwin 的对照表

| Linux 能力 | 实现方向 | vane 只付 |
|---|---|---|
| read/write、lseek、fsync | 宿主文件接口 | fd 虚拟化、errno、缓冲区 Direct/Compat 判定 |
| mmap/mprotect/munmap/brk | Direct：宿主映射；Compat：软件页表 + 宿主 backing | 模式判定、VMA/PTE、TLB、失效同步 |
| socket、TCP/UDP | 宿主 socket | ABI/结构/errno 转换 |
| 客机线程 | 宿主 pthread | TLS、信号、futex 语义 |
| futex | 宿主等待/唤醒 | Linux futex 语义（队列、bitset、robust 最小集） |
| epoll | kqueue | epoll 语义层 |
| 定时器/时钟/随机 | 宿主对应能力 | CLOCK_*/标志映射；timerfd 自建 |
| pty | posix_openpt/openpty | termios/ioctl、作业控制信号 |
| 信号/PID//proc | — | 队列/投递/合成（开发工具实际需要的最小语义） |

### 4.3 缓冲区与零拷贝策略

- Direct 页上的连续缓冲区：**直接把 guest 指针交给宿主调用**（write、
  read、send 等），不做复制；是否复制由接口生命周期/语义决定（例如宿主
  可能异步持有 → 复制），不强制一律零拷贝。
- Compat 页上的缓冲区：按页从 backing 拷贝或逐段调用；大块用
  writev/readv 拼接。
- 页错/缺页/COW 的触发在慢路径内完成，不在宿主 syscall 失败后重试。

---

## 5. Node / V8 性能主路径

- **普通堆访问直接内存**：Node 进程走 Direct（切片需容纳 4 GiB 指针对
  齐笼 + 代码区 + 堆 + 栈 + mmap；例如 16–32 GiB 切片）。V8 若启用
  V8 sandbox 请求 128 GiB 懒保留 → 超出切片 → 按 §2.3 **整进程降级
  Compat**（语义正确）或在实测确认 Node 发行版未启 sandbox 时不发生；
  两种结果都记录 stats，不许静默裁剪。
- **V8 生成的机器码**：V8 写自己的 code space（普通 guest store、
  mprotect、`ic ivau`），vane 按需翻译、直接执行；热代码只在修改/映射
  变化时失效（同 §3.5）；不重复翻译未变代码。
- `worker_threads`：克隆线程 = 宿主 pthread（共享地址空间），不塞进
  单线程调度器。
- libuv：epoll/eventfd/timerfd/信号/文件 I/O 分别落到宿主 kqueue、
  时钟、VFS；线程池（fs/dns/crypto）是宿主线程。
- Guard 页（V8 在 Direct 里的 `PROT_NONE` 页）：宿主 `mprotect(PROT_NONE)`
  + SIGSEGV 转 guest SIGSEGV；低地址 1 MB guard：Linux 上 `mmap_min_addr`
  也不允许映射 0 页——与真实 Linux 行为一致，按需在 guest 视角处理。
- 原生 `.node` 扩展属于客机 ELF：由 vane 加载执行（不交给 Darwin
  `dlopen`）。
- **不做的事**：不注入 `--jitless`、不替换成 iOS Node、不裁剪并发来
  “声称支持 Node”。

---

## 6. 性能预算与付费边界

| 路径 | 额外成本 | 说明 |
|---|---|---|
| 普通指令（ALU/DP/FP/SIMD/分支目标） | 0 | 原样发射 |
| 分支（已翻译目标） | ~0（1 条直接 b） | chained branch + BL/RET 配对 |
| 访存（Direct 进程） | 0 | 原样 LDR/STR，硬件 MMU |
| 访存（Compat 进程） | ~6 条检查 +（命中后 1–2 条访问） | TLB 命中；miss 走慢路径（每页一次）；stretch 摊薄 |
| svc（x8 常量可追踪） | 专用桩：保存必要寄存器 + 宿主调用 + 返回值 | 不做整机保存、不模拟内核实现 |
| svc（未知号） | 整机保存 → 分派 → 恢复 | 冷路径 |
| 缺页/COW/文件页 | 慢路径（每页一次） | 文件页由 Darwin 按需读 |
| 进程创建（fork） | Compat 拷贝（只到 exec） | 可测、可后续 COW 优化 |
| 语义翻译（结构/errno/信号/标志） | 每边界一次 | 无法外包的税 |

目标：Direct 计算/内存型 ~1.1–1.3× 原生；Compat ~1.5–2.5× 原生；Node
（Direct 堆 + V8 代码翻译）争取 ~2× 原生；syscall 密集负载 ≈ 原生 +
翻译常数。

---

## 7. 实现计划与验收

**M0（已有）**：v0.1 拷贝 JIT、慢路径、jump cache、framed 原型、
测试（14 客机 + 29 busybox）、CI、探针工具。

**M1 指令层提速（不依赖 iOS）**：chained branch + 修补桩、BL/RET 配对、
间接站点内联缓存；Compat 模式 TLB 6 条 + 冲突安全索引 + stretch；
svc 常量追踪与专用原生桩框架（先 write/read/exit 几个）。基准：
sha256sum/wc/awk A/B。

**M2 内存双态（Linux 宿主先行）**：Direct 切片分配器 + 窗口探针；
Direct 进程 mmap/mprotect/brk/文件直通 + SIGSEGV 语义转换；Compat 升级
（48 位页表、把 512 MiB arena 换成 Darwin 宿主映射 backing、文件 chunk
共享缓存、TLB 扩容、ASID）；整进程降级流程；fork→Compat 拷贝、exec→
回 Direct。测试矩阵两模式全跑。

**M3 假内核主线**：PT_INTERP + musl ld.so；clone(线程)+futex；fork/
exec/wait/SIGCHLD；自管信号队列；epoll→kqueue/eventfd/timerfd；pty/
termios；socket；`/proc` `/dev`。macOS 跑通 Alpine → node → 一次请求 →
bash 子进程 → 交互 TUI。

**M4 glibc 与 Node**：glibc ld.so、rseq ENOSYS 路径、/proc 补齐；
Node 22 启动、4 GiB 笼对齐切片、V8 代码翻译与 self-mod 失效、worker_
threads、npm；验证 `claude` / `codex` 单进程出请求与子进程执行。

**M5 iOS**：xcframework 嵌入 App（先 macOS 桌面）、StikDebug JIT 通道
（每次启动重新授权）、真机窗口/线程/fd/信号探针；真机验收项待定
（以后续实测记录为准），验收前不改客户端引擎固定版本。

**性能/正确性门槛**：两模式 × 客机 14 + busybox 29 全过；同一组基准
在真机 A/B 中给出 Direct vs Compat 与性能回归判定。

---

## 8. 风险与待验证（三边界 + 假设）

1. **窗口大小/entitlements**：`extended-virtual-addressing` 申请与否、
   真机可保留窗口大小、4 GiB 对齐切片、线程/fd 上限（已备 iOS 探针
   `tools/ios-probe`）。
2. **fork→exec 的 Compat 成本**：拷贝字节数、exec 恢复 Direct 的命中率
   （若子进程大量 exec，则 fork 拷贝可换 COW 或延迟复制）。
3. **JIT 自修改同步**：V8 原地修补/双映射/跨线程失效与翻译缓存/站点
   缓存的纪元同步必须实测。
4. **内存语义不静默**：固定地址/COW/共享/页粒度冲突的判定表要穷举，
   漏一个就是“错误地返回成功”。
5. **SIGSEGV/ucontext 重试**在 arm64 Darwin 多线程下可靠性（identity
   探针里的 `fault_retry` 一项已在 iOS 探针 App 里）。
6. **glibc 依赖**（rseq ENOSYS、ld.so、/proc、vDSO 缺失回退）；
   Node 的 16 KiB 页与 128 GiB 保留行为实测。
7. **iOS 分发**：App Store 不允许普通 App 的 JIT；vane 走 StikDebug/
   debugger 附加（crate-ios 已验证的路径）；无 JIT 时保留解释器后端的
   后备不计入本设计主线。
---

## 9. 审阅：按 agent 编码工具链负载的修订（2027-01-02）

负载：开发工具链（gcc/clang/make/python/git/Go/Rust）、包管理（apk/npm/pip）、
Node 与 V8、Codex CLI（Rust）、Claude Code（Node）、DeepSeek harness 等
agent 工具（大量 fork/spawn `bash/rg/git`、pty TUI、网络、文件监听）。

### 9.1 必须修订的五点

1. **fork 的写时复制交给 Mach VM，Direct 父进程 fork 不得全量拷贝。**
   Claude Code / Codex / npm 每次 `bash -c`、`rg`、`git` 都是 fork+exec；
   Direct 父进程（典型是 Node，驻留几百 MB）如果 fork 时把页拷进子进程
   Compat 空间，每次 spawn 都是几百 MB 拷贝，不可接受。做法：
   - fork：子进程 Compat backing 的每个宿主区域用 **`vm_copy`/`vm_remap`
     （Mach VM object，内核级 COW）** 从父进程 Direct 区域映射而来；父进程
     保持 Direct 不动，父写/子写都由 XNU 在内存对象层做 COW，不触发用户态
     缺页。子进程 PTE 记 `guest VA → 子 backing 宿主 VA` 的 delta。
   - `clone(CLONE_VM|CLONE_VFORK)`（musl/glibc 的 `posix_spawn`、部分
     运行时的 spawn）：子线程与父共享同一地址空间直到 exec/exit，父阻塞；
     零拷贝、零模式切换，exec 时给新地址空间（优先 Direct 新段）。
   - Compat 父进程同样用 Mach VM COW 共享 backing（不同宿主 VA、同物理页）。
2. **Direct VA 用“全局直映池 + 每进程多段”，不是固定单切片。**
   池按 4 GiB 对齐块分配；进程按需追加段（PIE/栈 16 GiB 起步、V8 4 GiB 笼、
   Go/LLVM 大映射各取一块）。短命小工具（rg/git/cat）可以只给 1 段甚至
   直接 Compat（TLB 税在短进程里可忽略）；池满时新进程走 Compat，不把
   已 Direct 的进程强行降级。
3. **Node/V8 的 128 GiB 顾虑按实际构建判定（实测数据）。**
   本机（同一台设备，iSH Alpine）`node v22.23.5`：
   `process.config.variables` → `v8_enable_sandbox=0`、
   `v8_enable_pointer_compression=0`、`v8_enable_pointer_compression_shared_cage=0`；
   `/proc/self/maps` 120 条、总 VA **0.7 GB**、最大区域 5×128 MiB `rw-p`，
   **没有 128 GiB 保留**。⇒ Alpine 这版 Node 走 Direct 完全放得下。
   仍需在目标 rootfs（glibc 发行版 / 其他 node 构建）上重测一项：
   `node -p process.config.variables` 与启动后 maps 的最大保留；只有
   确实请求 >池大小的 `PROT_NONE` 保留时才触发整进程 Compat（§2.3），
   不许静默裁剪。
4. **ABI 清单按负载排优先级**（见 9.2）。agent 工具的体验瓶颈常在
   fork/spawn、syscall 个数（npm 大量 open/stat/read）、动态链接启动、
   epoll/信号唤醒，而不在指令执行；这些先做对，Direct/TLB 才有意义。
5. **实现顺序**：Compat-first（复用现有 framed 代码 + Mach VM backing +
   COW）先跑通“Alpine rootfs → node → claude/codex 交互 + bash 子进程”；
   Direct 作为进程模式开关并行接入（它复用同一 ABI/VMA 判定，只是翻译
   发射模板不同）。M2 的第一项从 TLB 6 条改为 **fork COW / posix_spawn**。

### 9.2 ABI 优先级（针对开发工具链 + agent 负载）

**P0（没有就跑不起来）**
- 动态链接：musl `ld-musl` + glibc `ld.so`（`PT_INTERP`、auxv、`AT_PAGESZ=16384`）。
- 进程/线程：`clone`(CLONE_VM 线程 + CLONE_VFORK/vfork)、`fork`、`execve`、
  `wait4`、`exit_group`、进程组/会话、`pipe2`、fd 继承与 `O_CLOEXEC`、
  fd 虚拟化（每进程 fd 表 → 宿主 fd 池，`dup/fcntl/SCM_RIGHTS`）。
- 同步：`futex`（WAIT/WAKE/BITSET/PRIVATE/robust 最小集）、`set_tid_address`、
  `set_robust_list`、TLS（TPIDR_EL0）。
- 信号：`rt_sigaction/rt_sigprocmask/sigaltstack/rt_sigreturn/kill/tgkill`；
  自管排队队列 + 宿主信号只打断阻塞；SIGCHLD/SIGINT/SIGTERM/SIGPIPE/
  SIGWINCH/SIGURG(Go)/SIGSEGV 语义。
- I/O 多路复用：`epoll_create1/ctl/wait`（→kqueue）、`eventfd2`、
  `timerfd_create/settime/gettime`（自建，叠宿主 timer/clock）。
- 终端：`posix_openpt` 对应调用、`/dev/ptmx`、合成的 `/dev/pts/N`、
  控制终端 `/dev/tty`（每个客机会话自己的 pty）、termios 翻译、
  `TIOCGWINSZ/TIOCSPGRP/TCGETS/TCSETS`，作业控制基础。
- 文件系统：`openat/close/read/write/readv/writev/pread/pwrite/lseek/
  ftruncate/fsync/fdatasync/statx→stat/newfstatat/fstat/getdents64/
  mkdirat/unlinkat/renameat(2)/linkat/symlinkat/readlinkat/faccessat/
  fchmod(at)/utimensat/mmap 文件/flock/fcntl 锁`；rootfs 直通宿主 VFS。
- 内存：`mmap/munmap/mprotect/mremap/brk/madvise/msync`（§2 双态）。
- 杂项：`getrandom`、`clock_gettime/gettimeofday/clock_nanosleep/nanosleep`、
  `uname`、`sysinfo`、`getrlimit/setrlimit`、`getuid/…`、`prctl` 常用、
  `rt_sigpending`、`getpid/gettid`、`sched_getaffinity`(6 或 8 个 CPU)。
- 合成 `/proc` 最小集：`/proc/self/{exe,fd/,maps,cmdline,stat,status,
  auxv?}`, `/proc/cpuinfo`, `/proc/meminfo`, `/proc/stat`, `/proc/loadavg`；
  `/dev/{null,zero,full,random,urandom,tty,ptmx,fd}`。

**P1（agent/构建常用）**
- `inotify_*`（Node `fs.watch`、tsc/vite/webpack 监听）→ kqueue vnode +
  FSEvents 近似；文档化差异。
- `memfd_create`（unlinked tmpfile 备用）、`signalfd`、`pidfd_open`（或
  ENOSYS 由调用方回落，要验证 Node/libuv 的行为）、`copy_file_range`
  （ENOSYS 回落或实现）、`splice/sendfile`（可选）。
- Codex CLI（Rust）探测的 `landlock_*` / `seccomp` / `unshare`：返回
  ENOSYS 并验证它走“沙箱不可用”的回退而不是拒绝启动（或提供绕过配置）。
- `clone3`/`rseq`/`statx`/`close_range` 等 ENOSYS 回退路径要逐项验证
  （glibc/musl 的回落逻辑）。
- `openat2`(ENOSYS 回落)、`statfs`、`sync_file_range`(ENOSYS)。

**P2（按需）**
- POSIX shm（`/dev/shm` 目录直通即可）、SysV IPC 最小、xattr（`cp -a`、
  tar 可能用；ENOSYS 可容忍）、`ptrace`（调试器，不承诺）、
  `io_uring`（ENOSYS；如 Node 探测则验证回落）、`userfaultfd`(ENOSYS)。

### 9.3 需要专项测试的兼容雷

- Codex CLI：Rust 二进制、Sandbox（landlock/seccomp）、子进程、TUI。
- Claude Code：Node TUI（raw termios、SIGWINCH、`/dev/tty`）、内嵌
  `rg`（guest ELF 执行）、MCP 子进程（node/python）、网络 TLS。
- npm/npx：lifecycle 脚本（`sh -c`）、大量 stat/open、`os` 模块读
  `/proc`/系统调用、`getrandom`。
- 工具链：gcc/g++（cc1/as/ld 多层 fork-exec、管道错误流）、make、git
  （`rename`/`mmap`/`flock`/`fsync`/hooks）、python（dlopen 扩展、线程、
  signal）、Go/Rust（多线程、futex、信号 SIGURG/SEGV、大 VA）。
- 设备内存预算：本机 `app_memory_bytes ≈ 908 MiB`（无
  increased-memory-limit 时）；Node+Claude Code+MCP+子进程并行很容易
  撞 jetsam，需评估签名 entitlements 或引导并发上限；`/proc/meminfo`
  报真实可用量。

---

## 10. 约束更新：没有 extended-virtual-addressing 权限时的 iOS 方案

（2027-01-02 定：产品签名拿不到
`com.apple.developer.kernel.extended-virtual-addressing`。）

### 10.1 影响

- iOS 默认 App 虚拟地址空间只有几 GiB 可用（xnu 文献：总 ~10.5–15.4 GiB、
  进程可用 ~2.5–7.4 GiB，视设备内存；iOS 14+ 的 "jumbo" 64 GB 档需要
  该 entitlement）。没有它：
  - **Direct 窗口基本不存在**：装不下 4 GiB 对齐的 V8 笼 + 栈/mmap，
    也装不下多个 Direct 进程；App 自身（dyld、JIT 代码区、堆栈、vane
    的 backing）已占掉大部分。
  - 因此 **iOS 上 Compat（软件页表 + TLB）是主后端**，Direct 仅在启动
    探针发现足够大的空闲 VA 洞且待运行进程的布局放得下时才可作为可选
    加速（默认关闭；实测很少发生）。macOS/Linux 桌面仍默认 Direct
    （供性能实验与回归对照）。
- 这正是同一台设备上 iSH-arm64 的做法（48 位软件页表 + 8192 TLB +
  CoW + lazy reservation）；我们的区别是用拷贝 JIT 替代解释器。
- 没有该权限**仍然需要**关注宿主 VA 预算：Compat 的 guest VA 不占宿主
  VA，但
  1. **backing 内存**（实际驻留的 guest 页）要宿主 VA；
  2. **JIT 代码区**（MAP_JIT）要宿主 VA——不必像 crate 默认 1 GiB，
     vane 用 64–256 MiB 可增长（满了按纪元回收），启动参数可调；
  3. 宿主 App 自身 + dyld + 线程栈。
  ⇒ 启动时探针（`mmap` hint 试洞 + `os_proc_available_memory()`）决定
  两个预算：`backing_pool_bytes`（宿主映射池）与 `code_bytes`（JIT 区），
  两者之和不得超过 App 可用 VA 与 jetsam 额度中较小者。

### 10.2 iOS（无 entitlement）内存实现

- 客机页 = 16 KiB（与宿主页一致；`AT_PAGESZ=16384`）。
- 软件页表：48 位 guest VA（4 级/等价稀疏结构）；`PROT_NONE` 懒保留
  （V8 128 GiB、Go 大保留）只写 VMA，不占任何宿主 VA。
- backing：**有界宿主池**（一块/几块 `mmap` 保留区，容量 = 探针得到的
  `backing_pool_bytes`，按 16 KiB 帧分配，Darwin 按需提交；池满 → 对
  guest 返回 ENOMEM/触发回收；不重复 Darwin 的物理页管理）。
  文件映射默认读入 backing 帧（按需分页，读文件由 Darwin VFS 做）；
  VA 余额充足时可对文件映射改用宿主 `mmap(file)` chunk（零拷贝、page
  cache 共享），预算不足时自动退回读入模式——选择结果记入 stats。
- 软件 TLB：每线程 8192–16384 项带 ASID、6 条内联检查、冲突安全索引、
  stretch、慢路径统一；`mprotect`/`munmap`/`ic ivau` 按页失效。
- fork/COW：Mach VM `vm_copy`/`vm_remap` 把父进程 backing 页 COW 共享
  到子进程 backing（不同宿主 VA 同一物理页，内核做 COW）；`clone
  (CLONE_VM|CLONE_VFORK)`/posix_spawn 共享父空间到 exec 零拷贝。
- 直接映射关闭时 §3.2 只用 Compat 发射模板；§2.3 的"Direct→Compat
  降级"流程在没有 Direct 时自然不触发。若将来拿到 entitlement，只需
  打开 Direct 窗口判定即可，不改其他层。

### 10.3 性能预期与优化重点（Compat-only iOS）

- 访存每条多 ~6 条检查 + 命中后 1–2 条访问；stretch 摊薄；分支靠
  chained branch + BL/RET 配对 + svc 原生桩。
- 预期：计算/内存型 ~1.5–2.5× 原生（对比 Direct 窗口可用时 1.1–1.3×），
  Node（V8 代码翻译）~2–3×；仍远快于 iSH 的线程码解释器（3–30×）。
  因此 iOS 上的优化顺序：svc 原生桩与 spawn/fork 成本 > TLB 6 条 +
  stretch > 其它。
- 文件读入 backing（无零拷贝）是 I/O 密集负载（npm/git/gcc）的额外
  拷贝成本；VA 预算允许时优先走文件 chunk mmap 路径。

---

## 11. 最终设计（定稿，一页版）

范围：**宿主进程内的“无内核 Linux”** —— 对 guest 暴露完整的 Linux arm64
用户态接口（syscall + 文件视图 + 进程/线程/信号 + 地址空间语义），不模拟
EL1、硬件页表、设备、驱动、内核调度器；物理页、文件、socket、pty、线程
调度、时钟、随机数全部用 Darwin 原语。目标：**快 + 像一台真 Linux**。

### 11.1 分层（只有四个 crate，职责单一）

| 层 | 职责 | 关键决定 |
|---|---|---|
| `vane-jit` 执行层 | 把 guest arm64 指令变成宿主可执行代码 | 拷贝 JIT；ALU/分支/FP/SIMD 原样发射；链式分支 + BL/RET 栈 + 间接分支缓存；svc 按 `x8` 常量直链原生桩；自修改代码按页失效 |
| `vane-core` 内存层 | Linux 地址空间语义（VMA/权限/共享/文件/COW/缺页） | 每进程一种模式：**iOS=Compat（软件页表 + TLB）；桌面=Direct（identity 窗口）优先，放不下→Compat**；统一 16 KiB 页；物理页交 Darwin |
| `vane-abi` 假内核 | Linux ABI：进程/线程/信号/futex/epoll/pty/socket/VFS/proc/dev | 自管对等语义（futex、信号队列、epoll），其余薄翻译到宿主；**unknown → ENOSYS，绝不静默成功** |
| `vane-host` 宿主层 | Darwin 原语薄封装 | mmap/mprotect/MAP_JIT、Mach VM `vm_copy`/`vm_remap`（COW fork）、pthread、kqueue、socket、posix_openpt、getentropy、clock |

### 11.2 执行层（性能所在，逐条）

1. 按 guest 页翻译成宿主块，放 **64–256 MiB 可增长 MAP_JIT 代码区**
   （iOS 没有 extended-VA，不学 crate 默认 1 GiB）；**epoch 回收**
   （flush/invalidate 时换代号，满了整批回收）。
2. 只有**语义真不同**的指令改写：SP 对齐约束、X18、`TPIDR_EL0`
   （guest TLS ↔ 每线程槽）、需要检查的访存（仅 Compat）、svc。
   其余（含 atomics/LSE、FP/SIMD、条件分支）**原样发射**。
3. **链式分支**：块尾把目标块地址直接写进宿主 `b`/`b.cond`（回填）；
   跨块不返 Rust；`ic ivau`/unmap/flush 按页失效链。
4. **BL/RET 返回地址栈**：call/ret 配对走宿主 `bl`/`ret` 或影子栈。
5. **间接分支**：调用点/块尾 inline cache（（guest pc → 宿主块）小表），
   当前 jump cache 是其原型。
6. **svc 原生桩**：翻译期追踪 `x8` 常量 → 直链每 syscall 专用桩
   （只存 caller-saved 需要项、直接进 Rust、内联 errno）；追踪不到走
   通用分派。
7. **同步异常**：宿主 SIGSEGV/SIGBUS/SIGILL/SIGFPE handler 借故障 PC
   找回 guest PC/故障类型，按 Linux `si_code` 语义处理：转成 guest
   SIGSEGV（精确 rt_sigframe）或返回 EFAULT/ENOMEM。
8. **Compat 快路径 = 6 条检查 + 大 TLB**：每线程 8192–16384 项带 ASID、
   折叠索引防冲突、统一慢路径、stretch（慢路径补齐同一页后续访问）；
   8192 TLB 用 128 KiB/线程。`mprotect/munmap/ic ivau` 按页失效。

### 11.3 内存层（iOS 与桌面的一致抽象）

- **统一 VMA 表**（地址、长度、prot、共享/私有、匿名/文件、名字）+
  后端解析出“宿主地址”。两种后端只在**每进程维度**选择，不静默降级：
  - **Compat（iOS 唯一主后端）**：48 位 4 级软件页表，`PROT_NONE`
    / 超大保留（V8 128 GiB、Go arena）只写 VMA，零宿主 VA 成本；
    backing = **有界宿主池**（启动探针定 `backing_pool_bytes`，16 KiB
    帧，池满 ENOMEM/回收）；文件映射两档：VA 够→宿主 `mmap(file)`
    chunk（零拷贝、page cache 共享），不够→按需读入 backing 帧；
    `madvise(DONTNEED)` 归还帧；Drop / munmap 回收。
  - **Direct（macOS/Linux 桌面默认；iOS 仅在探针发现足够大空闲 VA
    洞时可选）**：identity 窗口内 guest VA == host VA，宿主 MMU 零检查
    翻译；窗口内做 4 GiB 对齐切片池；窗口外/需要 4K 粒度/地址固定的
    进程走 Compat；exec/fork 是重新选择的边界点。已实现，保留。
- **统一 16 KiB 页**全平台（`AT_PAGESZ=16384`）；guest 二进制要求
  PIE（static-PIE 或动态 ld.so），ET_EXEC 不可重定位。
- **fork/COW 交给 Mach VM**：`vm_copy`/`vm_remap` 内核级 COW 共享父页
  （Direct 父进程不被复制；Compat 的宿主 backing 帧同理）；
  `clone(CLONE_VM|CLONE_VFORK)`/`posix_spawn` 共享父空间到 exec 零拷贝。
- **预算与探针**：启动时 `mmap` hint 试洞 + 页面大小 + 可用额度
  （`os_proc_available_memory`）→ 定 `code_bytes` 与
  `backing_pool_bytes`，两者之和 ≤ min(App 可用 VA, jetsam 额度)。
  `/proc/meminfo`、`sysinfo` 报 **App 可用额度**（不是设备物理内存），
  防止 V8 按 7.5 GB 设堆被 jetsam 杀。

### 11.4 假内核（“像真 Linux”的全部内容）

- **进程/线程**：guest 进程 = 地址空间 + 线程组；线程 = 宿主 pthread
  （TCB：CpuState、TLB、信号屏蔽/待处理位图、TLS 槽、futex/robust
  list、clear_child_tid）。`clone/clone3/fork/vfork/execve/execveat/
  wait4/exit/exit_group/gettid/set_tid_address`；zombie、进程组/会话、
  `kill/tgkill` 路由到自管信号队列。
- **信号**：自管队列 + 精确 guest `rt_sigframe`（`rt_sigreturn`、
  sigaltstack、siginfo 的 si_code/si_addr/si_pid）；投递点=系统调用
  出口 + 块回边检查 pending 标志（零成本无信号时）；阻塞中的 syscall
  被信号打断 → EINTR；宿主信号只用于故障捕获与给阻塞线程的唤醒。
- **同步**：`futex` 自管（guest 共享内存本就在宿主内存：原子 CAS +
  每等待者 parker/promise；支持 WAIT/WAKE/PRIVATE/BITSET/ROBUST）；
  `epoll` 按 Linux 语义自管（fd 表 + 就绪队列），事件源用宿主
  kqueue/自管 edge 模拟；`eventfd/timerfd/pipe2/signalfd`（简化）。
- **文件系统**：rootfs 是真实目录（Alpine/Debian/Ubuntu 直通），
  VFS 层把 guest 绝对路径解析到 rootfs 根 + bind mount；**fd 虚拟化**
  （guest fd ↔ 宿主 fd 表，管 CLOEXEC/dup/fcntl/O_NONBLOCK/offset/
  flock/权限位）；合成 `/proc`（self/{exe,maps,fd,root,cwd,environ,
  stat,status}、cpuinfo、meminfo、loadavg、stat、uptime）、
  `/dev/{null,zero,full,random,urandom,tty,ptmx,fd,pts/,shm/}`；
  `statfs/fstatfs/getcwd/chdir/mkdir/rename/unlink/symlink/readlink/
  utimensat/statx`（缺则回落 `fstatat+newfstatat`）。
- **终端**：宿主 `posix_openpt/grantpt/unlockpt` 出 pty；合成
  `/dev/pts/N`、控制终端 `/dev/tty`；termios ↔ Darwin termios 结构
  翻译，`TIOCGWINSZ/TIOCSWINSZ/TIOCSCTTY/TIOCSPGRP`；这是 Claude Code
  和 Codex TUI 的命脉。
- **网络**：guest socket 直通宿主 socket（fd 虚拟化统一管）；AF_UNIX
  路径重映射到 rootfs；DNS 由 guest libc 自己发报文（socket 已通），
  `/etc/resolv.conf` 由 rootfs 提供。
- **杂项**：`clock_gettime/gettimeofday/nanosleep/clock_nanosleep`、
  `getrandom`→getentropy、`uname`（报 Linux arm64）、`sysinfo`、
  `getrlimit/prlimit`、`sysctl` 最小集、`getuid…`（沙箱内映射/root
  伪装）、`rseq/restart_syscall` 桩。
- **ENOSYS 清单（诚实返回，绝不假装成功）**：`seccomp`、`landlock`、
  `unshare/setns`、`ptrace`、`io_uring`、`perf_event_open`、`bpf`、
  `kexec`、`mount`（除 bind 外的内核挂载）；验证过 Codex 对
  landlock/seccomp ENOSYS 会回落；glibc 对 `clone3/rseq/statx/
  close_range` 的 ENOSYS 回落路径要逐一验证。

### 11.5 性能预期（与验收）

| 场景 | 预期 | 说明 |
|---|---|---|
| 桌面 Direct（macOS/Linux） | 1.1–1.3× 原生 | 宿主 MMU 翻译，访存零检查 |
| iOS Compat | 计算/访存 1.5–2.5×，Node 2–3× | 6 条 TLB 检查 + 链式分支摊薄；仍远快于 iSH 解释器（3–30×） |
| iOS 优化优先级 | svc 原生桩/ spawn 成本 > 链式分支 + BL/RET > TLB 6 条 + stretch | spawn 每次都发生（agent 的 bash/rg/git） |

验收只看真实软件行为：busybox、14 个 guest 测试、gcc/make、git、npm、
python、Alpine/Debian/Ubuntu node、Claude Code（TUI/raw termios/
SIGWINCH/嵌 rg/MCP 子进程）、Codex CLI（Rust + TUI + seccomp/landlock
探测）、`bash -c` 子进程树、pty 交互。

### 11.6 工程顺序（与 §9 一致，落到最终方案）

1. **先让 ABI 主线在桌面跑通**（现有 framed 版 + Darwin mmap backing +
   Mach VM COW fork）：Alpine → node → npm → `bash -c` 子进程 →
   Claude Code / Codex TUI。
2. 线程/futex/robust/TLS + 信号队列 + rt_sigframe；pty/termios；epoll。
3. 执行层提速：TLB 检查 11→6 条 + stretch + 链式分支 + BL/RET 配对 +
   svc 原生桩；`/proc` 最小集与内存预算口径。
4. iOS 整合：Compat 主后端（有界 backing 池、JIT 区 64–256 MiB）、
   探针定预算、真机验收；Direct 保持桌面默认与 iOS 可选。
