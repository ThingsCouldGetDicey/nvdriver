# Generation integration readiness test (epic #1034)

Run on a candidate with #1065, #1082, #1084, #1086, #1107 and #1128 applied:

```sh
python3 tools/verify_generation_readiness.py
```

The test creates a disposable prospective GPU identity, attaches an extracted-class
metadata fixture, retains unknowns until explicitly reviewed in the synthetic plan,
generates exact contracts and ordered requirements, compiles them against nvdriver,
binds typed providers for six real reusable selector APIs (firmware files, VRAM sizing, UVM classes, display class layout, media class layout and NVLink protocol metadata) against simulated inputs, and exercises the existing class-list selector and lifecycle
dispatcher. The synthetic route has no permission in the production allowlist; the
test supplies a local explicit allowance only. Stale identity and physical-policy
promotion are rejected. All existing profile/BOOT42 local-route choices are compared
with the previous implementation.

This is readiness of the shared integration format and one complete integration
seam. It is not a claim that all existing architecture-specific implementations
have migrated to the new framework. New firmware protocols, MMU and display
layouts, engine callback bodies, and hardware-specific behavior still need
reviewed implementation and physical evidence when a new generation arrives.
See the original qualification and onboarding guides. Preserve the original
hardware admission tables and never use this fixture for GPU operations.

The synthetic extension depends on all six reused selectors. The test verifies their outputs and checks that a different device generation cannot reuse the bound plan. It is an offline composition example, not a generated production hardware configuration or evidence that these particular interfaces coexist in any real GPU.

The dependency-complete candidate also runs this fixture as the generation_readiness step of tools/validate_all.sh. The patch-only draft cannot run that step in isolation before its listed prerequisites are applied.
