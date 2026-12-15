#!/usr/bin/env python3
"""Constant-pool scan for rustc_codegen_jvm output (Phase 7 spike criteria 1-2).

Usage:
    python rust/tools/bytecode-refs.py <class|dir|jar> [...]

For every .class found (directories and jars are searched recursively) this
prints the class-file version and every CONSTANT_Class internal name in the
constant pool, then a summary of the org/rustlang/** classes referenced.
Exit code is 1 when a class is newer than major version 55 or when a
forbidden runtime class (org/rustlang/runtime/{Pointer,NetworkSupport,
FileSystemSupport,ThreadSupport,F128,I128,U128}) is referenced; otherwise 0.
The allowed runtime classes are RustCopy, Intrinsics, Numbers and
MemoryBytes (the last only for packed byte constants).
"""

import struct
import sys
import zipfile
from pathlib import Path

ALLOWED_RUNTIME = {
    "org/rustlang/runtime/RustCopy",
    "org/rustlang/runtime/Intrinsics",
    "org/rustlang/runtime/Numbers",
    "org/rustlang/runtime/MemoryBytes",
}
FORBIDDEN_RUNTIME = {
    "org/rustlang/runtime/Pointer",
    "org/rustlang/runtime/NetworkSupport",
    "org/rustlang/runtime/FileSystemSupport",
    "org/rustlang/runtime/ThreadSupport",
    "org/rustlang/runtime/F128",
    "org/rustlang/runtime/I128",
    "org/rustlang/runtime/U128",
}

# tag -> fixed byte length after the tag (excluding the tag byte itself)
_FIXED = {3: 4, 4: 4, 5: 8, 6: 8, 7: 2, 8: 2, 9: 4, 10: 4, 11: 4, 12: 4,
          15: 3, 16: 2, 17: 4, 18: 4, 19: 2, 20: 2}


def parse_class(data: bytes):
    """Return (minor, major, [CONSTANT_Class internal names])."""
    if len(data) < 10 or data[:4] != b"\xca\xfe\xba\xbe":
        raise ValueError("not a class file")
    minor, major = struct.unpack_from(">HH", data, 4)
    off = 8
    (cp_count,) = struct.unpack_from(">H", data, off)
    off += 2
    utf8 = {}
    classes = []
    slot = 1
    while slot < cp_count:
        tag = data[off]
        off += 1
        if tag == 1:  # Utf8
            (length,) = struct.unpack_from(">H", data, off)
            off += 2
            utf8[slot] = data[off:off + length].decode("utf-8", "replace")
            off += length
        elif tag == 7:  # Class
            (name_index,) = struct.unpack_from(">H", data, off)
            classes.append((slot, name_index))
            off += 2
        elif tag in _FIXED:
            off += _FIXED[tag]
            if tag in (5, 6):  # Long/Double take two slots
                slot += 1
        else:
            raise ValueError(f"unknown constant-pool tag {tag}")
        slot += 1
    names = [utf8[i] for _, i in classes if i in utf8]
    return minor, major, names


def iter_classes(path: Path):
    """Yield (label, bytes) for every .class under a file, dir or jar."""
    if path.is_dir():
        for found in sorted(path.rglob("*.class")):
            yield str(found), found.read_bytes()
    elif path.is_file() and path.suffix == ".jar":
        with zipfile.ZipFile(path) as jar:
            for name in jar.namelist():
                if name.endswith(".class"):
                    yield f"{path}!/{name}", jar.read(name)
    elif path.is_file():
        yield str(path), path.read_bytes()
    else:
        raise FileNotFoundError(path)


def main(argv):
    if not argv:
        print(__doc__.strip(), file=sys.stderr)
        return 2
    referenced = set()
    problems = []
    for arg in argv:
        for label, data in iter_classes(Path(arg)):
            try:
                minor, major, names = parse_class(data)
            except ValueError as error:
                print(f"{label}: ERROR {error}")
                problems.append(label)
                continue
            refs = sorted({n for n in names if n.startswith("org/rustlang/")})
            referenced.update(refs)
            print(f"{label}: major={major} minor={minor}")
            for name in names:
                print(f"  ref {name}")
            if major > 55:
                problems.append(f"{label}: major version {major} > 55")
    runtime = sorted(n for n in referenced if n.startswith("org/rustlang/runtime/"))
    other = sorted(n for n in referenced if not n.startswith("org/rustlang/runtime/"))
    print("SUMMARY org/rustlang/runtime/* referenced:")
    for name in runtime:
        mark = "ALLOWED" if name in ALLOWED_RUNTIME else "NOT-ALLOWED"
        print(f"  {name}: {mark}")
    print("SUMMARY other org/rustlang/* referenced:")
    for name in other:
        print(f"  {name}")
    for name in runtime:
        if name in FORBIDDEN_RUNTIME or name not in ALLOWED_RUNTIME:
            problems.append(f"runtime class {name} is not in the allowed set")
    if problems:
        print("FAIL:")
        for problem in problems:
            print(f"  {problem}")
        return 1
    print("PASS: no forbidden runtime class; all class versions <= 55")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
