#!/usr/bin/env python3
"""Match a startup observation to a pinned, caller-reviewed qualification record.

A match is evidence consistency, not authentication, authorization or a
complete DeviceScope. In particular it never produces a Physical flag.
"""
import argparse
import hashlib
import json
from pathlib import Path

from arch_gate import from_inventory
from capture_board_reference import compare as compare_board
from parse_startup_provenance import parse
from qualify_composable_hardware import checked_report, qualify, HEX, COMMIT


def require(condition, message):
    if not condition:
        raise ValueError(message)


def checked_bytes(root, ref):
    name, digest = ref["path"], ref["sha256"]
    require(isinstance(name, str) and bool(name) and not Path(name).is_absolute(),
            "relative capture path required")
    require(isinstance(digest, str) and HEX.fullmatch(digest), "capture SHA256 required")
    path = (root / name).resolve(strict=True)
    require(path.is_relative_to(root) and path.is_file(), "capture outside evidence directory")
    raw = path.read_bytes()
    require(hashlib.sha256(raw).hexdigest() == digest, "capture digest mismatch")
    return raw


def scope(root, envelope):
    for key in ("host_id", "kernel", "firmware", "lifetime", "bdf"):
        value = envelope[key]
        require(isinstance(value, str) and bool(value.strip()), f"missing {key}")
    for key, pattern in (("candidate_commit", COMMIT), ("module_sha256", HEX)):
        require(isinstance(envelope[key], str) and pattern.fullmatch(envelope[key]),
                f"invalid {key}")
    for key in ("attempt", "generation"):
        require(type(envelope[key]) is int and 0 <= envelope[key] < 1 << 64,
                f"invalid {key}")
    raw = checked_bytes(root, envelope["log"])
    rows = parse(raw.decode("utf-8", errors="strict"))
    chosen = [r for r in rows if r["bdf"] == envelope["bdf"] and r["attempt"] == envelope["attempt"]]
    require(len(chosen) == 1, "exact capture attempt not found")
    row = chosen[0]
    require(row["generation"] == envelope["generation"], "capture generation mismatch")
    require(row["capture_complete"] is True, "incomplete startup observations")
    return row


def match(directory, review_ref, current_ref):
    root = directory.resolve(strict=True)
    # Both envelopes are bound to their actual bytes. The reviewed digest is
    # an explicit input from the reviewer, not learned from a live capture.
    review = checked_report(root, review_ref)
    current = checked_report(root, current_ref)
    require(type(review.get("schema")) is int and review["schema"] in (1, 2)
            and type(current.get("schema")) is int and current["schema"] == 1,
            "unsupported review or capture schema")
    require(review["schema"] == 2 or "board_reference" not in review,
            "board reference requires review schema 2")
    matrix = checked_report(root, review["matrix"])
    result = qualify(matrix, root)
    require(result["passes_declared_checks"] is True, "qualification matrix did not pass")
    reference = review["reference"]
    old, new = scope(root, reference), scope(root, current)
    for key in ("candidate_commit", "module_sha256", "host_id", "kernel", "firmware", "bdf"):
        require(reference[key] == current[key], f"{key} differs from reviewed capture")
    require(current["candidate_commit"] == matrix["candidate_commit"], "matrix commit mismatch")
    require(current["lifetime"] != reference["lifetime"] and
            current["log"]["sha256"] != reference["log"]["sha256"],
            "fresh capture must not replay reviewed log/lifetime")
    chip = old["facts"]["identity"][0]
    selected = [r for r in matrix["architectures"] if (r["arch"] << 4 | r["implementation"]) == chip]
    require(len(selected) == 1, "no unique matrix row for reviewed chip")
    row = selected[0]
    first = checked_report(root, row["first_open"])
    ident = from_inventory(first["inventory"], expect_arch=row["arch"], expect_impl=row["implementation"])
    require(ident["passed"] is True, "first-open identity failed")
    rev = ident["major_rev"] << 8 | ident["minor_rev"] << 4 | ident["minor_ext_rev"]
    require(old["facts"]["revisions"][0] == rev, "reviewed capture revision differs from first-open")
    for key, expected in (("bdf", first["pci"]), ("kernel", first["kernel"]),
                          ("module_sha256", first["module_sha256"]),
                          ("host_id", row["first_open_host_id"]), ("firmware", row["first_open_firmware"])):
        require(reference[key] == expected, f"reviewed capture {key} differs from matrix")
    require(old["format"] == new["format"], "provenance format differs from reviewed capture")
    if old["format"] == 5:
        require(old["prestart_complete"] is True and new["prestart_complete"] is True,
                "incomplete prestart evidence")
        require(old["prestart_sha256"] == new["prestart_sha256"],
                "prestart selection or evidence differs from reviewed capture")
        require(old.get("poststart_complete") is True and new.get("poststart_complete") is True,
                "startup completion not observed")
    require(old.get("auxiliary_required") == new.get("auxiliary_required") and
            old["auxiliary"] == new["auxiliary"], "auxiliary inputs differ from reviewed capture")
    require(old.get("catalog") == new.get("catalog"), "compiled RM catalog differs from reviewed capture")
    require(old.get("extended") == new.get("extended"), "initialized topology or telemetry differs from reviewed capture")
    require(old["firmware"] == new["firmware"], "staged firmware differs from reviewed capture")
    # Exact conservative match, not an inference of equivalence from a family
    # or release. Even a variable heap/BAR value needs review, not a wildcard.
    require(old["facts"] == new["facts"], "observed identity/topology/limits differ from reviewed capture")
    board = {"board_reference_checked": False}
    if review["schema"] == 2:
        pinned = review["board_reference"]
        require(pinned["host_id"] == reference["host_id"], "stock reference host differs from matrix")
        stock = checked_report(root, pinned["report"])
        # Both the reviewed and fresh candidate observations must satisfy
        # the same independently pinned, caller-attested stock reference.
        compare_board(stock, old)
        compare_board(stock, new)
        board = {"board_reference_checked": True, "board_reference_sha256": pinned["report"]["sha256"],
                 "reported_limits_consistent": True}
    return {"schema": 1, "observation_match": True, **board, "candidate_commit": current["candidate_commit"],
            "module_sha256": current["module_sha256"], "review_sha256": review_ref["sha256"],
            "matrix_sha256": review["matrix"]["sha256"], "capture_sha256": current["log"]["sha256"],
            "current_envelope_sha256": current_ref["sha256"],
            "bdf": new["bdf"], "attempt": new["attempt"], "generation": new["generation"],
            "lifetime": current["lifetime"], "activation_allowed": False,
            "scope": "Caller-attested consistency of partial observations only; full DeviceScope and independent qualification not established."}


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--artifact-dir", type=Path, required=True)
    p.add_argument("--review", required=True, help="relative reviewed JSON record")
    p.add_argument("--review-sha256", required=True, help="reviewer-supplied digest")
    p.add_argument("--current", required=True, help="relative fresh capture envelope")
    p.add_argument("--current-sha256", required=True)
    a = p.parse_args()
    try:
        result = match(a.artifact_dir, {"path": a.review, "sha256": a.review_sha256},
                       {"path": a.current, "sha256": a.current_sha256})
    except (OSError, ValueError, KeyError, TypeError, AttributeError) as exc:
        print(json.dumps({"schema": 1, "observation_match": False, "activation_allowed": False,
                          "blocker": str(exc)}, indent=2))
        return 1
    print(json.dumps(result, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
