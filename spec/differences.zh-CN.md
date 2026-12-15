# 已接受语义差异

本文是 3.33.1 冻结的差异决策清单，服务需要判断“新旧行为不同是缺陷还是设计”的实现者与评审者。完整的数值、文本和资源规则仍由[语义基线](semantics.zh-CN.md)与[资源契约](resources.zh-CN.md)权威展开；本文只记录差异、接受决定和可执行证据。

基线仍为 Sericite 0.23.1。下列差异均已接受，不再视为“新引擎尚未对齐 Python”的待办。这里的冻结属于当前 0.x 契约：以后仍可修改，但必须先有明确的设计决定，再同步修改本清单、规则正文和测试；不得因宿主库升级或某次差分失败而静默漂移。

## 脚本语义差异

| 编号 | 主题 | 状态 | 主要证据 |
|---|---|---|---|
| D01 | 十进制转换独立于宿主阈值 | 已接受 | `test_large_decimal_values_ignore_cpython_conversion_limits` |
| D02 | 十进制输入采用封闭语法 | 已接受 | `test_decimal_conversion_has_a_closed_grammar` |
| D03 | 编译资源错误独立分类 | 已接受 | `test_compile_and_runtime_resource_errors_are_distinct` |
| D04 | 合法 Unicode 标量与封闭转义集合 | 已接受 | `test_unicode_scalars_and_the_closed_escape_set_are_enforced` |
| D05 | 固定 XID 表且名字不做 NFKC 归一化 | 已接受 | `test_identifier_spelling_is_not_nfkc_normalized` |
| D06 | NaN 不能作为 dict 键 | 已接受 | `test_nan_dict_keys_are_rejected` |
| D07 | 渲染只压缩祖先链循环 | 已接受 | `test_shared_values_expand_and_only_cycles_use_placeholders` |
| D08 | 非整数浮点幂使用自有确定算法 | 已接受 | `test_noninteger_float_power_uses_frozen_numeric_semantics` |

上述测试方法均位于 [`tests/python/test_semantic_differences.py`](../tests/python/test_semantic_differences.py)，通过 Python `wasmtime` 执行真实 WASM。

### D01：十进制转换独立于宿主阈值

**旧行为。** 0.23.1 把字面量和运行期十进制转换交给 CPython。6000 位十进制字面量可能在编译期产生 `syntax_error`，消息包含 4300 位阈值和 `sys.set_int_max_str_digits()` 建议；运行期转换也受宿主配置影响。

**接受的新行为。** 字面量和 `int(str)` 使用 Sericite 自有算法。值域只受当前有效 `max_integer_bits` 等 Sericite 限制约束，不读取宿主阈值，不暴露宿主配置建议。6000 位整数在允许 20000 位值域时可以编译、转换和渲染。

规则见[语义基线—整数](semantics.zh-CN.md#整数)。

### D02：十进制输入采用封闭语法

**旧行为。** CPython 接受一些手册没有承诺的额外形式，例如 `int('1_000')` 返回 1000。

**接受的新行为。** `int(str)` 只接受规范定义的十进制、可选符号和两端空白；下划线等额外形式报 `conversion_error`。参考实现碰巧接受的 Python 输入语法不自动进入 Sericite。

规则见[语义基线—整数](semantics.zh-CN.md#整数)。

### D03：编译资源错误独立分类

**旧行为。** 编译工作没有独立预算和专用错误类别，编译失败主要依赖宿主解析异常；运行资源错误与编译限制不能按同一因果模型区分。

**接受的新行为。** 每次编译有独立 CompileSession。局部编译预算耗尽使用 `compile_resource_exhausted`；调用方或祖先运行账户耗尽使用 `resource_exhausted`。两者可以分别测试和处理，错误文本由 Sericite 构造。

规则见[语义基线—错误](semantics.zh-CN.md#重定义错误是语言数据)与[资源契约—编译配额](resources.zh-CN.md#编译配额)。

### D04：合法 Unicode 标量与封闭转义集合

**旧行为。** 参考实现可以先在字符串中保存孤立代理，到 UTF-8 输出时才失败；CPython 还支持命名字符转义，并可能保留带警告的未知转义。

**接受的新行为。** 字符串由合法 Unicode 标量组成。孤立代理和超过 `U+10FFFF` 的转义在编译期报 `syntax_error`；未列入封闭集合的转义同样拒绝。整数 `c` 格式化不能把代理或越界值转成文本，报 `conversion_error`。命名字符转义与未知转义不因 CPython 支持而被继承。

规则见[语义基线—Unicode 与字符串](semantics.zh-CN.md#unicode-与字符串)。Rust 的非法字面量和 `c` 值域边界另由 `strings::invalid_literals_are_syntax_errors_without_leaks`、`character_format_rejects_surrogates_and_out_of_range_values` 覆盖。

### D05：固定 XID 表且名字不做 NFKC 归一化

**旧行为。** 标识符规则随 CPython 的 Unicode 表变化，CPython AST 还会对名字做 NFKC 归一化。因此预组合的 `á` 与分解形式的 `a` + 组合重音可能被折叠为同一个绑定。

**接受的新行为。** 标识符使用构件固定的 Unicode 16.0.0 XID_Start/XID_Continue 规则，并允许下划线起始；名字按原始码点拼写比较，不做隐式归一化。上述两种拼写可以同时存在并保存不同值。

规则见[语义基线—Unicode 与字符串](semantics.zh-CN.md#unicode-与字符串)。固定表生成与范围样本另由 `scripts/generate_unicode_identifiers.py` 和 `unicode_identifiers` 测试覆盖。

### D06：NaN 不能作为 dict 键

**旧行为。** 参考实现允许 NaN 作为 float 键，并保留 Python 容器基于对象身份的命中特例。

**接受的新行为。** NaN 作为 dict 键时直接报 `type_error`，消息为 `NaN dict keys are not allowed`。这不改变 NaN 的普通比较和容器深比较：`NaN != NaN` 仍成立。是否允许其他 float 键不受本条影响。

规则见[语义基线—哈希、顺序与键](semantics.zh-CN.md#哈希顺序与键)。

### D07：渲染只压缩祖先链循环

**旧行为。** 参考实现在整次渲染中保留已访问对象。同一个无环列表第二次出现在兄弟元素或另一次 `print` 参数中时，也可能显示为 `[...]`。

**接受的新行为。** 渲染只跟踪当前祖先链。真正的循环使用占位符；无环共享引用在每个位置独立展开。例如同一 `[1, 2]` 作为两个参数输出为 `[1, 2] [1, 2]`，嵌套两次也分别完整展开。展开产生的实际 work 和输出仍受配额约束。

规则见[语义基线—共享引用与循环渲染](semantics.zh-CN.md#共享引用与循环渲染)。

### D08：非整数浮点幂使用自有确定算法

**旧行为。** 浮点幂委托 CPython 和宿主 libm，最后几位可随平台实现变化。例如参考环境计算 `2.0 ** -0.3` 的文本末位为 `0.8122523963562356`。

**接受的新行为。** Sericite 固定 binary64 运算、NaN 规范化以及自己的幂算法。整数指数和平方根路径按各自规则执行，其他非整数指数使用固定级数，不承诺逐位复刻 CPython libm。当前代表性输出为：

```text
2.0 ** 0.3  -> 1.2311444133449163
2.0 ** -0.3 -> 0.8122523963562357
```

这些值是当前自有算法的 golden tests，不是对任意浮点幂正确舍入到最后一位的承诺。规则见[语义基线—浮点](semantics.zh-CN.md#浮点)。

## 实现与宿主表面的非继承项

以下差异同样接受，但不属于上面的脚本语义清单：

- 旧 `SericiteLimits` 字段、默认值和 `instruction_count` 口径由[新资源模型](resources.zh-CN.md#配额分类)取代；新 Python 配置使用 `None` 表示本层不设累计上限，脚本子 VM 选项按资源契约接受 `-1`。
- 旧 CPython AST、opcode、Python 对象布局、近似对象大小和旧成本数字不是新实现契约。
- 新 ABI、SCV1/SCS1/SCE1 编码和 Python 宿主接口是独立实验表面；不逐函数继承旧 Python API。
- 除明确稳定的语言错误外，旧宿主异常文本和实现内部名称不冻结。

这些项目分别由资源、成本、ABI 和宿主测试约束，不需要为了“差分一致”恢复旧实现细节。

## 变更规则

新增差异时，必须同时记录旧行为、新行为、接受状态和至少一个真实执行测试。共享 JSON 只适合新旧应一致的用例；本清单中的差异使用新实现 golden tests，不能通过修改参考预期或忽略差分来制造通过。
