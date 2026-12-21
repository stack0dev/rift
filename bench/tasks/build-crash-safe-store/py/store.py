from __future__ import annotations

from dataclasses import dataclass
import json
import os
from typing import Literal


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


@dataclass(frozen=True)
class CmdOk:
    lines: list[str]
    ok: Literal[True] = True


@dataclass(frozen=True)
class CmdErr:
    error: str
    ok: Literal[False] = False


CmdResult = CmdOk | CmdErr


def normalize_tags_csv(raw: str) -> list[str]:
    return [part.strip() for part in raw.split(",") if part.strip()]


def load_state(dir_path: str) -> State:
    docs: dict[str, Doc] = {}
    seq = 0
    snap_path = os.path.join(dir_path, "snapshot.json")
    if os.path.exists(snap_path):
        with open(snap_path, encoding="utf-8") as f:
            obj: object = json.loads(f.read())
        if not isinstance(obj, dict):
            raise ValueError("bad snapshot")
        raw_seq = obj.get("seq", 0)
        if isinstance(raw_seq, int) and not isinstance(raw_seq, bool):
            seq = raw_seq
        raw_records = obj.get("records", [])
        if isinstance(raw_records, list):
            for r in raw_records:
                if not isinstance(r, dict):
                    continue
                raw_tags = r.get("tags")
                if not isinstance(raw_tags, list):
                    raise ValueError("expected tags array")
                tags: list[str] = [str(t) for t in raw_tags]
                rec_id = str(r.get("id", ""))
                title = str(r.get("title", ""))
                archived = bool(r.get("archived", False))
                docs[rec_id] = Doc(id=rec_id, title=title, tags=tags, archived=archived)

    wal_path = os.path.join(dir_path, "wal.log")
    if os.path.exists(wal_path):
        with open(wal_path, encoding="utf-8") as f:
            raw_wal = f.read()
        for line in raw_wal.split("\n"):
            trimmed = line.strip()
            if not trimmed:
                continue
            entry: object = json.loads(trimmed)
            if not isinstance(entry, dict):
                raise ValueError("corrupt_wal")
            entry_seq = entry.get("seq")
            if isinstance(entry_seq, int) and not isinstance(entry_seq, bool) and entry_seq > seq:
                seq = entry_seq
            op = entry.get("op")
            entry_id = str(entry.get("id", ""))
            if op == "put":
                raw_entry_tags = entry.get("tags")
                tags_list: list[str] = (
                    [str(t) for t in raw_entry_tags]
                    if isinstance(raw_entry_tags, list)
                    else []
                )
                docs[entry_id] = Doc(
                    id=entry_id,
                    title=str(entry.get("title", "")),
                    tags=tags_list,
                    archived=bool(entry.get("archived", False)),
                )
            elif op == "delete":
                docs.pop(entry_id, None)

    return State(seq=seq, docs=docs)


def doc_json(d: Doc) -> str:
    return json.dumps(
        {"archived": d.archived, "id": d.id, "tags": d.tags, "title": d.title, "v": 2},
        sort_keys=True,
        separators=(",", ":"),
        ensure_ascii=False,
    )


def run_cmd(dir_path: str, args: list[str]) -> CmdResult:
    if len(args) == 0:
        return CmdErr(error="missing command")
    try:
        st = load_state(dir_path)
    except Exception as exc:
        return CmdErr(error=str(exc))

    cmd = args[0]
    if cmd == "put" and len(args) >= 4:
        next_seq = st.seq + 1
        tags = normalize_tags_csv(args[3])
        payload = {
            "seq": next_seq,
            "op": "put",
            "v": 2,
            "id": args[1],
            "title": args[2],
            "tags": tags,
            "archived": False,
        }
        try:
            with open(os.path.join(dir_path, "wal.log"), "a", encoding="utf-8", newline="\n") as f:
                f.write(json.dumps(payload, separators=(",", ":"), ensure_ascii=False) + "\n")
        except OSError as exc:
            return CmdErr(error=str(exc))
        return CmdOk(lines=[f"OK seq={next_seq}"])

    if cmd == "get" and len(args) >= 2:
        d = st.docs.get(args[1])
        return CmdOk(lines=[doc_json(d) if d is not None else "NOT_FOUND"])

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

    return CmdErr(error=f"unsupported command: {cmd}")
