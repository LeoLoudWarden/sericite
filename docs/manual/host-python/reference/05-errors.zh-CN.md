# 错误

Python 宿主操作和脚本执行失败统一使用 `SericiteError`。它提供：

- `kind`：稳定的字符串类别；
- `message`：安全的诊断文本，不直接透传宿主 traceback。

配置对象类型错误通常由 Python 自身 `TypeError` 报告，例如给 `SericiteLimits` 传入错误对象或非法字段值。脚本的 `type_error` 则是 Sericite 语言错误，二者不要混淆。

## kind 分类

| 类别 | kind |
|---|---|
| 资源与编译 | `resource_exhausted`、`compile_resource_exhausted` |
| 源码与名字 | `syntax_error`、`name_error`、`type_error`、`attribute_error` |
| 调用与契约 | `arity_error`、`contract_error` |
| 运算与值 | `conversion_error`、`zero_division`、`index_error`、`value_error`、`key_error` |
| 会话与控制 | `runtime_error`、`raise_error` |
| IO 与模块 | `input_error`、`import_error` |
| 工作区 | `file_not_found`、`file_exists`、`is_directory`、`not_directory`、`file_limit_error` |
| 能力边界 | `addon_error`、`host_error` |
| 引擎不变量 | `internal_error` |

`resource_exhausted` 表示调用方或祖先运行资源耗尽；`compile_resource_exhausted` 只表示本次局部编译会话超限。它们不混用。

当前 VM 或其祖先产生的 `resource_exhausted` 不能被该 VM 捕获；来自另一台已终止 VM 的资源错误可以由仍存活的控制方处理。`host_error` 与 `internal_error` 始终不可由脚本捕获。

宿主 addon 的错误映射见 [Addon](03-addons.zh-CN.md)。脚本异常 record、静态过滤器和 finally 见[脚本错误参考](../../scripting/reference/05-errors.zh-CN.md)。
