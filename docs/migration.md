# Migrating from 0.23.1

The current implementation preserves Sericite's nested isolation and causal governance but is not a field-for-field compatible replacement for 0.23.1. Review script semantics, quotas, and Python host calls together before migrating.

## Script semantic differences

| Topic | Current behavior | Migration impact |
|---|---|---|
| Decimal conversion | Uses Sericite algorithms and ignores CPython thresholds | No `sys.set_int_max_str_digits()` advice; large integers are constrained by language quotas such as `max_integer_bits` |
| Decimal input grammar | Accepts only decimal digits, an optional sign, and surrounding whitespace | Extra host forms such as `int('1_000')` now raise `conversion_error` |
| Compilation resources | Has a distinct `compile_resource_exhausted` | Local compilation exhaustion is distinguishable from runtime account exhaustion |
| Unicode strings | Contains only valid scalars, uses fixed Unicode 16.0.0 XID, and performs no NFKC normalization | Surrogates and out-of-range escapes are rejected earlier; formerly folded spellings may become distinct bindings |
| NaN dict keys | Raises `type_error` | Does not reproduce host identity-based lookup behavior |
| Shared-value rendering | Uses placeholders only for cycles along the ancestor chain | Acyclic shared values expand at every position instead of always becoming `[...]` |
| Non-integer float power | Uses a deterministic Sericite algorithm | Does not promise bit-identical results to CPython libm |

See [semantic differences](../spec/differences.zh-CN.md) for complete decisions and executable evidence.

## Quota migration

Old `SericiteLimits` fields cannot be copied item by item:

| Old concept | Current configuration |
|---|---|
| `max_instructions` | `max_work`, abstract work rather than an instruction counter |
| `max_total_bytes` | Separate `max_live_heap_bytes` and `max_allocation_bytes` |
| `max_int_bits` | `max_integer_bits` |
| `max_string_bytes` | `max_text_codepoints`, with strings restricted to valid Unicode scalars |
| `max_list_size` | `max_sequence_length` |
| `max_dict_size` | `max_mapping_entries` |
| `max_output_bytes` | `max_output_octets` |
| `max_descendant_vms` | `max_live_descendants` |
| `max_vm_depth` | `max_nesting_depth` |
| `max_fs_*` | `max_workspace_*` |

Python uses `None` for an unlimited local cumulative field; script child-VM options use `-1`. Live heap can decrease after collection, while cumulative allocation is never refunded. Defaults also changed, so review them against the [new quota table](manual/host-python/reference/01-engine-and-limits.md).

## Python API migration

The current Python package is not a method-for-method compatibility layer for the old `SericiteEngine`:

- One engine creates one root; use another engine for another independent root.
- Seed root files with `create_root(files=...)`; the old host VFS handle API is absent.
- Host `VMHandle` provides execution, input, stdout, snapshots, stepping, breakpoints, and disposal without copying every old signature.
- Addons retain bidirectional deep copies of pure data, but the ABI and HostCall use new versioned protocols.
- Observation delivers only post-registration facts, with no replay. GC tombstone queues are bounded and fail closed on overflow.
- Host output/input callbacks and a CLI are not currently provided; an old CLI project cannot be substituted unchanged.

Start with the [quick start](manual/host-python/guides/01-quick-start.md), then adapt calls using the [engine, VM, addon, and observation references](manual/host-python/README.md). Do not infer compatibility by running an old project.

## Validate the migration

1. Set quotas explicitly instead of relying on old default meanings.
2. Review golden tests for integer input, Unicode names, NaN keys, and rendered snapshots.
3. Rewrite host calls against the current manual and remove dependencies on old `_contexts`, opcodes, approximate memory coefficients, and Python tracebacks.
4. Install the wheel on every target Python version and run your semantic and host tests. To compare old behavior, use the optional `conformance/differential_fuzz.py --reference /path/to/old-checkout` tool.

Version `0.24.0a0` remains Pre-Alpha; API and ABI compatibility are not yet stable promises.
