#!/usr/bin/env python3
"""Download the four Adoptium Temurin 11.0.19+7 archives once, verify pinned SHA-256,
inspect each archive's `release` file (JAVA_VERSION, OS_ARCH, relative path),
and write rust/research/jdk-release-arch.md.
"""

from __future__ import annotations

import hashlib
import os
import tarfile
import tempfile
import urllib.request
import zipfile
from pathlib import Path

ARCHIVES = [
    (
        "windows-x64",
        "https://api.adoptium.net/v3/binary/version/jdk-11.0.19%2B7/windows/x64/jdk/hotspot/normal/eclipse",
        "4cf9a6eab52c405f470c887a2f9277a93f9d0ae681abb3dea8e26fff2051c4b4",
        "zip",
    ),
    (
        "linux-x64",
        "https://api.adoptium.net/v3/binary/version/jdk-11.0.19%2B7/linux/x64/jdk/hotspot/normal/eclipse",
        "5f19fb28aea3e28fcc402b73ce72f62b602992d48769502effe81c52ca39a581",
        "targz",
    ),
    (
        "macos-x64",
        "https://api.adoptium.net/v3/binary/version/jdk-11.0.19%2B7/mac/x64/jdk/hotspot/normal/eclipse",
        "fc34c4f0e590071dcd65a0f93540913466ccac3aa8caa984826713b67afb696d",
        "targz",
    ),
    (
        "macos-arm64",
        "https://api.adoptium.net/v3/binary/version/jdk-11.0.19%2B7/mac/aarch64/jdk/hotspot/normal/eclipse",
        "f3b416ecccf51f45cc8c986975eb7bd35e7e1ad953656ab0a807125963fcf73b",
        "targz",
    ),
]


def download_and_hash(url: str, dest: Path) -> str:
    req = urllib.request.Request(url, headers={"User-Agent": "VitaLite-JDK-Downloader/1.0"})
    h = hashlib.sha256()
    with urllib.request.urlopen(req, timeout=60) as resp, dest.open("wb") as out:
        while True:
            chunk = resp.read(256 * 1024)
            if not chunk:
                break
            h.update(chunk)
            out.write(chunk)
    return h.hexdigest()


def parse_release(text: str) -> dict[str, str]:
    props: dict[str, str] = {}
    for line in text.splitlines():
        line = line.strip()
        if not line or line.startswith("#") or "=" not in line:
            continue
        k, v = line.split("=", 1)
        v = v.strip()
        if len(v) >= 2 and v[0] == '"' and v[-1] == '"':
            v = v[1:-1]
        props[k.strip()] = v
    return props


def inspect_zip(path: Path) -> tuple[str, str, str]:
    with zipfile.ZipFile(path) as zf:
        release_path = None
        libjvm_path = None
        release_text = ""
        for name in zf.namelist():
            norm = name.replace("\\", "/").lstrip("./")
            parts = norm.split("/")
            if len(parts) >= 2 and parts[-1] == "release":
                release_path = norm
                release_text = zf.read(name).decode("utf-8", errors="replace")
            if norm.endswith("jvm.dll"):
                libjvm_path = norm
        assert release_path is not None, f"release not found in {path}"
        assert libjvm_path is not None, f"jvm.dll not found in {path}"
        return release_path, libjvm_path, release_text


def inspect_targz(path: Path) -> tuple[str, str, str]:
    with tarfile.open(path, "r:gz") as tf:
        release_path = None
        libjvm_path = None
        release_text = ""
        for m in tf.getmembers():
            norm = m.name.replace("\\", "/").lstrip("./")
            parts = norm.split("/")
            if m.isfile() and len(parts) >= 2 and parts[-1] == "release":
                release_path = norm
                fh = tf.extractfile(m)
                assert fh is not None
                release_text = fh.read().decode("utf-8", errors="replace")
            if norm.endswith("libjvm.so") or norm.endswith("libjvm.dylib"):
                libjvm_path = norm
        assert release_path is not None, f"release not found in {path}"
        assert libjvm_path is not None, f"libjvm not found in {path}"
        return release_path, libjvm_path, release_text


def strip_one(p: str) -> str:
    parts = p.split("/", 1)
    return parts[1] if len(parts) > 1 else p


def main() -> None:
    repo_root = Path(__file__).resolve().parents[2]
    out_md = repo_root / "rust" / "research" / "jdk-release-arch.md"
    rows: list[tuple[str, str, str, str, str, str, str]] = []

    with tempfile.TemporaryDirectory(prefix="vitalite-jdk-probe-") as tmpdir:
        tmp = Path(tmpdir)
        for plat, url, pinned, kind in ARCHIVES:
            dest = tmp / f"{plat}.{'zip' if kind == 'zip' else 'tar.gz'}"
            print(f"Downloading {plat}...", flush=True)
            actual = download_and_hash(url, dest)
            if actual != pinned:
                raise RuntimeError(f"{plat}: checksum mismatch: expected {pinned}, got {actual}")
            if kind == "zip":
                rel_raw, jvm_raw, text = inspect_zip(dest)
            else:
                rel_raw, jvm_raw, text = inspect_targz(dest)
            props = parse_release(text)
            java_ver = props.get("JAVA_VERSION", "<missing>")
            os_arch = props.get("OS_ARCH", "<missing>")
            os_name = props.get("OS_NAME", "<missing>")
            rows.append((plat, actual, strip_one(rel_raw), strip_one(jvm_raw), java_ver, os_arch, os_name))
            dest.unlink(missing_ok=True)
            print(
                f"  {plat}: JAVA_VERSION={java_ver!r} OS_ARCH={os_arch!r} OS_NAME={os_name!r} "
                f"release={strip_one(rel_raw)} libjvm={strip_one(jvm_raw)}",
                flush=True,
            )

    lines = [
        "# Temurin 11.0.19+7 Archive `release` & `OS_ARCH` Verification",
        "",
        "Measured directly from the four Adoptium Temurin `jdk-11.0.19+7` archives downloaded by `rust/tools/jdk-archives.py`.",
        "",
        "| Platform | SHA-256 (verified) | `release` path (strip-1) | `libjvm` path (strip-1) | `JAVA_VERSION` | `OS_ARCH` | `OS_NAME` |",
        "|---|---|---|---|---|---|---|",
    ]
    for plat, sha, rel, jvm, jv, arch, osn in rows:
        lines.append(f"| `{plat}` | `{sha}` | `{rel}` | `{jvm}` | `{jv}` | `{arch}` | `{osn}` |")
    lines.append("")

    out_md.write_text("\n".join(lines), encoding="utf-8")
    print(f"Wrote {out_md}", flush=True)


if __name__ == "__main__":
    main()
