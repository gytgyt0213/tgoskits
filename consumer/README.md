# 交付项 C 的双后端接口检查

这里用一个独立的 Cargo 包验证公开接口。使用同一个 `step` 和 `RunSession`，输入 ax-cpu 的 `SvmExitInfo` 或 `VmxExitInfo`。SVM 和 VMX 各自解释退出原因。这里用手工构造的退出记录，CPU 固定和硬件加载都用测试替身，不执行 VMRUN 或 VM entry。

## 运行方法

[交付项 C 的临时分支](https://github.com/gytgyt0213/tgoskits/tree/handoff/axvm-c-3543) 已包含 B（`db842a71`）和 C，无需再应用补丁。请在该分支的仓库根目录执行下面的命令。检查脚本会在临时目录里创建独立的测试包，结束时清理。工具链和依赖缓存沿用仓库开发环境，目标需要包含 `x86_64-unknown-none`。如果本机还没缓存依赖，可在独立的副本里去掉脚本的 `--offline` 后运行。

```bash
bash consumer/check.sh
```

通过时应看到 4 项测试成功，三项补充检查均有 OK 标记。两次 E0277 是故意写错的代码产生的预期错误。脚本同时检查退出码和错误内容。

- 模拟 SVM 的 HLT 和未知退出码，未知值原样交还架构层。
- 模拟 VMX 的 HLT 和进入失败，进入失败不能当成普通停机。
- 用第二个线程争用同一 vCPU 和同一 CPU，验证独占和正常交接。
- 两个线程同步竞争 1024 轮，每轮都只有一个运行者。
- 验证编译器拒绝跨线程移动会话，拒绝用裸地址充当映射授权。

SVM 对接还请在你的工作区验证真实的固定 CPU、VMCB 绑定与卸载调用点，补充编译命令、提交号和结果。AMD 硬件回归单列，不把这里的测试算作实机结果。

最后，脚本单独把 `svm_only.rs` 编译成面向 `x86_64-unknown-none` 的库。这里直接对接仓库中的 `ax_cpu::virtualization::Vcpu<M>` 及其 `bind`、`run`、`unbind`。它只编译，不执行特权指令。调用方需要在外层持有固定 CPU 和中断守卫，并保证当前控制页、映射、失效操作和失败停机路径满足 ax-cpu 的条件。

[#3541 的原调用点](https://github.com/samyunwei/tgoskits/blob/0377bcb5f1d2046651bec095a772e879f9f4bba4/os/StarryOS/kernel/src/pseudofs/dev/kvm/vcpu.rs#L1261-L1303) 使用带 ASID 和 TLB 优化的接口。示例沿用 dev 的基础入口，未接入这些优化，也没有编译对方的完整分支。
