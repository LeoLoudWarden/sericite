# 从 0.23.1 迁移

当前实现保留 Sericite 的嵌套隔离和因果治理方向，但不是对 0.23.1 的逐字段兼容替换。迁移前应同时检查脚本语义、配额和 Python 宿主接口。

## 脚本语义差异

| 主题 | 当前行为 | 迁移影响 |
|---|---|---|
| 十进制转换 | 使用 Sericite 自有算法，不读取 CPython 阈值 | 不再出现 `sys.set_int_max_str_digits()` 建议；6000 位整数由 `max_integer_bits` 等语言配额约束 |
| 十进制输入语法 | 只接受十进制数字、符号和两端空白 | `int('1_000')` 等宿主额外形式改为 `conversion_error` |
| 编译资源错误 | 独立 `compile_resource_exhausted` | 可以区分局部编译预算与运行账户耗尽 |
| Unicode 字符串 | 只含合法标量，固定 Unicode 16.0.0 XID，不做 NFKC 归一化 | 代理和越界转义提前拒绝；原来折叠的名字可能成为不同绑定 |
| NaN dict 键 | 直接 `type_error` | 不再模拟宿主基于对象身份的命中特例 |
| 共享引用渲染 | 只有祖先链循环使用占位符 | 无环共享引用在各位置完整展开，不再一律显示 `[...]` |
| 非整数浮点幂 | 使用自有确定算法 | 不承诺与 CPython libm 的末位一致 |

完整决定及真实测试见[语义差异](../spec/differences.zh-CN.md)。

## 配额迁移

旧 `SericiteLimits` 字段不能逐项复制。主要对应关系：

| 旧概念 | 当前配置 |
|---|---|
| `max_instructions` | `max_work`，抽象 work，不再兼作指令数 |
| `max_total_bytes` | `max_live_heap_bytes` 与 `max_allocation_bytes` 两个维度 |
| `max_int_bits` | `max_integer_bits` |
| `max_string_bytes` | `max_text_codepoints`，且字符串必须是合法 Unicode 标量 |
| `max_list_size` | `max_sequence_length` |
| `max_dict_size` | `max_mapping_entries` |
| `max_output_bytes` | `max_output_octets` |
| `max_descendant_vms` | `max_live_descendants` |
| `max_vm_depth` | `max_nesting_depth` |
| `max_fs_*` | `max_workspace_*` |

Python 宿主使用 `None` 表示相应累计字段本层不设上限；脚本子 VM 选项使用 `-1`。存活堆可以在回收后下降，累计分配不会退款。字段默认值也已变化，必须按[新配额表](manual/host-python/reference/01-engine-and-limits.zh-CN.md)重新评估。

## Python API 迁移

当前 Python 包不是旧 `SericiteEngine` 的逐方法兼容层：

- 一个引擎只创建一个 root；另一段独立 root 使用另一个引擎。
- root 文件通过 `create_root(files=...)` 预置；没有旧版宿主 VFS 句柄 API。
- 宿主 `VMHandle` 提供运行、输入、stdout、快照、单步、断点和销毁，不照搬旧接口签名。
- addon 继续使用纯数据双向深拷贝，但 ABI 和 HostCall 是新的版本化协议。
- 观察只接收注册后事实，没有历史回放；GC tombstone 队列有界，溢出会故障关闭观察会话。
- 宿主 output/input 回调和 CLI 当前未提供，不能以旧 CLI 项目直接替换执行。

先阅读[快速开始](manual/host-python/guides/01-quick-start.zh-CN.md)，再按[引擎、VM、addon 和观察参考](manual/host-python/README.zh-CN.md)调整调用。不要直接运行旧项目来推断兼容行为。

## 验证迁移

1. 为新配额显式设置值，不沿用旧默认值的含义。
2. 检查整数输入、Unicode 名字、NaN 键和渲染快照的 golden tests。
3. 按当前公开手册改写宿主调用，删除对旧内部 `_contexts`、opcode、近似内存系数和 Python traceback 的依赖。
4. 在目标 Python 版本上安装 wheel 并执行自己的语义与宿主测试；需要比较旧行为时，可使用 `conformance/differential_fuzz.py --reference /path/to/old-checkout` 做可选差分。

当前版本为 `0.24.0a0`，API 和 ABI 仍按 Pre-Alpha 评估，不承诺稳定兼容。
