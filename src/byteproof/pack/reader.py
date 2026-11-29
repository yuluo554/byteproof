"""真实工件的只读装载器（R2.1a）：标准库 ``zipfile``，wheel / zip 两种容器。

只做三件事：**读字节**、**抽容器事实**、**核 RECORD**。不判缺陷、不决定验收结论
（那是器官与 profile 的事），不修改工件。

只读门：读取前后各算一次整件 sha256，必须相等；不等即契约违约（退出码 3）。
未覆盖区域必须显式登记（``unread_regions`` / ``unsupported``），不得用空结果冒充通过。
"""

from __future__ import annotations

import base64
import hashlib
import platform
import re
import stat
import sys
import zipfile
from pathlib import Path

from .contract import ContractBreach, InputInvalid

#: 本批读取器支持的容器（tar/tar.gz 属 R2.1b+，不在本批冒充已读）。
SUPPORTED_FORMATS = ("wheel", "zip")

#: 读取上限缺省值（与 R2.0 manifest 示例一致）：超限即 incomplete。
DEFAULT_LIMITS = {"max_entries": 10000, "max_entry_bytes": 64 * 1024 * 1024, "max_total_bytes": 256 * 1024 * 1024}

READER_ID = "python-zipfile"

EMPTY_SHA256 = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
_RECORD_RE = re.compile(r"^[^/]+\.dist-info/RECORD$")
_COMPRESSION_NAMES = {0: "stored", 8: "deflate", 12: "bzip2", 14: "lzma"}
_CHUNK = 1 << 20


def detect_format(filename: str):
    """按扩展名判定容器格式；判不出返回 ``None``。"""
    lowered = filename.lower()
    if lowered.endswith(".whl"):
        return "wheel"
    if lowered.endswith(".zip"):
        return "zip"
    if lowered.endswith(".tar.gz") or lowered.endswith(".tgz"):
        return "tar.gz"
    if lowered.endswith(".tar"):
        return "tar"
    return None


def file_sha256(path: str) -> str:
    hasher = hashlib.sha256()
    with Path(path).open("rb") as handle:
        for chunk in iter(lambda: handle.read(_CHUNK), b""):
            hasher.update(chunk)
    return hasher.hexdigest()


def _compression_name(compress_type: int) -> str:
    return _COMPRESSION_NAMES.get(compress_type, "unknown-%d" % compress_type)


def _mtime_string(date_time) -> str:
    year, month, day, hour, minute, second = tuple(date_time)[:6]
    return "%04d-%02d-%02dT%02d:%02d:%02d" % (year, month, day, hour, minute, second)


def entry_facts(info: zipfile.ZipInfo) -> dict:
    """条目级容器事实（R2.0 manifest 示例的同一组键）。"""
    return {
        "zip.compress_type": _compression_name(info.compress_type),
        "zip.compress_size": info.compress_size,
        "zip.crc32": "%08x" % info.CRC,
        "zip.create_system": info.create_system,
        "zip.external_attr": "%08x" % info.external_attr,
        "zip.flag_bits": info.flag_bits,
        "zip.mtime": _mtime_string(info.date_time),
    }


def _kind_of(name: str, info: zipfile.ZipInfo) -> str:
    if name.endswith("/"):
        return "dir"
    mode = info.external_attr >> 16
    return "symlink" if stat.S_ISLNK(mode) else "file"


def _unsafe_path(path: str) -> bool:
    candidate = path[:-1] if path.endswith("/") else path
    if not candidate:
        return True
    if candidate.startswith("/") or "\\" in candidate or ":" in candidate:
        return True
    return any(segment in ("", ".", "..") for segment in candidate.split("/"))


def _read_member(archive: zipfile.ZipFile, info: zipfile.ZipInfo, max_bytes: int):
    """有界读取：超过 ``max_bytes`` 就停下（防解压炸弹），返回 ``(data, actual_size)``。"""
    chunks = []
    size = 0
    with archive.open(info) as stream:
        while True:
            chunk = stream.read(_CHUNK)
            if not chunk:
                break
            size += len(chunk)
            if size > max_bytes:
                return None, size
            chunks.append(chunk)
    return b"".join(chunks), size


def read_entries(path: str, limits: dict | None = None) -> dict:
    """只读装载一个 wheel/zip，返回条目（含原始字节）、容器事实与覆盖区域。"""
    limits = dict(limits or DEFAULT_LIMITS)
    filename = Path(path).name
    fmt = detect_format(filename)
    if fmt is None:
        raise InputInvalid("无法按文件名判定工件格式（支持 .whl/.zip）：%s" % filename)
    if fmt not in SUPPORTED_FORMATS:
        raise InputInvalid("本批读取器只支持 wheel/zip；%s 读取器属 R2.1b+" % fmt)
    source = Path(path)
    if not source.is_file():
        raise InputInvalid("工件不存在或不是文件：%s" % path)
    size_bytes = source.stat().st_size
    if size_bytes < 1:
        raise InputInvalid("工件为空文件：%s" % path)

    sha_before = file_sha256(str(source))
    entries = []
    unread = []
    unsupported = []
    compression_counts = {}
    total_bytes_read = 0
    entries_total = 0
    total_budget_hit = False
    seen_paths = set()

    try:
        archive = zipfile.ZipFile(str(source), "r")
    except (zipfile.BadZipFile, OSError, ValueError) as exc:
        raise InputInvalid("工件不是可读 zip/wheel 容器：%s" % exc)

    with archive:
        infos = archive.infolist()
        entries_total = len(infos)
        if entries_total > limits["max_entries"]:
            unsupported.append({"kind": "entries_over_limit", "detail": "entries_total=%d > max_entries=%d" % (entries_total, limits["max_entries"])})
        for index, info in enumerate(infos):
            raw_name = info.filename
            if _unsafe_path(raw_name):
                unsupported.append({"kind": "unsafe_entry_path", "path": raw_name})
                continue
            entry_path = raw_name[:-1] if raw_name.endswith("/") else raw_name
            if entry_path in seen_paths:
                unsupported.append({"kind": "duplicate_entry_path", "path": entry_path})
                continue
            seen_paths.add(entry_path)
            kind = _kind_of(raw_name, info)
            compression = _compression_name(info.compress_type)
            compression_counts[compression] = compression_counts.get(compression, 0) + 1
            if total_budget_hit:
                unread.append({"kind": "total_over_budget", "path": entry_path, "detail": "读取已超 max_total_bytes"})
                continue
            if entries_total > limits["max_entries"]:
                unread.append({"kind": "entries_over_limit", "path": entry_path, "detail": "entries_total 超 max_entries"})
                continue
            if info.flag_bits & 0x1:
                unsupported.append({"kind": "encrypted_entry", "path": entry_path})
                continue
            if info.compress_type not in _COMPRESSION_NAMES:
                unsupported.append({"kind": "unknown_compression", "path": entry_path, "detail": compression})
                continue
            if kind != "dir" and info.file_size > limits["max_entry_bytes"]:
                unread.append({"kind": "entry_over_limit", "path": entry_path, "detail": "declared=%d > max_entry_bytes=%d" % (info.file_size, limits["max_entry_bytes"])})
                continue
            if kind != "dir" and total_bytes_read + info.file_size > limits["max_total_bytes"]:
                total_budget_hit = True
                unread.append({"kind": "total_over_budget", "path": entry_path, "detail": "declared 超过 max_total_bytes"})
                continue
            if kind == "dir":
                data, actual = b"", 0
            else:
                try:
                    data, actual = _read_member(archive, info, limits["max_entry_bytes"])
                except Exception as exc:  # 解码/CRC/加密的实现差异一律登记为未读区域
                    unread.append({"kind": "read_error", "path": entry_path, "detail": "%s: %s" % (type(exc).__name__, exc)})
                    continue
                if data is None:
                    unread.append({"kind": "entry_over_limit", "path": entry_path, "detail": "actual > max_entry_bytes=%d" % limits["max_entry_bytes"]})
                    continue
                if total_bytes_read + actual > limits["max_total_bytes"]:
                    total_budget_hit = True
                    unread.append({"kind": "total_over_budget", "path": entry_path, "detail": "actual 超过 max_total_bytes"})
                    continue
            total_bytes_read += actual
            entries.append(
                {
                    "path": entry_path,
                    "kind": kind,
                    "index": index,
                    "size_bytes": actual,
                    "sha256": EMPTY_SHA256 if kind == "dir" else hashlib.sha256(data).hexdigest(),
                    "data": data,
                    "facts": entry_facts(info),
                }
            )

    entries.sort(key=lambda item: item["path"].encode("utf-8"))

    record = None
    if fmt == "wheel":
        record = verify_record(entries)
        for mismatch in record["wheel.record_mismatches"]:
            unread.append({"kind": "record_mismatch", "path": mismatch.get("path") or "<record>", "detail": mismatch["reason"]})

    sha_after = file_sha256(str(source))
    if sha_after != sha_before:
        raise ContractBreach("读取期间工件字节发生变化（只读门失败）：%s != %s" % (sha_before, sha_after))

    coverage_complete = (
        not unread
        and not unsupported
        and len(entries) == entries_total
        and (fmt != "wheel" or (record is not None and record["wheel.record_verified"]))
    )
    return {
        "format": fmt,
        "filename": filename,
        "size_bytes": size_bytes,
        "sha256": sha_before,
        "sha256_after": sha_after,
        "entries_total": entries_total,
        "entries": entries,
        "unread_regions": unread,
        "unsupported": unsupported,
        "compression_counts": compression_counts,
        "uncompressed_bytes_read": total_bytes_read,
        "record": record,
        "coverage_status": "complete" if coverage_complete else "incomplete",
        "limits": limits,
    }


def verify_record(entries) -> dict:
    """按 ``<dist-info>/RECORD`` 逐行核对 sha256/size；返回工件级格式事实。"""
    by_path = {entry["path"]: entry for entry in entries}
    record_paths = [path for path in by_path if _RECORD_RE.match(path)]
    mismatches = []
    rows = 0
    if len(record_paths) != 1:
        reason = "record_missing" if not record_paths else "record_multiple"
        return {
            "wheel.record_rows": 0,
            "wheel.record_verified": False,
            "wheel.record_mismatches": [{"path": "<record>", "reason": reason}],
        }
    record_path = record_paths[0]
    dist_info = record_path.split("/", 1)[0]
    raw = by_path[record_path]["data"]
    try:
        text = raw.decode("utf-8")
    except UnicodeDecodeError:
        return {
            "wheel.dist_info": dist_info,
            "wheel.record_path": record_path,
            "wheel.record_rows": 0,
            "wheel.record_verified": False,
            "wheel.record_mismatches": [{"path": record_path, "reason": "record_undecodable"}],
        }

    seen_rows = set()
    for row in _csv_rows(text):
        if not row:
            continue
        rows += 1
        if len(row) < 3:
            mismatches.append({"path": row[0] or record_path, "reason": "row_malformed"})
            continue
        row_path, hash_field, size_field = row[0], row[1], row[2]
        if row_path in seen_rows:
            mismatches.append({"path": row_path, "reason": "row_duplicate_path"})
            continue
        seen_rows.add(row_path)
        entry = by_path.get(row_path)
        if entry is None:
            mismatches.append({"path": row_path, "reason": "row_path_missing"})
            continue
        if not hash_field and not size_field:
            # RECORD 自身那一行按规范不带哈希/长度；其它行缺哈希就是缺陷。
            if row_path != record_path:
                mismatches.append({"path": row_path, "reason": "row_hash_missing"})
            continue
        if not hash_field.startswith("sha256="):
            mismatches.append({"path": row_path, "reason": "row_hash_unsupported"})
            continue
        expected = hash_field[len("sha256=") :].rstrip("=")
        actual = base64.urlsafe_b64encode(bytes.fromhex(entry["sha256"])).decode("ascii").rstrip("=")
        if expected != actual:
            mismatches.append({"path": row_path, "reason": "row_hash_mismatch"})
            continue
        try:
            declared_size = int(size_field)
        except ValueError:
            mismatches.append({"path": row_path, "reason": "row_size_malformed"})
            continue
        if declared_size != entry["size_bytes"]:
            mismatches.append({"path": row_path, "reason": "row_size_mismatch"})
    for path, entry in by_path.items():
        if entry["kind"] != "file":
            continue
        if path not in seen_rows:
            mismatches.append({"path": path, "reason": "entry_not_in_record"})
    return {
        "wheel.dist_info": dist_info,
        "wheel.record_path": record_path,
        "wheel.record_rows": rows,
        "wheel.record_verified": not mismatches,
        "wheel.record_mismatches": mismatches,
    }


def _csv_rows(text: str):
    import csv
    import io

    reader = csv.reader(io.StringIO(text))
    for row in reader:
        if not row or all(not cell.strip() for cell in row):
            continue
        yield [cell.strip() for cell in row]


def reader_identity(sha_before: str, sha_after: str) -> dict:
    return {
        "id": READER_ID,
        "version": "%d.%d.%d" % tuple(sys.version_info[:3]),
        "implementation": platform.python_implementation(),
        "mode": "read-only",
        "artifact_sha256_before": sha_before,
        "artifact_sha256_after": sha_after,
        "artifact_unchanged": True,
    }


def build_manifest(reading: dict, delivery_id: str, source_label: str | None, build_command: str | None) -> dict:
    """把一次真实读取组装成 ``artifact-manifest``（条目按 path UTF-8 字节序、规范 id）。"""
    fmt = reading["format"]
    artifact_sha = reading["sha256"]
    format_facts = {
        "zip.entry_count": reading["entries_total"],
        "zip.compression_counts": dict(sorted(reading["compression_counts"].items())),
    }
    if reading["record"] is not None:
        format_facts.update(reading["record"])
    entries = [
        {
            "id": "%s:%s!/%s" % (fmt, artifact_sha, entry["path"]),
            "path": entry["path"],
            "kind": entry["kind"],
            "size_bytes": entry["size_bytes"],
            "sha256": entry["sha256"],
            "facts": dict(entry["facts"]),
        }
        for entry in reading["entries"]
    ]
    return {
        "schema": "byteproof.r2.manifest/1",
        "delivery_id": delivery_id,
        "real_artifact": True,
        "derived_from": {
            "source": source_label or ("artifact:%s" % reading["filename"]),
            "build_command": build_command or "<not-recorded>",
            "wheel_filename": reading["filename"],
        },
        "artifact": {
            "filename": reading["filename"],
            "format": fmt,
            "size_bytes": reading["size_bytes"],
            "sha256": artifact_sha,
        },
        "reader": reader_identity(reading["sha256"], reading["sha256_after"]),
        "format_facts": format_facts,
        "coverage": {
            "status": reading["coverage_status"],
            "entries_total": reading["entries_total"],
            "entries_read": len(entries),
            "uncompressed_bytes_read": reading["uncompressed_bytes_read"],
            "unread_regions": [dict(region) for region in reading["unread_regions"]],
            "unsupported": [dict(region) for region in reading["unsupported"]],
            "limits": dict(reading["limits"]),
        },
        "entries": entries,
    }