# Semaphore Surface ABI evidence

## [A] 580.178.04 export metadata

[`rmapi-userspace.json`](../analysis/closed-driver-580/rmapi-userspace.json) records the
580.178.04 ELF class and method tables. Its `SemaphoreSurface` class record has external
ID `0x00da`, NVOC ID `0xeabc69`, a required 16-byte allocation block, and parent NVOC ID
`0x4b01b3` (Subdevice). The method rows agree with the entries in
[`control_table.rs`](../src/nvidia/src/rmapi/control_table.rs) and
[`parity_ledger_580.json`](parity_ledger_580.json).

| Control | Method | Export | Bytes |
| --- | --- | --- | ---: |
| `0x00da0001` | RefMemory | `_nv056210rm` | 8 |
| `0x00da0002` | BindChannel | `_nv056208rm` | 40 |
| `0x00da0003` | RegisterWaiter | `_nv056212rm` | 32 |
| `0x00da0004` | SetValue | `_nv056213rm` | 16 |
| `0x00da0005` | UnregisterWaiter | `_nv056216rm` | 24 |
| `0x00da0006` | UnbindChannel | `_nv056215rm` | 40 |
| `0x20801352` | GetSemaphoreSurfaceLayout | `_nv057746rm` | 32 |

The export records give handler identity and parameter size. The implementation of
`_nv057746rm` transcribed in [`ctrl_ext.rs`](../src/nvidia/src/rmapi/ctrl_ext.rs) writes
three 64-bit values `0x18`, `0x10`, and `0x20`, followed by a zero 32-bit capability mask
on GV100. The existing GV100 regression in
[`gpu_tests.rs`](../src/nvidia/src/rmapi/gpu_tests.rs) asserts that zero mask.
The local architecture policy retains `0` on pre-Ampere and `3` on Ampere and later.

## [A] MIT-licensed 620.85.02 source

- `ctrl/ctrl00da.h` defines the six control parameter blocks.
  `ctrl/ctrl2080/ctrl2080fb.h:2627–2657` assigns the first reply field to
  `maxSubmittedSemaphoreValueOffset`, the second to `monitoredFenceThresholdOffset`,
  and the third to `size`, followed by `caps`.
- `mem_mgr_ctrl.c:726–757` assigns those fields `24`, `16`, and `32`. It sets
  `MONITORED_FENCE_SUPPORTED` unconditionally after the SLI check and sets
  `64BIT_SEMAPHORES_SUPPORTED` when the memory manager advertises 64-bit support.
  This yields `0x1` without 64-bit support and `0x3` with it. The 620 capability rule
  differs from the checked-in GV100 result described above.
- `sem_surf.c:780,811` divides each backing's size by the layout stride and takes the
  minimum when a separate max-submitted backing is present. A 4 KiB backing has
  **128 slots** (`4096 / 32`).
- `sem_surf.c:1689–1710,1840–1887` resolves the userspace handle through
  `osGetAndRefEventFromUserHandle` for register and unregister. The kernel path uses
  the supplied kernel notification directly. The Linux port keys userspace lookup by
  client and OS event fd and retains the resolved event identity for delivery and
  removal.
- `sem_surf.c:1244–1270` validates the client channel, bounds the count at eight, and
  removes the surface's existing channel binding. The binding owns the indices used
  for teardown.
- `sem_surf.c:106–171,1280–1300,1740–1752` writes the requested native 64-bit value
  directly. The split path raises max-submitted by atomic max, then writes the requested
  low 32 bits. The waiter auto-update constraint in `_semsurfAddWaiter` is separate
  (`sem_surf.c:1385`).

## Host behavior and evidence limits

Host `SET_VALUE` retains its monotonic CAS guard. It returns `INVALID_ARGUMENT` if a
lower value would overwrite already-observed GPU or CPU progress. This protects
shared-counter forward progress across concurrent fence writers. The split path
also tracks and recovers a provisional max-submitted write if the low-word CAS
fails. The MemMapper signal path uses the separate value writer. The 580
export records establish the command and ABI size. They leave the host CAS guard
unverified as a stock behavior.

The allocation gate requires an engine with Semaphore Surface notification support.
The kernel pool admits published GA10x devices and active GSP sessions. Pre-GSP
GV100 allocation returns `NOT_SUPPORTED` pending live notification support.

This report records static evidence. The work used host fixtures and emulated
guests. Stock hardware transcripts were outside the scope of this run.
