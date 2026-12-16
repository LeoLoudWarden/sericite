# 观察会话

`SericiteEngine.observe(sink)` 注册一个观察会话，只接收注册之后提交的事实，不回放历史。

```python
from sericite import SericiteEngine

engine = SericiteEngine()
events = []
with engine.observe(events.append) as observation:
    vm = engine.create_root("print('live')")
    vm.run()
    observation.poll()
```

`sink` 必须可调用。`SericiteObservation` 也可显式 `close()`，重复关闭是空操作。

## 事件

每个 `SericiteEvent` 都是不可变数据：

| 字段 | 含义 |
|---|---|
| `sequence` | 引擎内从 1 开始单调递增的事件序号 |
| `kind` | `vm.created`、`vm.state_changed`、`vm.output` 或 `vm.disposed` |
| `vm_id` | 事件所属 VM 的稳定引擎内 ID |
| `parent_id` | 父级 ID，root 为 `None` |
| `depth` | root 为 0 的嵌套深度 |
| `data` | 与事件对应的独立嵌套数据 |

创建、状态、输出和显式销毁事实同步投递。GC 销毁 tombstone 延迟到 `poll()` 或后续安全引擎入口投递；`poll()` 返回 `None`，只冲刷待投递事件。

无活跃观察会话时不保存事件历史。待投递 GC 事件最多保留 1024 条；溢出会清空队列，并以 `failure="observation event queue overflow"` 故障关闭观察会话。队列不能成为绕过 VM 内存配额的宿主历史。

## 独立副本与失败

每个 sink 收到独立的事件及嵌套数据深拷贝，修改一个会话的数据不会影响其他会话或 VM。

`sink` 的普通 `Exception` 只故障关闭当前会话，可通过 `closed`、`failed` 和 `failure` 检查；其他会话继续接收。异常无法渲染时，failure 只保留异常类名。`BaseException` 向宿主传播。

回调中禁止重入同一引擎的创建、驱动、销毁、喂输入、新订阅或 `poll()`。只允许关闭当前会话和读取只读快照。

## 按 ID 快照

```text
observation.snapshot(vm_id) -> dict
```

读取任意存活后代的只读现场，不驱动目标。返回普通快照字段，并附加 `vm_id`、`parent_id`、`depth` 和当前 `child_count`。未知、已销毁或非非负整数的 ID 会被拒绝；销毁通知应用后，目标已经不能快照。

`close()` 后继续快照报 `runtime_error`。会话可以使用上下文管理器，退出时自动关闭。
