"""Stock F-32 lab observer. Reads only an explicitly named synthetic share."""
import argparse
from contextlib import closing
import hashlib
import json
import os
from pathlib import Path, PureWindowsPath
import re
import sqlite3
import sys
from tempfile import TemporaryDirectory
import traceback
from xml.sax.saxutils import escape
from zipfile import ZIP_DEFLATED, ZipFile

LIMIT = 32 * 1024 * 1024
NAME = re.compile(r"analiz-generation-([0-9]{20})\.snapshot")
MARKER = "analiz-generation-format.snapshot"
REQUIRED = ".analiz-parts-retention-required"
CONTROL = ".analiz-parts-retention-control"
SHA = "[0-9a-f]{64}"


def require(ok, message):
    if not ok:
        raise ValueError(message)


def plain(path):
    attrs = getattr(path.lstat(), "st_file_attributes", 0)
    require(path.is_dir() and not path.is_symlink() and not attrs & 0x400, "Unexpected runner directory")
    return path


def bounded_read(path):
    attrs = getattr(path.lstat(), "st_file_attributes", 0)
    require(path.is_file() and not path.is_symlink() and not (attrs & 0x400),
            f"Not a regular lab file: {path.name}")
    with path.open("rb") as src:
        data = src.read(LIMIT + 1)
    require(len(data) <= LIMIT, f"Fixture exceeded size limit: {path.name}")
    return data


def digest(data):
    return hashlib.sha256(data).hexdigest()


def snapshot(data, generation):
    magic, claim = data[:8], data[8:40]
    extra = {b"ANALIZ02": 0, b"ANALIZ04": 40, b"ANALIZR2": 40}
    require(magic in extra and len(data) > 40 + extra[magic], "Invalid snapshot framing")
    parent = data[40:40 + extra[magic]]
    if parent:
        require(int.from_bytes(parent[:8], "little") + 1 == generation, "Unexpected parent number")
    payload = data[40 + extra[magic]:]
    prefix = magic + parent if parent else b""
    require(digest(prefix + payload) == claim.hex(), "Snapshot payload digest mismatch")
    return magic.decode(), claim.hex(), payload


def sqlite_contents(path, *, replay_wal=False):
    flags = "?mode=ro" if replay_wal else "?mode=ro&immutable=1"
    with closing(sqlite3.connect(path.resolve().as_uri() + flags, uri=True)) as db:
        require(db.execute("pragma integrity_check").fetchone() == ("ok",), "SQLite integrity failure")
        has_parts = db.execute(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name='daily_report_part_rows'"
        ).fetchone()
        revision = db.execute("SELECT revision FROM storage_revision").fetchone()[0]
        reports = [(i, k, first, last, json.loads(data)) for i, k, first, last, data in db.execute(
            "SELECT id,report_type,period_start,period_end,json FROM reports ORDER BY id"
        )]
        settings = db.execute("SELECT json FROM kv WHERE name='settings'").fetchone()
        sources, rows, issues = [], [], []
        if has_parts:
            sources = db.execute("SELECT id,slot,name FROM report_data_sources ORDER BY slot").fetchall()
            rows = db.execute(
                "SELECT r.day,s.slot,r.work,r.count,r.amount FROM daily_report_part_rows r "
                "JOIN report_data_sources s ON r.source_id=s.id ORDER BY r.day,s.slot,r.row_no"
            ).fetchall()
            issues = [(d, slot, json.loads(value)) for d, slot, value in db.execute(
                "SELECT q.day,s.slot,q.issues FROM daily_report_part_quality q "
                "JOIN report_data_sources s ON s.id=q.source_id ORDER BY q.day,s.slot"
            )]
        return dict(revision=revision, reports=reports, issues=issues,
                    settings=json.loads(settings[0]) if settings else None, sources=sources, rows=rows,
                    schema=db.execute("PRAGMA user_version").fetchone()[0], parts=bool(has_parts))


def wire_contents(payload):
    with TemporaryDirectory(prefix="f32-observer-") as temp:
        db = Path(temp) / "wire.sqlite3"
        db.write_bytes(payload)
        return sqlite_contents(db)


def read_sqlite_file(path):
    main = bounded_read(path)
    wal = path.with_name(path.name + "-wal")
    log = bounded_read(wal) if wal.exists() else b""
    signatures = {"sha256": digest(main)}
    if not log:
        return wire_contents(main), signatures
    # Read the committed state from a private copy without opening or rewriting the originals.
    with TemporaryDirectory(prefix="f32-sqlite-observer-") as temp:
        copy = Path(temp) / path.name
        copy.write_bytes(main)
        copy.with_name(wal.name).write_bytes(log)
        signatures["walSha256"] = digest(log)
        return sqlite_contents(copy, replay_wal=True), signatures


def run_observer(main):
    try:
        main()
    except Exception as error:
        names = {"observe_recovery.py", "stock-personal-observer.py", "stock-matrix-observer.py"}
        frames = [(Path(frame.filename).name, frame.lineno) for frame in traceback.extract_tb(error.__traceback__)
                  if Path(frame.filename).name in names]
        receipt = {"type": type(error).__name__, "frames": frames[-8:]}
        if isinstance(error, OSError):
            receipt.update(errno=error.errno, winerror=getattr(error, "winerror", None))
        if isinstance(error, sqlite3.Error):
            receipt["code"] = getattr(error, "sqlite_errorname", None)
        message = str(error)
        if isinstance(error, ValueError) and re.fullmatch(r"[A-Za-z0-9 ,._()+-]{1,140}", message):
            receipt["check"] = message
        print(json.dumps(receipt), flush=True)
        sys.exit(1)


def inventory(folder):
    files, generations = {}, {}
    paths = sorted(folder.iterdir())
    require(all(p.is_file() and not p.is_symlink() for p in paths), "Unexpected directory, link or transient stage")
    for p in paths:
        if p.name == ".analiz-publication.lock":
            continue
        data = bounded_read(p)
        files[p.name] = {"sha256": digest(data), "bytes": len(data)}
        match = NAME.fullmatch(p.name)
        if match:
            n = int(match[1])
            require(n > 0, "Zero generation")
            magic, claim, _ = snapshot(data, n)
            generations[n] = {"format": magic, "digest": claim, **files[p.name]}
    require(generations, "No published snapshot")
    head = max(generations)
    latest = bounded_read(folder / f"analiz-generation-{head:020}.snapshot")
    require(digest(latest) == generations[head]["sha256"], "Share changed during capture")
    head_format, _, payload = snapshot(latest, head)
    contents = wire_contents(payload)
    # Shared snapshots carry transport tables, not the application SQLite schema version.
    require(contents["schema"] == 0 and contents["parts"] == (head_format in {"ANALIZ04", "ANALIZR2"}),
            "Shared tables do not match the published snapshot format")
    if MARKER in files:
        marker = bounded_read(folder / MARKER)
        require(len(marker) == 80 and marker[:8] == b"ANALIZ04", "Invalid activation marker")
        first = int.from_bytes(marker[40:48], "little") + 1
        require(first in generations and first - 1 in generations, "Missing v4/v6 activation anchor")
        require(marker[8:40].hex() == generations[first]["digest"], "Marker differs from activation")
        require(marker[48:80].hex() == generations[first - 1]["digest"], "Marker differs from v4 basis")
        require(REQUIRED in files and CONTROL in files, "Managed retention proof absent")
    else:
        first = None
    require(sorted(p.name for p in folder.iterdir()) == sorted(p.name for p in paths), "Share changed during capture")
    return {"head": head, "format": head_format, "activation": first, "files": files,
            "generations": {str(k): v for k,v in generations.items()},
            "contents": contents}


def lab_path(value, token, leaf):
    win = PureWindowsPath(value)
    require(os.name == "nt" and win.drive.startswith("\\\\") and not win.drive.startswith("\\\\?"),
            "Supply a normal UNC path on Windows")
    require(tuple(win.parts[1:]) == (f"f32-{token}", leaf), "Outside the named disposable lab child")
    path = Path(value)
    for parent in (path, path.parent):
        attrs = getattr(parent.lstat(), "st_file_attributes", 0)
        require(parent.is_dir() and not parent.is_symlink() and not (attrs & 0x400),
                "Disposable child must be a plain directory")
    return path


def fixture(directory, organization):
    require(organization.strip() and len(organization) <= 80, "Provide the exact synthetic unit name")
    directory.mkdir(exist_ok=False)
    books = {
        "legacy-Jan05": [(organization, 1, 50), ("Контрольная старая работа", 1, 50)],
        "A-before-Jan06": [(organization, 15, None), ("Монтаж", 10, 100), ("Монтаж", 5, None)],
        "A-Jan06": [(organization, 15, None), ("Монтаж", 10, 130), ("Монтаж", 5, None)],
        "B-Jan06": [(organization, 0, 60), ("Монтаж", None, 60)],
        "B-Jan07": [(organization, 0, 60), ("Монтаж", None, 60)],
        "A-Jan08": [(organization, 0, 0), ("Монтаж", 0, 0)],
        "A-Jan12": [(organization, 0, 0), ("Контроль восстановления", 0, 0)],
    }
    for day, amount in [(9, 25), (10, 26), (11, 27)]:
        books[f"B-Jan{day:02d}"] = [(organization, 2, amount), ("Монтаж", 2, amount)]
    for name, rows in books.items():
        xml = []
        for n, row in enumerate([("Работа","Количество","Сумма"), *rows], 1):
            cells = []
            for column, value in zip("ABC", row):
                if value is None:
                    continue
                cells.append(f'<c r="{column}{n}" t="inlineStr"><is><t>{escape(str(value))}</t></is></c>')
            xml.append(f'<row r="{n}">{"".join(cells)}</row>')
        with ZipFile(directory / (name + ".xlsx"), "x", ZIP_DEFLATED) as book:
            book.writestr("xl/worksheets/sheet1.xml", "<worksheet><sheetData>" + "".join(xml) + "</sheetData></worksheet>")
            book.writestr("xl/workbook.xml",
                '<workbook xmlns:r="r"><sheets><sheet name="Отчёт" r:id="r1"/></sheets></workbook>')
            book.writestr("xl/_rels/workbook.xml.rels",
                '<Relationships><Relationship Id="r1" Target="worksheets/sheet1.xml"/></Relationships>')


def known_rows(contents):
    expected = {
        "2024-01-06": [(1, 5, None), (1, 10, 130), (2, None, 60)],
        "2024-01-07": [(2, None, 60)],
        "2024-01-08": [(1, 0, 0)],
    }
    for day, rows in expected.items():
        actual = [(slot, count, amount) for stamp, slot, _, count, amount in contents["rows"] if stamp == day]
        require(sorted(actual, key=repr) == sorted(rows, key=repr), f"Raw rows changed for {day}: {actual}")
    day = [r for r in contents["rows"] if r[0] == "2024-01-06"]
    return {"knownCount": sum(r[3] for r in day if r[3] is not None),
            "knownAmount": sum(r[4] for r in day if r[4] is not None)}


def original_warning(contents):
    matching = [issues for day, slot, issues in contents["issues"] if day == "2024-01-06" and slot == 2]
    require(len(matching) == 1 and "Количество не указано" in json.dumps(matching[0], ensure_ascii=False),
            "Missing original quantity warning for B on January 6")
    return matching[0]


def compare_removed_client(before, current, pins):
    require(before["pins"] == pins and before["stage"] == "b-offline",
            "Missing same-build B baseline")
    old, new = before["origin"], current["origin"]
    old_head = str(old["head"])
    require(old["head"] < new["head"] and old_head not in new["generations"],
            "B's confirmed generation still exists or head did not advance")
    require(original_warning(old["contents"]) == original_warning(new["contents"]),
            "B's original persisted warning changed")
    return dict(removedGeneration=old["head"], digest=old["generations"][old_head]["digest"],
                warning=original_warning(new["contents"]))


def standalone_backup(path, token, schema):
    require(path.is_absolute() and f"f32-{token}" in path.parts and not path.drive.startswith("\\"),
            "Use an explicit local standalone backup below the named lab folder")
    require(not any(path.with_name(path.name + suffix).exists() for suffix in ("-wal", "-shm")),
            "Backup has WAL sidecars; use the ordinary verified-copy output")
    data = bounded_read(path)
    result = wire_contents(data)
    require(result["schema"] == schema, "Unexpected backup schema")
    return {"sha256": digest(data), "contents": result}


def main():
    p = argparse.ArgumentParser()
    modes = p.add_subparsers(dest="mode", required=True)
    make = modes.add_parser("fixtures")
    make.add_argument("directory", type=Path)
    make.add_argument("organization")
    observe = modes.add_parser("observe")
    for key in ("run-id","origin","build-sha","installer-sha","installed-sha","stage"):
        observe.add_argument("--"+key, required=True)
    observe.add_argument("--output", type=Path, required=True)
    observe.add_argument("--returned")
    observe.add_argument("--v4", type=Path)
    observe.add_argument("--v6", type=Path)
    for key in ("pruned-from","unchanged-from","b-offline-from"):
        observe.add_argument("--"+key, type=Path)
    args = p.parse_args()
    if args.mode == "fixtures":
        fixture(args.directory, args.organization)
        return
    require(re.fullmatch(r"[0-9a-f]{8,32}", args.run_id), "Invalid disposable lab ID")
    require(re.fullmatch(r"[0-9a-f]{40}", args.build_sha)
            and re.fullmatch(SHA,args.installer_sha) and re.fullmatch(SHA,args.installed_sha), "Invalid artifact pins")
    if args.stage == "pruned":
        require(args.pruned_from is not None, "Compare to a pre-prune capture")
    if args.stage == "returned":
        require(args.returned and args.unchanged_from, "Require a separate folder and the pinned original capture")
    if args.stage == "b-resumed":
        require(args.b_offline_from and args.unchanged_from,
                "B-resumed requires the B-offline and post-prune baselines")
    pins = dict(build=args.build_sha, setup=args.installer_sha, installed=args.installed_sha, run=args.run_id)
    original = inventory(lab_path(args.origin, args.run_id, "active"))
    result = {"stage":args.stage, "pins":pins, "origin":original}
    if args.stage in {"before-prune","pruned","replay","returned","b-offline","b-resumed"}:
        result["ab"] = known_rows(original["contents"])
        require(result["ab"] == {"knownCount":15, "knownAmount":190}, "Unexpected available totals")
    if args.stage == "b-offline":
        result["originalWarningB"] = original_warning(original["contents"])
    if args.b_offline_from:
        previous_b = json.loads(args.b_offline_from.read_text(encoding="utf-8"))
        result["resumedBReference"] = compare_removed_client(previous_b, result, pins)
    if args.pruned_from:
        before = json.loads(args.pruned_from.read_text(encoding="utf-8"))
        require(before["pins"] == pins, "Artifact/profile evidence mismatch")
        old, new = before["origin"], original
        require(old["head"] == new["head"] and old["activation"] == new["activation"], "Pruning changed head/activation")
        require(new["activation"] is not None, "Expected an activated share")
        previous = sorted(map(int, old["generations"]))
        keep = {n for n in previous if n <= new["activation"]} | set(previous[-3:])
        require(set(map(int,new["generations"])) == keep, "Unexpected retained generations")
        removed = set(old["generations"]) - set(new["generations"])
        require(removed and all(old["generations"][k] == v for k,v in new["generations"].items()),
                "No real deletion or a retained snapshot changed")
        require(old["files"][MARKER] == new["files"][MARKER], "Marker changed")
        result["removed"] = sorted(map(int,removed))
        result["removedBytes"] = sum(old["generations"][k]["bytes"] for k in removed)
    if args.v4:
        result["v4"] = standalone_backup(args.v4, args.run_id, 4)
    if args.v6:
        result["v6"] = standalone_backup(args.v6, args.run_id, 6)
        v6, live = result["v6"]["contents"], original["contents"]
        for key in ("reports","settings","revision","sources","rows","issues"):
            require(v6[key] == live[key], f"v6 backup differs from the pinned origin: {key}")
    if args.returned:
        require(args.v4 is not None and args.v6 is not None, "Supply both independent verified backup copies")
        returned = inventory(lab_path(args.returned, args.run_id, "returned"))
        require(returned["activation"] is None and returned["head"] == 1, "Not the initial independent v4 share")
        require(returned["generations"]["1"]["format"] == "ANALIZ02", "Unexpected v4 wire")
        for key in ("reports","settings","revision"):
            require(returned["contents"][key] == result["v4"]["contents"][key], f"Returned v4 mismatch: {key}")
        result["returned"] = returned
    if args.unchanged_from:
        before = json.loads(args.unchanged_from.read_text(encoding="utf-8"))
        require(before["pins"] == pins and before["origin"]["files"] == original["files"],
                "The original share changed")
    with args.output.open("x",encoding="utf-8") as out:
        json.dump(result,out,ensure_ascii=False,indent=2)
        out.write("\n")


if __name__ == "__main__":
    main()
