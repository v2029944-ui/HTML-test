"""Read the closed, synthetic personal SQLite and its retained snapshots."""
import argparse
import json
import os
import re
from pathlib import Path
from tempfile import TemporaryDirectory

import observe_recovery as obs
from observe_recovery import plain


def fingerprint(value):
    return obs.digest(json.dumps(value, ensure_ascii=False, sort_keys=True).encode("utf-8"))


def read_database(path):
    wal = path.with_name(path.name + "-wal")
    main = obs.bounded_read(path)
    log = obs.bounded_read(wal) if wal.exists() else b""
    if not log:
        return obs.wire_contents(main)
    # Read the committed state from a private copy. Opening the originals can modify their WAL sidecars.
    with TemporaryDirectory(prefix="f32-personal-observer-") as temp:
        copy = Path(temp) / path.name
        copy.write_bytes(main)
        copy.with_name(wal.name).write_bytes(log)
        return obs.sqlite_contents(copy, replay_wal=True)


def record(contents):
    return {
        "schema": contents["schema"],
        "revision": contents["revision"],
        "reports": fingerprint(contents["reports"]),
        "settings": fingerprint(contents["settings"]),
        "data": fingerprint(contents),
    }


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("stage", choices=("personal-v4", "personal-v6", "personal-return"))
    parser.add_argument("root", type=Path)
    parser.add_argument("nonce")
    parser.add_argument("documents", type=Path)
    args = parser.parse_args()
    root = plain(args.root)
    documents = plain(args.documents)
    obs.require(os.name == "nt" and re.fullmatch("[a-f0-9]{32}", args.nonce)
                and root == Path(os.environ["ProgramData"]) / ("f32-preflight-" + args.nonce)
                and re.fullmatch("f32[0-9a-f]{16}", documents.parent.name)
                and documents.name.casefold() == "documents", "Unexpected personal test location")
    evidence = plain(root / "evidence")
    personal = plain(documents / "Анализ работ")
    live = read_database(personal / "reports.sqlite3")
    result = {"live": record(live), "retained": {}}
    for path in sorted(personal.glob(".analiz-personal-saved-*.sqlite3")):
        result["retained"][path.name] = {**record(read_database(path)), "sha256": obs.digest(obs.bounded_read(path))}
    v4 = next((r for r in live["reports"] if r[1:4] == ("day", "2024-01-05", "2024-01-05")), None)
    obs.require(v4 is not None, "Missing the original legacy report")
    obs.require([(row["count"], row["amount"]) for row in v4[4]["rows"]] == [(1, 50)],
                "Unexpected original legacy values")
    result["legacy"] = fingerprint(v4)
    if args.stage == "personal-v4":
        obs.require(live["schema"] == 4 and len(live["reports"]) == 1 and not result["retained"], "Wrong initial personal state")
    else:
        initial = json.loads(obs.bounded_read(evidence / "personal-v4.json"))
        obs.require(result["legacy"] == initial["legacy"], "The original personal report changed")
        if args.stage == "personal-v6":
            obs.require(live["schema"] == 6 and len(live["reports"]) == 2, "Wrong A/B personal state")
            day = [row for row in live["rows"] if row[0] == "2024-01-06"]
            rows = [(slot, count, amount) for _, slot, _, count, amount in day]
            obs.require(sorted(rows, key=repr) == sorted([(1, 10, 130), (1, 5, None), (2, None, 60)], key=repr),
                        "Personal A replacement or B changed unexpectedly")
            result["total"] = {"amount": 190, "knownCount": 15, "bCount": None}
            obs.original_warning(live)
            obs.require(any(r["schema"] == 4 and r["reports"] == initial["live"]["reports"] for r in result["retained"].values()),
                        "The original v4 archive is missing")
        else:
            v6 = json.loads(obs.bounded_read(evidence / "personal-v6.json"))
            obs.require(live["schema"] == 4 and result["live"]["reports"] == initial["live"]["reports"], "The v4 restore differs")
            obs.require(any(r["data"] == v6["live"]["data"] for r in result["retained"].values()), "The latest v6 archive is missing")
            obs.require(all(result["retained"].get(name) == entry for name, entry in v6["retained"].items()), "Existing archives changed")
    with (evidence / (args.stage + ".json")).open("x", encoding="utf-8") as out:
        json.dump(result, out, ensure_ascii=False)


if __name__ == "__main__":
    obs.run_observer(main)
