# Python host manual

This manual is for Python applications that create and govern Sericite VMs.

| Topic | Document |
|---|---|
| Installation and a first isolated program | [Quick start](guides/01-quick-start.md) |
| `SericiteEngine`, root creation, and every limit | [Engine and limits](reference/01-engine-and-limits.md) |
| `VMHandle` state, execution, debugging, and disposal | [VM handles](reference/02-vm.md) |
| Host addons and data/exception boundaries | [Addons](reference/03-addons.md) |
| Events, polling, snapshots, and bounded queues | [Observation sessions](reference/04-observation.md) |
| `SericiteError` and error kinds | [Errors](reference/05-errors.md) |

The current Python package provides a single-root engine. Host VFS handles, host output/input callbacks, a CLI, and hosts in other languages are outside this manual's supported surface. Script-side VFS and output writers are covered by the [scripting manual](../scripting/README.md).
