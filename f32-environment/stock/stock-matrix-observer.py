"""Adapter for the existing read-only observer on the private runner's local share backing."""
import argparse
import json
import os
from pathlib import Path, PureWindowsPath
import re
import shutil

import observe_recovery as obs
from observe_recovery import plain


PUBLICATION_LOCK = ".analiz-publication.lock"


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
    obs.require(captured["activation"] is not None and captured["contents"]["parts"], "Wrong active F-32 format")
    return captured


def copy_recovery_set(active, staging, previous, unc):
    names = set(previous["files"])
    required = {obs.REQUIRED, obs.CONTROL, obs.MARKER, ".analiz-retention-policy.json"}
    obs.require(required <= names, "Incomplete copy set")
    blocks = re.compile(r"analiz-generation-([0-9]{20})\.blocks")
    extra = sorted(n for n in names if not obs.NAME.fullmatch(n) and not blocks.fullmatch(n)
                   and n not in required | {".analiz-retention-v1.bin"})
    obs.require(not extra, "Unexpected recovery files " + ", ".join(extra[:4]))
    obs.require(not staging.exists(), "Recovery sibling already exists")
    staging.mkdir()
    for name in sorted(names):
        source = active / name
        data = obs.bounded_read(source)
        obs.require(obs.digest(data) == previous["files"][name]["sha256"], "Original changed before copy")
        if match := blocks.fullmatch(name):
            generation = int(match[1])
            obs.require(str(generation) in previous["generations"], "Block index has no retained snapshot")
            content = obs.bounded_read(active / f"analiz-generation-{generation:020d}.snapshot")
            magic, claim, payload = obs.snapshot(content, generation)
            block_size = 64 * 1024
            hashes = b"".join(bytes.fromhex(obs.digest(payload[i:i + block_size])) for i in range(0, len(payload), block_size))
            expected = b"ANBLK001" + bytes.fromhex(claim) + len(payload).to_bytes(8, "little") + hashes
            obs.require(magic == "ANALIZ02" and data == expected, "Block index differs from its legacy snapshot")
        with (staging / name).open("xb") as out:
            out.write(data)
            out.flush()
            os.fsync(out.fileno())
    obs.require(validated_share(staging, unc) == previous, "Recovery copy differed")


def restore_same_unc(active, previous, unc):
    """Offline only. Keep the original alongside its replacement on this synthetic server."""
    parked = active.with_name("original-v6")
    staging = active.with_name("staged-recovery")
    obs.require(not parked.exists(), "Recovery original already exists")
    copy_recovery_set(active, staging, previous, unc)
    os.rename(active, parked)
    try:
        os.rename(staging, active)
    except OSError:
        if not active.exists():
            os.rename(parked, active)
        raise
    obs.require(validated_share(active, unc) == previous and validated_share(parked, unc) == previous,
                "Recovery verification failed")


def without_control(active, previous):
    expected = {name: proof for name, proof in previous["files"].items() if name != obs.CONTROL}
    observed = {}
    for path in active.iterdir():
        if path.name != PUBLICATION_LOCK:
            data = obs.bounded_read(path)
            observed[path.name] = {"sha256": obs.digest(data), "bytes": len(data)}
    obs.require(observed == expected, "Refusal changed the remaining shared files")


def main():
    p = argparse.ArgumentParser()
    p.add_argument("stage", choices=("before-activation", "activated", "b-offline", "b-held", "before-prune", "pruned",
                                    "b-resumed", "restore", "cold-resumed", "hide-control", "restore-control",
                                    "after-control", "copy-wrong-unc", "check-wrong-unc", "recovery-write", "returned-v4"))
    p.add_argument("root", type=Path)
    p.add_argument("nonce")
    p.add_argument("installed")
    p.add_argument("--backup", type=Path)
    p.add_argument("--backup-dir", type=Path)
    p.add_argument("--reviewed-generation", type=int)
    p.add_argument("--reviewed-revision", type=int)
    p.add_argument("--reviewed-digest")
    p.add_argument("--v6-archive", type=Path)
    p.add_argument("--return-source-receipt", choices=("recovery-write", "b-offline"), default="recovery-write")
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

    if a.stage == "restore-control":
        previous = read("cold-resumed")["origin"]
        parked_control = evidence / "parked-retention-control"
        data = obs.bounded_read(parked_control)
        obs.require(obs.digest(data) == previous["files"][obs.CONTROL]["sha256"], "Parked control differs")
        try:
            without_control(active, previous)
        finally:
            if not (active / obs.CONTROL).exists():
                os.rename(parked_control, active / obs.CONTROL)

    current = inventory(active) if a.stage == "before-activation" else validated_share(active, unc)
    result = {"stage": a.stage, "pins": {"run": a.nonce, "installed": a.installed}, "origin": current}
    if a.stage == "before-activation":
        obs.require(current["activation"] is None and current["format"] == "ANALIZ02", "Wrong starting share")
        rows = current["contents"]["reports"]
        obs.require(len(rows) == 1 and rows[0][1:4] == ["day", "2024-01-05", "2024-01-05"], "Missing original day")
        obs.require(sum(r["amount"] for r in rows[0][4]["rows"] if r["amount"] is not None) == 50,
                    "Wrong original total")
    elif a.stage == "activated":
        old = read("before-activation")["origin"]
        obs.require(a.reviewed_generation == old["head"] and a.reviewed_revision is not None
                    and a.reviewed_digest == old["generations"][str(old["head"])]["digest"], "Activation review mismatched the old snapshot")
        obs.require(current["head"] == old["head"] + 1 and current["activation"] == current["head"]
                    and all(current["generations"][k] == v for k, v in old["generations"].items()), "Activation changed its basis")
        obs.require(a.backup and a.backup_dir and a.backup.parent.parent == plain(a.backup_dir)
                    and a.backup.suffix == ".sqlite3", "Backup is outside the pinned local reserve root")
        plain(a.backup.parent)
        backup, signatures = obs.read_sqlite_file(a.backup)
        backup = json.loads(json.dumps(backup))
        obs.require(backup["schema"] == 4, "Activation reserve is not v4")
        obs.require(backup["revision"] == a.reviewed_revision, "Reserve revision differs from the native review")
        for report in backup["reports"]:
            report[4].pop("desktopFolder", None)  # The wire projection omits machine-local Excel paths.
        obs.require(backup["reports"] == old["contents"]["reports"], "Reserve reports differ from the old snapshot")
        obs.require(backup["settings"] == old["contents"]["settings"], "Reserve settings differ from the old snapshot")
        result["backup"] = {**signatures, "revision": backup["revision"], "schema": 4}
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
    if a.stage in {"hide-control", "restore-control", "after-control", "copy-wrong-unc", "check-wrong-unc"}:
        obs.require(current == read("cold-resumed")["origin"], "Original v6 changed during a recovery check")
    if a.stage == "hide-control":
        parked_control = evidence / "parked-retention-control"
        obs.require(not parked_control.exists(), "Parked control already exists")
        os.rename(active / obs.CONTROL, parked_control)
        without_control(active, current)
    if a.stage == "copy-wrong-unc":
        copy_recovery_set(active, active.with_name("wrong-unc"), current, unc)
    if a.stage == "check-wrong-unc":
        obs.require(validated_share(active.with_name("wrong-unc"), unc) == current, "Refusal changed the wrong-UNC copy")
        obs.require(not (active / PUBLICATION_LOCK).exists(), "The restored share gained a lock before its first write")
    if a.stage == "recovery-write":
        before_write = read("cold-resumed")["origin"]
        obs.require((active / PUBLICATION_LOCK).is_file() and current["head"] == before_write["head"] + 1,
                    "First publication did not recreate the source lock and advance the restored share")
        obs.require(validated_share(active.with_name("original-v6"), unc) == before_write
                    and current["files"][obs.MARKER] == before_write["files"][obs.MARKER], "Write changed the parked copy or activation")
        day = [(slot, quantity, amount) for stamp, slot, _, quantity, amount in current["contents"]["rows"] if stamp == "2024-01-12"]
        obs.require(day == [(1, 0, 0)], "The first publication after recovery has unexpected contents")
        result["publicationLock"] = True
    if a.stage == "returned-v4":
        obs.require(current == read(a.return_source_receipt)["origin"], "Return changed the original v6")
        returned = inventory(plain(active.with_name("returned-v4")))
        original = read("before-activation")["origin"]["contents"]
        obs.require(returned["head"] == 1 and returned["activation"] is None and returned["format"] == "ANALIZ02"
                    and all(returned["contents"][key] == original[key] for key in ("reports", "settings")), "Returned v4 differs")
        obs.require(a.v6_archive and a.v6_archive.name == "latest-v6.sqlite3", "Missing verified private v6 archive")
        prepared = json.loads(obs.bounded_read(a.v6_archive.with_name("review.json")))["review"]
        obs.require(PureWindowsPath(unprefix(prepared["source"])) == PureWindowsPath(unc)
                    and PureWindowsPath(unprefix(prepared["destination"])) == PureWindowsPath(unc).with_name("returned-v4")
                    and prepared["generation"] == current["head"]
                    and prepared["digest"] == current["generations"][str(current["head"])]["digest"], "Return review does not bind both destinations")
        archived, signatures = obs.read_sqlite_file(a.v6_archive)
        archived = json.loads(json.dumps(archived))
        obs.require(archived.pop("schema") == 6
                    and archived == {key: value for key, value in current["contents"].items() if key != "schema"}, "Archived v6 differs")
        result["returned"] = {"head": returned["head"], "format": returned["format"], "digest": returned["generations"]["1"]["digest"],
                              "v6Archive": signatures}
    with (evidence / (a.stage + ".json")).open("x", encoding="utf-8") as out:
        json.dump(result, out, ensure_ascii=False, indent=2)


if __name__ == "__main__":
    obs.run_observer(main)
