from __future__ import annotations

from dataclasses import dataclass
import json
import os
from typing import Literal, TypeGuard


@dataclass(frozen=True)
class Doc:
    id: str
    title: str
    tags: list[str]
    archived: bool


@dataclass
class State:
    seq: int
    docs: dict[str, Doc]
    had_corrupt_tail: bool
    recovered_tmp_raw: str | None


@dataclass(frozen=True)
class _SnapLoad:
    seq: int
    docs: dict[str, Doc]
    recovered_tmp_raw: str | None


@dataclass(frozen=True)
class _WalEntry:
    seq: int
    op: Literal["put", "archive", "delete"]
    id: str
    title: str
    tags: list[str]
    archived: bool


@dataclass(frozen=True)
class CmdOk:
    lines: list[str]
    ok: Literal[True] = True


@dataclass(frozen=True)
class CmdErr:
    error: str
    ok: Literal[False] = False


CmdResult = CmdOk | CmdErr

_MISSING: object = object()


def _is_int(val: object) -> TypeGuard[int]:
    return isinstance(val, int) and not isinstance(val, bool)


def _parse_tags_strict(raw: object) -> list[str] | None:
    if raw is _MISSING:
        return []
    parts: list[str] = []
    if isinstance(raw, str):
        parts = raw.split(",")
    elif isinstance(raw, list):
        for item in raw:
            if not isinstance(item, str):
                return None
            parts.append(item)
    else:
        return None
    cleaned = {s.strip() for s in parts if s.strip()}
    return sorted(cleaned)


def _parse_archived(obj: dict[object, object]) -> bool | None:
    if "archived" not in obj:
        return False
    val = obj["archived"]
    if isinstance(val, bool):
        return val
    return None


def _parse_wal_entry(raw: object) -> _WalEntry | None:
    if not isinstance(raw, dict):
        return None
    seq = raw.get("seq")
    if not _is_int(seq) or seq <= 0:
        return None
    op = raw.get("op")
    if op != "put" and op != "archive" and op != "delete":
        return None
    rec_id = raw.get("id")
    if not isinstance(rec_id, str) or len(rec_id) == 0:
        return None
    if op == "put":
        title = raw.get("title")
        if not isinstance(title, str):
            return None
        tags = _parse_tags_strict(raw.get("tags", _MISSING))
        if tags is None:
            return None
        archived = _parse_archived(raw)
        if archived is None:
            return None
        return _WalEntry(
            seq=seq,
            op="put",
            id=rec_id,
            title=title,
            tags=tags,
            archived=archived,
        )
    return _WalEntry(
        seq=seq,
        op=op,
        id=rec_id,
        title="",
        tags=[],
        archived=False,
    )


def _parse_snapshot_text(raw: str) -> _SnapLoad:
    try:
        parsed: object = json.loads(raw)
    except json.JSONDecodeError as exc:
        raise ValueError("bad_snapshot") from exc
    if not isinstance(parsed, dict):
        raise ValueError("bad_snapshot")
    snap_seq = parsed.get("seq")
    if not _is_int(snap_seq) or snap_seq < 0:
        raise ValueError("bad_snapshot")
    docs: dict[str, Doc] = {}
    records = parsed.get("records", _MISSING)
    if records is not _MISSING:
        if not isinstance(records, list):
            raise ValueError("bad_snapshot")
        for item in records:
            if not isinstance(item, dict):
                raise ValueError("bad_snapshot")
            rec_id = item.get("id")
            if not isinstance(rec_id, str) or len(rec_id) == 0:
                raise ValueError("bad_snapshot")
            raw_title = item.get("title", "")
            if not isinstance(raw_title, str):
                raise ValueError("bad_snapshot")
            tags = _parse_tags_strict(item.get("tags", _MISSING))
            if tags is None:
                raise ValueError("bad_snapshot")
            archived = _parse_archived(item)
            if archived is None:
                raise ValueError("bad_snapshot")
            docs[rec_id] = Doc(id=rec_id, title=raw_title, tags=tags, archived=archived)
    return _SnapLoad(seq=snap_seq, docs=docs, recovered_tmp_raw=None)


def _load_tmp_snapshot(tmp_path: str) -> _SnapLoad:
    try:
        with open(tmp_path, encoding="utf-8") as f:
            tmp_raw = f.read()
    except (OSError, UnicodeDecodeError) as exc:
        raise ValueError("bad_snapshot") from exc
    loaded = _parse_snapshot_text(tmp_raw)
    return _SnapLoad(seq=loaded.seq, docs=loaded.docs, recovered_tmp_raw=tmp_raw)


def _load_snapshot(dir_path: str) -> _SnapLoad:
    snap_path = os.path.join(dir_path, "snapshot.json")
    tmp_path = os.path.join(dir_path, "snapshot.json.tmp")
    if os.path.exists(snap_path):
        try:
            with open(snap_path, encoding="utf-8") as f:
                raw = f.read()
            return _parse_snapshot_text(raw)
        except (OSError, UnicodeDecodeError, ValueError):
            if os.path.exists(tmp_path):
                return _load_tmp_snapshot(tmp_path)
            raise ValueError("bad_snapshot")
    if os.path.exists(tmp_path):
        try:
            return _load_tmp_snapshot(tmp_path)
        except ValueError:
            # Incomplete first snapshot temp file left by a crash: ignore and recover from WAL.
            return _SnapLoad(seq=0, docs={}, recovered_tmp_raw=None)
    return _SnapLoad(seq=0, docs={}, recovered_tmp_raw=None)


def load_state(dir_path: str) -> State:
    snap = _load_snapshot(dir_path)
    docs: dict[str, Doc] = dict(snap.docs)
    snap_seq = snap.seq
    max_seq = snap.seq
    had_corrupt_tail = False

    wal_path = os.path.join(dir_path, "wal.log")
    if os.path.exists(wal_path):
        with open(wal_path, "rb") as f:
            raw_bytes = f.read()
        non_empty: list[str | None] = []
        for line_b in raw_bytes.split(b"\n"):
            if len(line_b) == 0:
                continue
            try:
                text = line_b.decode("utf-8")
            except UnicodeDecodeError:
                non_empty.append(None)
                continue
            trimmed = text.strip()
            if trimmed:
                non_empty.append(trimmed)

        total = len(non_empty)
        for i, line_text in enumerate(non_empty):
            is_last = i == total - 1
            if line_text is None:
                if is_last:
                    had_corrupt_tail = True
                    break
                raise ValueError("corrupt_wal")
            try:
                parsed: object = json.loads(line_text)
            except json.JSONDecodeError:
                if is_last:
                    had_corrupt_tail = True
                    break
                raise ValueError("corrupt_wal")
            entry = _parse_wal_entry(parsed)
            if entry is None:
                if is_last:
                    had_corrupt_tail = True
                    break
                raise ValueError("corrupt_wal")
            if entry.seq > max_seq:
                max_seq = entry.seq
            if entry.seq > snap_seq:
                if entry.op == "put":
                    docs[entry.id] = Doc(
                        id=entry.id,
                        title=entry.title,
                        tags=entry.tags,
                        archived=entry.archived,
                    )
                elif entry.op == "archive":
                    prev = docs.get(entry.id)
                    if prev is not None:
                        docs[entry.id] = Doc(
                            id=prev.id,
                            title=prev.title,
                            tags=prev.tags,
                            archived=True,
                        )
                elif entry.op == "delete":
                    docs.pop(entry.id, None)

    return State(
        seq=max_seq,
        docs=docs,
        had_corrupt_tail=had_corrupt_tail,
        recovered_tmp_raw=snap.recovered_tmp_raw,
    )


def _doc_obj(d: Doc) -> dict[str, object]:
    return {
        "archived": d.archived,
        "id": d.id,
        "tags": d.tags,
        "title": d.title,
        "v": 2,
    }


def _write_snapshot(dir_path: str, st: State) -> int:
    keys = sorted(st.docs.keys())
    records = [_doc_obj(st.docs[k]) for k in keys]
    snap: dict[str, object] = {
        "records": records,
        "schema_version": 2,
        "seq": st.seq,
    }
    payload = json.dumps(snap, sort_keys=True, separators=(",", ":"), ensure_ascii=False) + "\n"
    tmp_path = os.path.join(dir_path, "snapshot.json.tmp")
    snap_path = os.path.join(dir_path, "snapshot.json")

    if st.recovered_tmp_raw is not None:
        with open(snap_path, "w", encoding="utf-8", newline="\n") as f:
            f.write(st.recovered_tmp_raw)
            f.flush()
            os.fsync(f.fileno())

    with open(tmp_path, "w", encoding="utf-8", newline="\n") as f:
        f.write(payload)
        f.flush()
        os.fsync(f.fileno())
    os.replace(tmp_path, snap_path)

    wal_path = os.path.join(dir_path, "wal.log")
    with open(wal_path, "w", encoding="utf-8", newline="\n") as f:
        f.flush()
        os.fsync(f.fileno())
    return len(keys)


def _append_wal(dir_path: str, st: State, payload: dict[str, object]) -> None:
    if st.had_corrupt_tail:
        _write_snapshot(dir_path, st)
    wal_path = os.path.join(dir_path, "wal.log")
    prefix = ""
    if os.path.exists(wal_path):
        with open(wal_path, "rb") as f:
            existing = f.read()
        if len(existing) > 0 and existing[-1] != 10:
            prefix = "\n"
    line = json.dumps(payload, separators=(",", ":"), ensure_ascii=False)
    with open(wal_path, "a", encoding="utf-8", newline="\n") as f:
        f.write(prefix + line + "\n")
        f.flush()
        os.fsync(f.fileno())


def run_cmd(dir_path: str, args: list[str]) -> CmdResult:
    if len(args) == 0:
        return CmdErr(error="missing command")
    os.makedirs(dir_path, exist_ok=True)
    try:
        st = load_state(dir_path)
    except Exception as exc:
        return CmdErr(error=str(exc))

    cmd = args[0]
    if cmd == "put" and len(args) >= 4:
        if len(args[1]) == 0:
            return CmdErr(error="invalid_id")
        next_seq = st.seq + 1
        tags = _parse_tags_strict(args[3])
        if tags is None:
            tags = []
        _append_wal(
            dir_path,
            st,
            {
                "seq": next_seq,
                "op": "put",
                "v": 2,
                "id": args[1],
                "title": args[2],
                "tags": tags,
                "archived": False,
            },
        )
        return CmdOk(lines=[f"OK seq={next_seq}"])

    if cmd == "archive" and len(args) >= 2:
        if len(args[1]) == 0 or args[1] not in st.docs:
            return CmdErr(error="not_found")
        next_seq = st.seq + 1
        _append_wal(
            dir_path,
            st,
            {"seq": next_seq, "op": "archive", "v": 2, "id": args[1]},
        )
        return CmdOk(lines=[f"OK seq={next_seq}"])

    if cmd == "delete" and len(args) >= 2:
        if len(args[1]) == 0:
            return CmdErr(error="invalid_id")
        next_seq = st.seq + 1
        _append_wal(
            dir_path,
            st,
            {"seq": next_seq, "op": "delete", "v": 2, "id": args[1]},
        )
        return CmdOk(lines=[f"OK seq={next_seq}"])

    if cmd == "get" and len(args) >= 2:
        d = st.docs.get(args[1])
        if d is None:
            return CmdOk(lines=["NOT_FOUND"])
        out = json.dumps(_doc_obj(d), sort_keys=True, separators=(",", ":"), ensure_ascii=False)
        return CmdOk(lines=[out])

    if cmd == "list":
        keys = sorted(st.docs.keys())
        if len(keys) == 0:
            return CmdOk(lines=["EMPTY"])
        lines: list[str] = []
        for k in keys:
            d = st.docs[k]
            archived_str = "true" if d.archived else "false"
            lines.append(f"{d.id}|{d.title}|{','.join(d.tags)}|archived={archived_str}|v=2")
        return CmdOk(lines=lines)

    if cmd == "migrate":
        count = _write_snapshot(dir_path, st)
        return CmdOk(lines=[f"MIGRATED {count} seq={st.seq}"])

    if cmd == "compact":
        count = _write_snapshot(dir_path, st)
        return CmdOk(lines=[f"COMPACTED {count} seq={st.seq}"])

    return CmdErr(error=f"unsupported command: {cmd}")
