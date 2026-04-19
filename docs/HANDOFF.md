# Handoff

## 当前状态

项目当前处于 `M1` 后期，`M0` 基本完成。

已经实现：

- Rust workspace 与基础 crate 拆分
- `mars-cli` / `mars-core` / `mars-protocol`
- `PseudoOps.txt` 驱动的常用伪指令展开
- 两遍汇编骨架
- 文本/数据段基础支持
- `#include` / `#define` 轻量预处理
- `.include` / `.eqv`
- 带参数 `.macro/.end_macro`
- 裸寄存器名
- `1f/1b` 数字局部标签
- `LEAF/END`
- `start.S/main` 入口的项目级装配
- 共享测试头参与项目装配时的成员级 `inst_error` 跳板
- 一批高频基础指令编码

当前 `cargo test -p mars-core --lib` 为 `38/38` 通过。

## 参考资源位置

当前参考实现不在仓库根目录，而在：

- [reference/MARS](/D:/Documents/code/mars_rust/reference/MARS)

CLI 资源发现已经支持：

- `./MARS`
- `./reference/MARS`

因此在仓库根目录直接运行 `mars-cli doctor --json` 应该能找到参考资源。

## 关键文件

- 任务表：[TASKS.md](/D:/Documents/code/mars_rust/TASKS.md)
- Java/Rust 模块映射：[MODULE_MAPPING.md](/D:/Documents/code/mars_rust/docs/MODULE_MAPPING.md)
- 当前交接文档：[HANDOFF.md](/D:/Documents/code/mars_rust/docs/HANDOFF.md)

核心实现：

- 资源发现：[resources.rs](/D:/Documents/code/mars_rust/crates/mars-core/src/resources.rs)
- 源码模型：[source.rs](/D:/Documents/code/mars_rust/crates/mars-core/src/source.rs)
- token 模型：[token.rs](/D:/Documents/code/mars_rust/crates/mars-core/src/token.rs)
- tokenizer / 预处理：[tokenizer.rs](/D:/Documents/code/mars_rust/crates/mars-core/src/tokenizer.rs)
- 汇编器：[assembler.rs](/D:/Documents/code/mars_rust/crates/mars-core/src/assembler.rs)
- 协议输出：[lib.rs](/D:/Documents/code/mars_rust/crates/mars-protocol/src/lib.rs)
- CLI：[main.rs](/D:/Documents/code/mars_rust/crates/mars-cli/src/main.rs)

## 当前已支持的重要能力

### 预处理

- `#include`
- `#define`
- 函数宏
- `##` token paste
- `NAME(...)` 和 `NAME (...)`
- `.include`
- `.eqv`
- `.macro/.end_macro`
- 递归 include / 递归宏检测

### 语法兼容

- 裸寄存器名，例如 `s0`, `ra`, `zero`
- 局部数字标签，例如 `1:`, `1f`, `1b`
- `LEAF(name)` / `END(name)`
- `start.S` / `main.S` 的同目录项目级装配
- 成员文件之间的局部数字标签隔离

### 已实现的高频基础指令

- 整数/逻辑：
  `add`, `addu`, `addi`, `addiu`, `sub`, `subu`, `and`, `andi`, `or`, `ori`, `xor`, `xori`, `nor`
- 比较：
  `slt`, `sltu`, `slti`, `sltiu`
- 移位：
  `sll`, `sllv`, `srl`, `srlv`, `sra`, `srav`, `rotr`, `rotrv`
- 分支跳转：
  `beq`, `bne`, `blez`, `bgtz`, `bgez`, `bltz`, `bgezal`, `bltzal`, `j`, `jal`, `jr`, `jalr`
- HI/LO：
  `mfhi`, `mflo`, `mthi`, `mtlo`, `mult`, `multu`, `div`, `divu`, `madd`, `maddu`, `msub`, `msubu`
- CP0 / FPU move：
  `mfc0`, `mtc0`, `mfc1`, `mtc1`
- 内存：
  `lw`, `sw`, `lb`, `lbu`, `lh`, `lhu`, `sb`, `sh`, `ll`, `sc`
- 其他：
  `lui`, `pref`, `clz`, `clo`, `seb`, `seh`, `wsbh`, `ext`, `ins`, `syscall`, `nop`

### 伪指令 / 模板支持

已接入 `PseudoOps.txt`，当前已经覆盖常见：

- `move`, `not`
- `b`, `beqz`, `bnez`
- `bge`, `blt`
- `seq`
- `li`, `la`
- `lw/sw/lb/lhu/...` 的 `label`, `label(base)`, `label+imm`, `label+imm(base)` 常见模板

## 当前未完成的 M1 项

### 仍未补齐

- 更完整的 `PseudoOps.txt` 占位符与模板族
- 更多基础/扩展指令覆盖
- 更完整的 macro 兼容细节
- 文本段 / 数据段导出接口仍可继续完善
- 地址对齐、前向引用、重定位风格处理仍未完全做完
- 某些 GNU 风格预处理边角还未覆盖
- `mipstest` 剩余问题清零与性能收敛

### M2 尚未开始

还没有：

- `run`
- `step`
- `continue`
- 寄存器/内存运行时状态
- syscall 运行时
- 断点会话

## 示例文件

仓库根目录下可直接用来验证当前功能的示例：

- [examples/minimal.asm](/D:/Documents/code/mars_rust/examples/minimal.asm)
- [examples/pseudo.asm](/D:/Documents/code/mars_rust/examples/pseudo.asm)
- [examples/branch_memory.asm](/D:/Documents/code/mars_rust/examples/branch_memory.asm)
- [examples/label_plus.asm](/D:/Documents/code/mars_rust/examples/label_plus.asm)
- [examples/include_main.asm](/D:/Documents/code/mars_rust/examples/include_main.asm)
- [examples/include_child.asm](/D:/Documents/code/mars_rust/examples/include_child.asm)
- [examples/eqv.asm](/D:/Documents/code/mars_rust/examples/eqv.asm)
- [examples/macro.asm](/D:/Documents/code/mars_rust/examples/macro.asm)

临时调试样例：

- [examples/tmp_local_numeric.asm](/D:/Documents/code/mars_rust/examples/tmp_local_numeric.asm)
- [examples/tmp_leaf_end.asm](/D:/Documents/code/mars_rust/examples/tmp_leaf_end.asm)

## 测试命令

先设置本地 Rust 环境：

```powershell
$toolchain='D:\Documents\code\mars_rust\.rustup-home\toolchains\stable-x86_64-pc-windows-msvc'
$env:RUSTUP_HOME='D:\Documents\code\mars_rust\.rustup-home'
$env:CARGO_HOME='D:\Documents\code\mars_rust\.cargo-home'
$env:RUSTC=\"$toolchain\bin\rustc.exe\"
$env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER=\"$toolchain\lib\rustlib\x86_64-pc-windows-msvc\bin\rust-lld.exe\"
```

常用命令：

```powershell
& \"$toolchain\bin\cargo.exe\" test -p mars-core --lib
& \"$toolchain\bin\cargo.exe\" check --workspace
& \"$toolchain\bin\cargo.exe\" build -p mars-cli
& \"$toolchain\bin\cargo.exe\" build -p mars-cli --target-dir D:\Documents\code\mars_rust\target-scan
```

CLI 验证：

```powershell
& 'D:\Documents\code\mars_rust\target\debug\mars-cli.exe' doctor --json
& 'D:\Documents\code\mars_rust\target\debug\mars-cli.exe' assemble 'D:\Documents\code\mars_rust\examples\macro.asm' --json
& 'D:\Documents\code\mars_rust\target-scan\debug\mars-cli.exe' --json assemble 'D:\Documents\code\mars_rust\examples\mipstest\insttest\src\start.S'
```

## 最新统计

旧版全量 `mipstest` 统计见：

- [reports/mipstest-summary.json](/D:/Documents/code/mars_rust/reports/mipstest-summary.json)
- [reports/mipstest-failed-files.json](/D:/Documents/code/mars_rust/reports/mipstest-failed-files.json)

带单文件超时与耗时记录的新扫描见：

- [reports/mipstest-timebox-summary.json](/D:/Documents/code/mars_rust/reports/mipstest-timebox-summary.json)
- [reports/mipstest-timebox-details.json](/D:/Documents/code/mars_rust/reports/mipstest-timebox-details.json)
- 扫描脚本：[scripts/mipstest_scan.ps1](/D:/Documents/code/mars_rust/scripts/mipstest_scan.ps1)

最近一次 `30s/文件` 扫描结果：

- 总计：`83 ok / 63 diagnostics / 1 timeout`
- 覆盖：`147` 个文件
- 唯一超时文件：`examples/mipstest/insttest/src/start.S`

按套件：

- `insttest`：`71 ok / 10 diagnostics / 1 timeout`
- `extest`：`4 ok / 28 diagnostics`
- `fputest`：`3 ok / 18 diagnostics`
- `tlbtest`：`5 ok / 6 diagnostics`
- `intrtest`：`0 ok / 1 diagnostics`

单独放宽时间后：

- `insttest/start.S` 不是卡死，而是约 `219819 ms` 才完成
- 完成后仍有 `343` 条诊断：
  `342` 条 `branch target could not be resolved`
  `1` 条 `label "inst_error" already defined`

## 为什么还没过

当前剩余问题已经比较集中，不再是“到处都没实现”，而是 5 类明确缺口：

1. 项目级装配的大翻译单元性能问题
   `insttest/start.S` 会聚合整个套件，宏展开、两遍扫描和符号解析成本很高，所以 30 秒扫描会超时。
2. 跨文件测试头与测试桩的残余符号问题
   项目装配已经解决了大部分 `jal n*_test`，但 `start.S` 聚合场景仍有一条 `inst_error` 重定义，说明入口文件自身和共享头仍有一层去重/私有化细节没收完。
3. 仍有一批跨模板/跨文件分支目标未解出
   主要集中在 `insttest` 的 `n44_div.S`、`n45_divu.S`、`n52_bgez_ds.S` 到 `n58_jalr_ds.S`、`n77_syscall.S` 以及 `start.S` 聚合场景。
4. GNU/MIPS 风格表达式尚未补齐
   `fputest` / `tlbtest` 里大量使用 `&`、`>>`、`<<`、`|`、`*` 和 64 位十六进制字面量；当前 tokenizer/表达式求值链还不能吃下这些形式。
5. 仍缺少一批扩展指令与 directive
   已明确命中的包括：
   `break`
   `cache`
   `tlbp`
   `tlbr`
   `.balign`
   `.balignl`
   `.global`
   以及一组 FPU 算术指令与更复杂的 `li`/地址模板兼容。

更细的归因与修复建议见：

- [docs/M1_ISSUES.md](/D:/Documents/code/mars_rust/docs/M1_ISSUES.md)

## 当前最高优先级缺口

如果继续推进，建议按下面顺序收尾 M1：

1. `M1` 最后阶段：
   清理 `mipstest` 剩余问题，先消除 `start.S` 超时和共享头残余符号问题
2. `branch target` 最后一层兼容：
   优先处理 `insttest` 剩余 10 个失败文件
3. GNU/MIPS 表达式求值：
   `&`, `>>`, `<<`, `|`, `*`, 64 位十六进制字面量
4. 缺失指令 / directive：
   `break`, `cache`, `tlbp`, `tlbr`, `.balign`, `.balignl`, `.global`
5. FPU 汇编兼容：
   先补 `fputest` 命中的算术指令和大立即数地址模板

## 已知小坑

- 跑大批量统计时，`mars-cli.exe` 可能被长时间占用，重新 build 前先清理：

```powershell
Get-Process | Where-Object { $_.ProcessName -eq 'mars-cli' } | Stop-Process -Force
```

- 全量 `mipstest` 扫描时间较长，优先按套件或单文件抽样。
- 现在推荐直接用带单文件超时的扫描脚本，而不是手写长循环：

```powershell
powershell -ExecutionPolicy Bypass -File 'D:\Documents\code\mars_rust\scripts\mipstest_scan.ps1'
```

- 不要依赖旧窗口上下文，直接从这份文档和 `TASKS.md` 接着做。
