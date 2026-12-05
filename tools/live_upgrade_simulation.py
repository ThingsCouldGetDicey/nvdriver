"""Offline end-to-end orchestration with a strictly in-memory fixture.

No live adapter, commands, device access, service control, or real recovery.
The journal's evidence is synthetic; it is never permission to activate a GPU.
"""
from dataclasses import dataclass, fields
import hashlib
from live_upgrade_artifacts import verify_manifest
from live_upgrade_journal import Journal, encode, TERMINAL
from live_upgrade_transaction import Environment, Evidence, Event as E, Phase as P, Preflight


def generation_binding(old_root, old, new_root, new, kernel):
    verify_manifest(old_root, old, kernel)
    verify_manifest(new_root, new, kernel)
    return {"old_sha256": hashlib.sha256(encode(old).encode()).hexdigest(),
            "new_sha256": hashlib.sha256(encode(new).encode()).hexdigest(),
            "kernel_release": kernel}


def create_simulation(path, old_root, old, new_root, new, kernel):
    binding = generation_binding(old_root, old, new_root, new, kernel)
    # Explicit simulation-only labels. No host discovery values feed these
    # synthetic preflight flags or a production adapter.
    env = Environment("linux", kernel, kernel, "simulation", "simulation",
                      "simulation", "simulation", "simulation", True)
    checks = Preflight(**{f.name: True for f in fields(Preflight)})
    return Journal(path, create=True, environment=env, preflight=checks, binding=binding)


@dataclass
class Fixture:
    generation: str = "old"
    clients_quiesced: bool = False
    references_released: bool = False
    session_restored: bool = True

    def evidence(self):
        return Evidence(clients_quiesced=self.clients_quiesced,
                        old_references_released=self.references_released,
                        old_driver_detached=self.generation == "detached",
                        new_identity_verified=self.generation == "new",
                        clients_and_display_restored=self.session_restored and self.generation == "new",
                        old_identity_and_session_restored=self.session_restored and self.generation == "old"
                        and not self.clients_quiesced and not self.references_released)

    def effect(self, event):
        if event is E.BEGIN_QUIESCE:
            self.clients_quiesced = self.references_released = True
            self.session_restored = False
        elif event is E.BEGIN_DETACH:
            self.generation = "detached"
        elif event is E.BEGIN_ACTIVATE:
            self.generation = "new"
        elif event is E.ACTIVATED:
            self.session_restored = True
            self.clients_quiesced = self.references_released = False
        else:
            raise ValueError("not a simulated effect boundary")


class SimulatedInterruption(RuntimeError):
    pass


CHAIN = (E.BEGIN_QUIESCE, E.QUIESCED, E.BEGIN_DETACH, E.DETACHED,
         E.BEGIN_ACTIVATE, E.ACTIVATED, E.VALIDATE, E.COMMIT)
EFFECTS = frozenset((E.BEGIN_QUIESCE, E.BEGIN_DETACH, E.BEGIN_ACTIVATE, E.ACTIVATED))


def run_simulation(journal, fixture, old_root, old, new_root, new, kernel,
                   *, interrupt=None):
    if type(fixture) is not Fixture:
        raise TypeError("simulation fixture required")
    revision, state = journal.snapshot()
    if revision != 0 or state.phase is not P.STAGED:
        raise ValueError("nonfresh journal; do not replay interrupted effects")
    if not fixture.evidence().old_identity_and_session_restored:
        raise ValueError("fixture must start from intact old generation")
    if generation_binding(old_root, old, new_root, new, kernel) != journal.generation_binding():
        raise ValueError("generation binding mismatch")
    for seq, event in enumerate(CHAIN):
        # Reverify actual selected artifact identities before simulated detach,
        # activate, and commit, without asserting ABI or signature parity.
        if event in (E.BEGIN_DETACH, E.BEGIN_ACTIVATE, E.COMMIT):
            if generation_binding(old_root, old, new_root, new, kernel) != journal.generation_binding():
                raise ValueError("generation binding mismatch")
        journal.append(seq, event, fixture.evidence())
        if interrupt == (event, "after_journal"):
            raise SimulatedInterruption(event.name)
        if event in EFFECTS:
            fixture.effect(event)
            if interrupt == (event, "after_effect"):
                raise SimulatedInterruption(event.name)
    return journal.recovery_status()


def reconcile_simulation(journal, fixture):
    """Record only observed synthetic rollback outcome, never perform effects.

    A committed transaction is not reopened. Nonterminal states become
    rollback-required; if the old generation/session cannot be independently
    observed intact, leave the journal unresolved.
    """
    if type(fixture) is not Fixture:
        raise TypeError("simulation fixture required")
    if journal.generation_binding() is None:
        raise ValueError("bound simulation journal required")
    revision, state = journal.snapshot()
    if state.phase in TERMINAL:
        return journal.recovery_status()
    if state.phase is not P.ROLLBACK_REQUIRED:
        revision, state = journal.append(revision, E.FAIL)
    if state.phase is P.ROLLBACK_REQUIRED and fixture.evidence().old_identity_and_session_restored:
        journal.append(revision, E.RESTORE_OLD, fixture.evidence())
    return journal.recovery_status()
