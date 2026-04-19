# M1 Remaining Issues

## 目的

这份文档只回答两件事：

1. 为什么 `mipstest` 现在还没有全部通过。
2. M1 的最后阶段应该具体修什么、按什么顺序修。

相关输入：

- 超时版全量扫描汇总：
  [reports/mipstest-timebox-summary.json](/D:/Documents/code/mars_rust/reports/mipstest-timebox-summary.json)
- 单文件明细：
  [reports/mipstest-timebox-details.json](/D:/Documents/code/mars_rust/reports/mipstest-timebox-details.json)
- 扫描脚本：
  [scripts/mipstest_scan.ps1](/D:/Documents/code/mars_rust/scripts/mipstest_scan.ps1)

## 当前结论

`mipstest` 已经不是“基础能力大面积缺失”的阶段，而是进入了 M1 的收尾阶段：

- `147` 个文件里：
  `83` 个无诊断
  `63` 个有诊断
  `1` 个超时
- 套件结果：
  `insttest = 71 ok / 10 diagnostics / 1 timeout`
  `extest = 4 ok / 28 diagnostics`
  `fputest = 3 ok / 18 diagnostics`
  `tlbtest = 5 ok / 6 diagnostics`
  `intrtest = 0 ok / 1 diagnostics`

唯一超时文件：

- `examples/mipstest/insttest/src/start.S`

单独放宽时间后，它不是卡死，而是非常慢：

- 约 `219819 ms`
- 完成后有 `343` 条诊断
- 其中：
  `342` 条 `branch target could not be resolved`
  `1` 条 `label "inst_error" already defined`

## 为什么还失败

### 1. 项目级装配已经接通，但大翻译单元性能还没收尾

`start.S` 聚合整个测试套件时，会把大量同目录成员文件一起送进预处理和两遍汇编流程。

当前问题不是死循环，而是：

- 宏展开量很大
- 共享测试头很多
- 聚合后的符号表和分支目标解析成本偏高
- 整体呈现出明显的“大文件装配过慢”

这就是为什么：

- 单文件大多在几百毫秒到几秒内完成
- `insttest/start.S` 会在 `30s` 超时
- 放宽时间后依然要跑到 `~220s`

### 2. 跨文件测试头还存在一层残余符号冲突

已经做过两层修复：

- `start.S/main.S` 的项目级装配
- 成员文件的局部 `inst_error` 跳板

但 `start.S` 聚合结果里仍然残留一条：

- `label "inst_error" already defined`

这说明：

- 入口文件自身
- 共享测试头
- 成员文件注入逻辑

这三者之间还有一层去重/私有化没有完全对齐。

### 3. 剩余失败已经集中成“跨模板分支目标”问题

`insttest` 的失败主要集中在：

- `n44_div.S`
- `n45_divu.S`
- `n52_bgez_ds.S`
- `n53_bgtz_ds.S`
- `n54_blez_ds.S`
- `n55_bltz_ds.S`
- `n56_bltzal_ds.S`
- `n57_bgezal_ds.S`
- `n58_jalr_ds.S`
- `n77_syscall.S`
- `start.S` 聚合场景

这些文件的共同特征是：

- 大量依赖共享测试宏
- 宏里有多层本地标签 / 前后向跳转
- 一部分分支目标不是简单的“同文件普通 label”

所以当前剩下的 `branch target could not be resolved`，更像是：

- 项目级装配后的标签可见性细节
- 宏展开后目标标签重写不完整
- 共享头私有标签与成员正文目标之间的映射残缺

而不是基础 `beq/bne/j/jal` 编码本身有问题。

### 4. `fputest` 的核心问题是 GNU 风格表达式和 64 位字面量

`fputest/start.S` 最慢，但不是超时；它的诊断高度集中：

- `instruction li is not implemented yet`
- `Invalid language element: &`
- `Invalid language element: >>`
- 大量 `0x43...` / `0xc3...` 这类 64 位十六进制字面量
- `memory operand must look like rt, offset(base)`

这说明 `fputest` 主要不是“缺一条两条指令”，而是汇编前端还不能完整吞下：

- 按位表达式
- 右移/左移表达式
- 64 位常量拆分
- 由表达式构造出来的 `li`/地址参数

在这个前提下，`add.s/add.d/sub.s/...` 等 FPU 指令缺失只是一部分问题；真正的前置缺口是表达式求值和宽常量兼容。

### 5. `extest` 与 `tlbtest` 剩余的是少量但明确的缺口

`extest/start.S` 的主错误已经很集中：

- `branch target could not be resolved`
- `instruction break is not implemented yet`
- `numeric data directive used outside data segment`
- `.balign`
- `.balignl`
- `cache`

`tlbtest` 则主要集中在：

- `.global`
- `tlbp`
- `tlbr`
- `<<`, `|`, `*` 一类表达式

这类问题都属于：

- 目标明确
- 可逐条补齐
- 很适合放进 M1 最后阶段清零

## M1 最后阶段应该怎么修

建议把 M1 的最后阶段固定成“问题修复与兼容收敛”，按下面顺序做：

1. 先解性能和装配规模问题
   目标：
   `insttest/start.S` 不再在 `30s` timebox 下超时

2. 再解项目级装配残余符号问题
   目标：
   去掉 `label "inst_error" already defined`

3. 再集中清 `insttest` 剩余 10 个文件
   目标：
   清掉 `branch target could not be resolved`

4. 再补 GNU/MIPS 表达式求值
   目标：
   支持 `&`, `>>`, `<<`, `|`, `*`, `=`, 64 位十六进制字面量

5. 再补 `extest/tlbtest` 的指令与 directive
   目标：
   `break`, `cache`, `tlbp`, `tlbr`, `.balign`, `.balignl`, `.global`

6. 最后补 `fputest` 的 FPU 算术和宽常量地址模板
   目标：
   在表达式链路打通后，再处理 FPU 指令本身

## 建议的 M1 结束标准

建议不要再用“感觉差不多了”作为 M1 结束标准，而是明确成：

1. `scripts/mipstest_scan.ps1` 全量跑完时无超时文件。
2. `start.S` 聚合场景不再出现共享头残余符号冲突。
3. `mipstest` 中剩余诊断都能归入一份有限、稳定、逐项可清零的清单。
4. 汇编前端已覆盖课程测试中常见的 GNU/MIPS 表达式与指令子集。

做到这一步，再把 M1 视为真正收尾完成，会更稳。
