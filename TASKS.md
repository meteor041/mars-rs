# Mars Rust 重构任务表

## 项目目标

- 以 `MARS` Java 源码为语义基线，重构为 Rust 实现。
- 提供高性能、可脚本化的命令行工具，方便 AI Agent 调用。
- 提供现代化、响应迅速、偏教学 IDE 的前端界面，供计算机组成课程学生使用。
- 支持运行、单步、断点、寄存器查看、内存查看、输出读取等核心调试能力。

## 设计原则

- 先做 `core`，再做 `cli`，最后做 `ide`。
- 兼容目标以本仓库 `MARS` 目录中的源码和数据文件为准。
- 不迁移 Swing GUI，重建前端。
- Agent 能力与 IDE 能力共用同一套后端调试接口。
- 优先保证可测试性、可观测性和兼容性，其次再追求极限性能。

## 里程碑总览

| 阶段 | 名称 | 目标结果 | 优先级 | 状态 |
| --- | --- | --- | --- | --- |
| M0 | 基线与骨架 | 建立 Rust workspace 与迁移规范 | P0 | 进行中 |
| M1 | 汇编器 | 可汇编 MARS 风格 MIPS 程序 | P0 | 进行中 |
| M2 | 执行器 | 可运行、单步、断点、读寄存器/内存 | P0 | 待开始 |
| M3 | CLI / Agent 接口 | 可供 Agent 稳定调用 | P0 | 待开始 |
| M4 | 教学 IDE | 提供现代调试界面 | P1 | 待开始 |
| M5 | 测试与兼容 | 回归测试、性能测试、课程样例 | P0 | 待开始 |

## M0 基线与工程骨架

- [x] 建立 Rust workspace。
- [ ] 设计 crate 拆分，建议至少包含：
  - `mars-core`
  - `mars-cli`
  - `mars-protocol`
  - `mars-ide` 或 `frontend`
- [x] 建立统一错误模型与诊断输出格式。
- [x] 确定配置文件加载方案，优先复用：
  - `MARS/PseudoOps.txt`
  - `MARS/Syscall.properties`
  - `MARS/Settings.properties`
  - `MARS/Config.properties`
- [x] 梳理 Java 到 Rust 的模块映射关系。
- [x] 建立“Java MARS 结果对照”的测试基线机制。
- [x] 定义最小可用命令集与调试接口。

## M1 汇编器迁移

### 1. 词法与语法

- [x] 迁移 tokenizer 行为。
- [x] 定义 token、source line、span、error 数据结构。
- [x] 支持标签、注释、寄存器、立即数、字符串、指令、directive。
- [x] 保留足够的源码位置信息，用于错误提示和 IDE 高亮。

### 2. 语义与两遍汇编

- [x] 迁移 symbol table。
- [x] 迁移 macro / include 相关行为。
- [x] 实现两遍汇编流程。
- [x] 支持 `.text`、`.data`、`.ktext`、`.kdata` 等关键段。
- [x] 支持常用数据定义 directive。
- [ ] 支持地址对齐、前向引用与重定位风格处理。

### 3. 指令与伪指令

- [ ] 建立基础指令元数据表。
- [x] 迁移 `PseudoOps.txt` 解析与展开逻辑。
- [ ] 区分 basic instruction 与 pseudo instruction。
- [x] 兼容 MARS 的分支偏移、跳转地址、立即数处理规则。

### 4. 汇编输出

- [x] 生成机器码表示。
- [x] 生成可供调试使用的 statement 映射。
- [ ] 提供文本段 / 数据段输出接口。
- [x] 提供可序列化的汇编结果结构，供 CLI 与 IDE 复用。

### 5. 问题修复与兼容收敛（M1 最后阶段）

- [ ] 以 `mipstest` 为驱动，清理剩余汇编兼容问题并收敛到稳定基线。
- [x] 建立带单文件超时与耗时记录的全量扫描脚本：
  `scripts/mipstest_scan.ps1`
- [x] 消除项目级装配中的共享头/共享标签残留问题，尤其是 `start.S` 聚合场景。
- [x] 修复 `insttest` 中 `div/divu`、延迟槽和 `BROFF/DBNOP` 相关伪指令兼容。
- [x] 修复 `branch target could not be resolved` 一类剩余跨文件/模板内跳转目标问题。
- [x] 补齐 GNU/MIPS 风格表达式解析：
  `&`, `>>`, `<<`, `|`, `*`, `=`, 64 位十六进制字面量及其组合。
- [x] 补齐 `extest/tlbtest` 中当前已命中的 directive / instruction：
  `.balign`, `.balignl`, `.global`, `break`, `cache`, `tlbp`, `tlbr`
- [x] 补齐 `fputest` 当前已命中的 FPU 算术/访存兼容与大立即数地址模板细节。
- [x] 处理文本段中内联数据（如 `.word`）的 MARS 兼容风格，而不是一律按纯数据段报错。
- [ ] 修复 `mipstest` 扫描链路中的“假超时”：
  当前已确认 `insttest/start.S` 与 `extest/n1_syscall_ex.S` 前台可秒级完成，但在子进程扫描路径下会被误报 timeout。
- [ ] 明确并实现 `intrtest` 的跨语言/外部符号兼容策略：
  `main`
  `_stack_pointer`
- [ ] 用修正后的扫描链路重新生成全量 `mipstest` 统计，替换已经过时的 timebox 报告。
- [ ] 补一份仓库级 `README.md`，记录 M1 阶段工作、当前状态和程序使用方式。
- [ ] 将 M1 的完成标准明确为：
  `mipstest` 全量扫描无超时，且汇编阶段的剩余诊断收敛到可解释、可跟踪、可逐项消灭的清单。

## M2 执行器与调试内核

### 1. 硬件状态模型

- [x] 实现通用寄存器、`pc`、`hi`、`lo`。
- [x] 实现基础内存模型。
- [x] 支持 text/data/stack/kernel 基本分段。
- [x] 支持基础 mmio 分段与 keyboard/display 寄存器语义。
- [ ] 补齐更完整的 MMIO 设备与中断语义。
- [x] 明确并实现 little-endian、对齐检查与非法地址访问错误。
- [x] 实现基础异常 / CP0 / `eret` 运行时模型。
- [ ] 补齐更完整的 MARS 风格异常 / CP0 / 外部中断语义。

### 2. 指令执行

- [x] 迁移一批核心整数/逻辑/比较/移位指令。
- [x] 迁移基础 load/store 指令。
- [x] 迁移基础 branch/jump 指令。
- [x] 迁移乘除法与 `hi/lo` 相关基础指令。
- [x] 处理延迟分支配置。
- [ ] 补齐剩余未覆盖的执行指令子集（如更多 FPU / trap / exception 相关指令）。
- [ ] 明确 self-modifying code 的支持方式。

### 3. syscall

- [x] 基于 `Syscall.properties` 构建 syscall 注册表。
 - [x] 优先实现课程常用 syscall：
  - [x] `print_int`
  - [x] `print_string`
  - [x] `read_int`
  - [x] `read_string`
  - [x] `sbrk`
  - [x] `exit`
  - [x] `exit2`
- [ ] 区分 CLI/Agent 模式与 IDE 模式下的 I/O 行为。
- [ ] 对图形弹窗、MIDI 等非核心 syscall 做兼容策略说明。

### 4. 调试能力

- [x] 支持 `run`。
- [x] 支持 `continue`。
- [x] 支持 `step`。
- [x] 支持 `pause`。
- [x] 支持 `stop`。
- [x] 支持启动时加载地址断点并返回命中结果。
- [x] 支持会话内动态设置、清除断点。
- [x] 支持读取寄存器快照。
- [x] 支持读取指定地址范围内存。
- [x] 支持输出缓冲区读取。
- [ ] 预留回退执行能力接口，是否实现放到后续评估。

## M3 CLI 与 Agent 调用接口

### 1. 一次性命令

- [x] `assemble <file>`
- [x] `run <file>`
- [x] `dump-regs <file>`
- [x] `dump-mem <file>`
- [x] `test <file>`
- [x] 支持 `--json` 输出，方便 Agent 消费。

### 2. 会话式调试接口

- [x] `start`：启动一次调试会话。
- [x] `set-breakpoints`
- [x] `continue`
- [x] `step`
- [x] `read-registers`
- [x] `read-memory`
- [x] `stdin` 写入
- [x] `stdout/stderr` 读取
- [x] `stop`

### 3. 输出规范

- [ ] 定义稳定的 JSON schema。
- [ ] 错误输出包含错误类型、位置信息、消息。
- [x] 断点命中输出包含文件、行号、PC、寄存器摘要。
- [x] 运行 / 停止响应包含结构化 stop metadata（steps / breakpoint / exception / message）。
- [x] 保证命令行行为可脚本化、无 GUI 依赖。

## M4 教学 IDE

### 1. 基础框架

- [x] 确定 M4-alpha 技术栈：原生 Rust `eframe/egui`。
- [x] 确定 M4-alpha 桌面壳方案：原生 Rust desktop shell（后续是否切到 Tauri 再评估）。
- [x] 接入统一后端调试接口。

### 2. 编辑器能力

- [x] 搜索
- [x] 语法高亮
- [x] 错误标注
- [x] 行号与 gutter
- [x] 点击设置断点
- [x] 指令/寄存器文档提示

### 3. 调试界面

- [x] 运行 / 暂停 / 单步 / 继续
- [x] 寄存器面板
- [x] 内存面板
- [x] 控制台 I/O 面板
- [x] 代码当前位置高亮
- [x] 断点列表
- [x] 标签 / 符号查看

### 4. 教学增强

- [ ] 常见错误解释
- [x] 示例程序入口
- [ ] syscall 与指令文档侧栏
- [ ] 面向课程的测试运行器
- [x] 为 Agent / 调试验证保留原始请求响应与状态可视化面板。

## M5 测试、兼容与性能

### 1. 兼容测试

- [ ] 收集真实 `.asm` 样例。
- [ ] 建立 Java MARS 与 Rust 版输出对照测试。
- [ ] 建立汇编错误对照测试。
- [ ] 建立 syscall 行为对照测试。

### 2. 调试测试

- [ ] 断点命中测试
- [ ] 单步测试
- [ ] 寄存器读取测试
- [ ] 内存读取测试
- [ ] 输入输出测试

### 3. 性能与稳定性

- [ ] 基准测试：汇编速度
- [ ] 基准测试：执行速度
- [ ] 长时间运行稳定性测试
- [ ] 大输出/大内存程序压力测试

## 关键参考源

- 语义基线：`MARS/`
- 结构参考：`rars/`
- 现代 MIPS IDE 参考：`saturn/`
- 教学交互参考：`asm-editor/`
- Rust workspace / CLI 参考：`rvemu/`

## 当前建议的第一批落地任务

- [x] 建立 Rust workspace 骨架。
- [x] 写出 Java 模块到 Rust 模块的映射文档。
- [x] 先实现配置加载与基础数据结构。
- [x] 先打通 `assemble` 最小闭环。
- [x] 打通 `run + breakpoint + read-registers` 最小闭环。
- [x] 继续打通 `step + continue + read-memory + stop` 最小闭环。
- [x] 继续打通 `set-breakpoints + stdin + read_* syscall` 最小闭环。
- [x] 继续打通 `pause + richer stop-reason/source-location` 最小闭环。
- [ ] 继续打通 `mmio + exception/CP0` 最小闭环。

## 备注

- 当前“非标准行为”尚未收集，后续通过真实课程样例逐步收敛。
- 当前测试程序尚未提供，后续需要补充到回归测试目录。
- 本任务表以“可执行、可迭代”为目标，后续可以按阶段继续细化。
- 当前 `PseudoOps.txt` 已接入常用模板子集，并已覆盖常见分支/比较伪指令与 `label+imm` 地址模板；后续仍需继续补齐更多占位符与伪指令覆盖范围。
- 当前 `.include`、`.eqv` 与带参数 `.macro/.end_macro` 已接入预处理链，后续仍需继续补齐更完整的宏兼容细节。
- 当前已确认的样例状态：
  `insttest/start.S = 0 diagnostics`
  `fputest/start.S = 0 diagnostics`
  `tlbtest/start.S = 0 diagnostics`
  `intrtest/start.S = 2 diagnostics`
- 当前真正剩余的主问题已经收敛成 2 类：
  1. `mipstest` 全量扫描的假超时与统计链路不可信
  2. `intrtest` 依赖外部符号 / 跨语言入口（`main`, `_stack_pointer`）的兼容还没做
- 当前 M1 的剩余问题分析与超时版全量统计见：
  `docs/M1_ISSUES.md`
  `reports/mipstest-timebox-summary.json`
