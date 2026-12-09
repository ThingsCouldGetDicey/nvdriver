# Reviewed startup binding

This is the next integration seam for epic #1034, dependent on the generated
plan, typed binding and runtime startup contributions (#1082, #1086, #1131).

The startup bridge validates the exact per-device scope and physically qualified
manifest policy, requires firmware image/ABI, topology and board-limit digests,
and checks the complete provider sequence and exact interface versions before
calling anything. It then invokes the same StartupPlan executor used by the
existing kernel boot_rm owner. It does not implement hardware admission,
evidence authentication, or teardown.

The version 1.0 post-GSP stage contract uses memory instances 0 (initial memory),
1 (BAR1), 2 (system memory), graphics instance 0, scheduler instance 0 (device
info), display instance 0, power_thermal instance 0, copy instance 0 (only for
class database setup), and interrupt_reset instance 0 (events). This is a
phase-specific provider namespace, not a list of physical engines or a complete
GPU manifest. An existing provider retains its internal safety decisions.

Run `python3 tools/verify_reviewed_startup.py` against the combined candidate.
The generated fixture is deliberately synthetic; the positive policy test
uses a caller-asserted Physical flag solely to exercise dispatch logic. The
offline and stale-scope cases must invoke zero providers.

Before actual activation, the existing kernel owner needs verified provenance
for the firmware bytes actually staged (including applicable auxiliary images),
the exact ABI and provider implementations, authoritative topology and board
limits, and a device lifetime/generation token. That evidence must be matched
to real qualification records, not manufactured from family names, release
strings or default digests. Current kernel startup remains on the existing
compatibility selector; no reviewed plan is supplied by the live kernel today.
