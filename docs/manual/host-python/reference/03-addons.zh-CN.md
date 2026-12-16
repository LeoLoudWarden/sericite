# Addon

宿主 addon 是显式授予 VM 的 Python 函数。它不是共享宿主对象通道，也不会自动获得任何宿主反射能力。

## 注册与导入

```python
from sericite import SericiteEngine

def double(value):
    return value * 2

engine = SericiteEngine()
vm = engine.create_root(
    "from __addon__ import double\nprint(double(21))\n",
    addons={"double": double},
)
print(vm.run(), end="")
```

输出为 `42`。每个需要该能力的源码模块都显式执行 `from __addon__ import double`，也支持别名。子 VM 只能通过父级再次授予取得函数，不会自动继承宿主 addon。

## 数据边界

参数和返回值在宿主与 VM 之间双向深拷贝，只允许以下纯数据：

- `None`、bool、int、float、str；
- 由这些值递归组成的 list、tuple、dict。

dict 键必须满足脚本键白名单。record/schema、Python 宿主对象、VM/VFS 句柄、函数和任意宿主容器不能越界；需要 record 数据时先在脚本中 `unwrap()`。整数位宽、文本、容器规模、嵌套和结构预算按当前有效配额检查，复制与验证工作由 Sericite 计量。

两个方向都不共享可变对象。宿主修改原容器不会自动改变 VM 中的副本，反之亦然。

## 挂起与恢复

宿主回调执行前，VM 可以处于 `waiting_host_call`。Python 宿主完成回调并返回编码响应后，VM 从原 continuation 恢复，不重复参数收集或入口收费。回调返回再次深拷贝并验证后才成为脚本值。

宿主回调自身的 CPU、内存、阻塞和外部副作用由宿主自律，不由 VM 配额托管。需要取消或超时时，宿主应自行实现；等待期间显式销毁目标会清理其现场。

## 异常契约

回调可以抛出 `SericiteError(kind=..., message=...)` 报告契约内失败。可用 kind 不包括 `compile_resource_exhausted`、`host_error` 和 `internal_error`。

- 契约内的 `SericiteError` 按原 kind 传回脚本；
- 其他普通 `Exception` 被归类为不可捕获的 `host_error`，脚本只能看到经过限制的宿主异常类型名；
- `KeyboardInterrupt`、`SystemExit` 等 `BaseException` 由宿主直接处理，不转成脚本错误；
- 同一 VM 或引擎的嵌套驱动和回调重入会被拒绝。

参数或返回值违反数据边界时使用 `addon_error`。不要把宿主 traceback、真实路径、凭据或其他未授予信息写入回调消息；宿主诊断与脚本可见错误是不同的信息边界。
