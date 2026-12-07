"""Adapter for the existing read-only observer on the private runner's local share backing."""
import argparse
import json
import os
from pathlib import Path, PureWindowsPath
import re
import shutil

import observe_recovery as obs


def plain(path):
    attrs = getattr(path.lstat(), "st_file_attributes", 0)
    obs.require(path.is_dir() and not path.is_symlink() and not attrs & 0x400, "Unexpected runner directory")
    return path


def unprefix(value):
    return "\\\\" + value[8:] if value.lower().startswith("\\\\?\\unc\\") else value


def checked_record(path):
    data = obs.bounded_read(path)
    obs.require(len(data) > 32 and obs.digest(data[32:]) == data[:32].hex(), "Control checksum mismatch")
    return json.loads(data[32:])


def inventory(active):
    # Normalize tuples to JSON arrays so an in-process snapshot compares
    # identically to the persisted evidence from another phase.
    return json.loads(json.dumps(obs.inventory(active)))


def validated_share(active, unc):
    captured = inventory(active)
    anchor = checked_record(active / obs.REQUIRED)
    control = checked_record(active / obs.CONTROL)
    obs.require(anchor == control["anchor"] and control["pin"] is None, "Unexpected pending pin or unequal anchors")
    obs.require(PureWindowsPath(unprefix(anchor["folder"])) == PureWindowsPath(unc), "Canonical UNC mismatch")
    obs.require(anchor["activation"]["number"] == captured["activation"], "Activation anchor mismatch")
    if captured["activation"] is not None:
        obs.require(captured["contents"]["schema"] == 6, "Wrong active schema")
    return captured


def restore_same_unc(active, previous, unc):
    """Offline only. Keep the original alongside its replacement on this synthetic server."""
    names = set(previous["files"])
    required = {obs.REQUIRED, obs.CONTROL, obs.MARKER, ".analiz-retention-policy.json"}
    obs.require(required <= names, "Incomplete copy set")
    obs.require(all(obs.NAME.fullmatch(n) or n in required | {".analiz-retention-v1.bin"} for n in names),
                "Unexpected file in recovery set")
    parked = active.with_name("original-v6")
    staging = active.with_name("staged-recovery")
    obs.require(not parked.exists() and not staging.exists(), "Recovery sibling already exists")
    staging.mkdir()
    for name in sorted(names):
        source = active / name
        data = obs.bounded_read(source)
        obs.require(obs.digest(data) == previous["files"][name]["sha256"], "Original changed before copy")
        with (staging / name).open("xb") as out:
            out.write(data)
            out.flush()
            os.fsync(out.fileno())
    obs.require(validated_share(staging, unc) == previous, "Recovery copy differed")
    os.rename(active, parked)
    try:
        os.rename(staging, active)
    except OSError:
        if not active.exists():
            os.rename(parked, active)
        raise
    obs.require(validated_share(active, unc) == previous and validated_share(parked, unc) == previous,
                "Recovery verification failed")


def main():
    p = argparse.ArgumentParser()
    p.add_argument("stage", choices=("before-activation", "activated", "b-offline", "b-held", "before-prune", "pruned",
                                    "b-resumed", "restore", "cold-resumed"))
    p.add_argument("root", type=Path)
    p.add_argument("nonce")
    p.add_argument("installed")
    p.add_argument("--backup", type=Path)
    p.add_argument("--backup-dir", type=Path)
    a = p.parse_args()
    obs.require(os.name == "nt" and re.fullmatch("[a-f0-9]{32}", a.nonce)
                and re.fullmatch("[a-f0-9]{64}", a.installed), "Expected Windows and bound provenance")
    root = plain(a.root)
    obs.require(root.name == "f32-preflight-" + a.nonce and root.parent == Path(os.environ["ProgramData"]),
                "Unexpected runner scope")
    active = plain(plain(plain(root / "smb") / ("f32-" + a.nonce)) / "active")
    unc = rf"\\localhost\f32-{a.nonce}$\f32-{a.nonce}\active"
    evidence = plain(root / "evidence")

    def read(stage):
        receipt = json.loads(obs.bounded_read(evidence / (stage + ".json")))
        obs.require(receipt["pins"] == {"run": a.nonce, "installed": a.installed}, "Observer receipt mismatch")
        return receipt

    current = inventory(active) if a.stage == "before-activation" else validated_share(active, unc)
    result = {"stage": a.stage, "pins": {"run": a.nonce, "installed": a.installed}, "origin": current}
    if a.stage == "before-activation":
        obs.require(current["activation"] is None and current["contents"]["schema"] == 4, "Wrong starting share")
        rows = current["contents"]["reports"]
        obs.require(len(rows) == 1 and rows[0][1:4] == ["day", "2024-01-05", "2024-01-05"], "Missing original day")
        obs.require(sum(r["amount"] for r in rows[0][4]["rows"] if r["amount"] is not None) == 50,
                    "Wrong original total")
    elif a.stage == "activated":
        old = read("before-activation")["origin"]
        obs.require(current["head"] == old["head"] + 1 and current["activation"] == current["head"]
                    and all(current["generations"][k] == v for k, v in old["generations"].items()), "Activation changed its basis")
        obs.require(a.backup and a.backup_dir and a.backup.parent.parent == plain(a.backup_dir)
                    and a.backup.suffix == ".sqlite3", "Backup is outside the pinned local reserve root")
        plain(a.backup.parent)
        obs.require(not any(a.backup.with_name(a.backup.name + suffix).exists() for suffix in ("-wal", "-shm")),
                    "Activation backup has WAL sidecars")
        data = obs.bounded_read(a.backup)
        backup = json.loads(json.dumps(obs.wire_contents(data)))
        obs.require(backup["schema"] == 4 and all(backup[k] == old["contents"][k]
                    for k in ("revision", "reports", "settings")), "Backup differs from the old share")
        result["backup"] = {"sha256": obs.digest(data), "revision": backup["revision"], "schema": 4}
    else:
        result["ab"] = obs.known_rows(current["contents"])
        obs.require(result["ab"] == {"knownCount": 15, "knownAmount": 190}, "Wrong known amount or quantity")
        result["warningB"] = obs.original_warning(current["contents"])
    if a.stage == "b-held":
        obs.require(current == read("b-offline")["origin"], "The B warm read changed the share")
    if a.stage == "before-prune":
        old = read("b-offline")["origin"]
        obs.require(current["head"] == old["head"] + 3, "Expected three distinct publications while B was closed")
        obs.require(all(current["generations"][k] == v for k, v in old["generations"].items()), "An old generation disappeared early")
    if a.stage == "pruned":
        old = read("before-prune")["origin"]
        gen = sorted(map(int, old["generations"]))
        keep = {n for n in gen if n <= old["activation"]} | set(gen[-3:])
        kept = {k: v for k, v in old["generations"].items() if int(k) in keep}
        removed = set(old["generations"]) - set(kept)
        obs.require(current["head"] == old["head"] and current["activation"] == old["activation"]
                    and current["files"][obs.MARKER] == old["files"][obs.MARKER]
                    and current["generations"] == kept and removed, "Retention did not delete the expected generations")
        result["removed"] = sorted(map(int, removed))
        result["bReference"] = obs.compare_removed_client(read("b-offline"), result, result["pins"])
    if a.stage in {"b-resumed", "restore", "cold-resumed"}:
        obs.require(current == read("pruned")["origin"], "Read-only client or recovery changed the share")
    if a.stage == "restore":
        restore_same_unc(active, current, unc)
        result["copyRestoredAtSameUnc"] = True
    if a.stage == "cold-resumed":
        obs.require(read("restore")["copyRestoredAtSameUnc"] is True
                    and validated_share(active.with_name("original-v6"), unc) == current, "Original v6 not preserved")
    with (evidence / (a.stage + ".json")).open("x", encoding="utf-8") as out:
        json.dump(result, out, ensure_ascii=False, indent=2)


if __name__ == "__main__":
    main()
