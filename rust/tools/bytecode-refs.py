#!/usr/bin/env python3
"""Strict constant-pool scan for rustc_codegen_jvm output (Phase 7).

Usage:
    python rust/tools/bytecode-refs.py <class|dir|jar> [...]
    python rust/tools/bytecode-refs.py --selftest   (see bytecode-refs-selftest.py)

For every .class found (directories and jars are searched recursively)
this prints the class-file version and every CONSTANT_Class internal
name in the constant pool. Exit code is 1 when a class is newer than
major version 55, or when a generated class references anything other
than the allow-list below; otherwise 0.

Allow-list (exactly what the opt-in build ships): a generated class
may reference
  * any `java/*` class,
  * itself or a sibling class in its own package, and
  * `org/rustlang/runtime/Intrinsics` and its nested classes
    (`Intrinsics$...`) — the only runtime classes in the shaded jar.
Nothing else is allowed: in particular not `RustCopy`, `Numbers`,
`MemoryBytes`, `Pointer`, the `org/rustlang/core/**` and
`org/rustlang/std/**` trees, or `F128`/`I128`/`U128`. Array
descriptors resolve to their element class, so a reference to
`[Lorg/rustlang/runtime/Pointer;` is a reference to `Pointer`.

Scope: generated classes only. The shipped `Intrinsics*.class`
runtime classes are skipped as scan subjects (with a note): upstream
`Intrinsics.class` itself references classes that are *not* shipped
(F128/I128/U128 and `Numbers`, used by 30 of its 129 methods); those
resolve lazily at link time and are never reached by the five
generated helper groups, which is exactly what this scan proves
about them. Scan a selective-classes directory freely: the five
`bytecode_spike/*.class` files are checked strictly and the three
`Intrinsics*.class` files are reported as skipped.
"""

import struct
import sys
import zipfile
from pathlib import Path

INTRINSICS = "org/rustlang/runtime/Intrinsics"

# tag -> fixed byte length after the tag (excluding the tag byte itself)
_FIXED = {3: 4, 4: 4, 5: 8, 6: 8, 7: 2, 8: 2, 9: 4, 10: 4, 11: 4, 12: 4,
          15: 3, 16: 2, 17: 4, 18: 4, 19: 2, 20: 2}


def parse_class(data: bytes):
    """Return (minor, major, this_name, [CONSTANT_Class names])."""
    if len(data) < 10 or data[:4] != b"\xca\xfe\xba\xbe":
        raise ValueError("not a class file")
    minor, major = struct.unpack_from(">HH", data, 4)
    off = 8
    (cp_count,) = struct.unpack_from(">H", data, off)
    off += 2
    utf8 = {}
    classes = {}  # slot -> name_index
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
            classes[slot] = name_index
            off += 2
        elif tag in _FIXED:
            off += _FIXED[tag]
            if tag in (5, 6):  # Long/Double take two slots
                slot += 1
        else:
            raise ValueError(f"unknown constant-pool tag {tag}")
        slot += 1
    # access_flags, this_class, super_class follow the constant pool
    (this_index,) = struct.unpack_from(">H", data, off + 2)
    this_name = None
    if this_index in classes:
        this_name = utf8.get(classes[this_index])
    names = [utf8[i] for i in classes.values() if i in utf8]
    return minor, major, this_name, names


def element_class(name):
    """Resolve a CONSTANT_Class name to its element class, or None for a
    primitive array descriptor ([I, [[D, ...), which references no class."""
    while name.startswith("["):
        name = name[1:]
    if name.startswith("L") and name.endswith(";") and len(name) >= 2:
        return name[1:-1]
    if len(name) == 1:  # primitive descriptor element
        return None
    return name


def is_intrinsics(name):
    return name == INTRINSICS or name.startswith(INTRINSICS + "$")


def allowed_ref(owner, ref):
    """ref is an element class already resolved from a descriptor."""
    if ref.startswith("java/"):
        return True
    if is_intrinsics(ref):
        return True
    if owner is not None:
        if ref == owner:
            return True
        package = owner.rsplit("/", 1)[0] if "/" in owner else ""
        if package and ref.startswith(package + "/"):
            return True
    return False


def check_class(label, data):
    """Return (problems, report_lines)."""
    problems = []
    lines = []
    try:
        _minor, major, this_name, names = parse_class(data)
    except (ValueError, struct.error) as error:
        return [f"{label}: ERROR {error}"], [f"{label}: ERROR {error}"]
    if this_name is not None and is_intrinsics(element_class(this_name) or ""):
        lines.append(f"{label}: major={major} SKIPPED (shipped Intrinsics runtime, not a generated class)")
        return problems, lines
    lines.append(f"{label}: major={major} this={this_name}")
    for name in names:
        lines.append(f"  ref {name}")
    if major > 55:
        problems.append(f"{label}: major version {major} > 55")
    owner = element_class(this_name) if this_name else None
    for raw in names:
        ref = element_class(raw)
        if ref is None:
            continue
        if not allowed_ref(owner, ref):
            problems.append(f"{label}: reference to {raw} (element {ref}) is not in the allow-list")
    return problems, lines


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
    if not argv or argv == ["--help"]:
        print(__doc__.strip(), file=sys.stderr if not argv else sys.stdout)
        return 2 if not argv else 0
    if argv == ["--selftest"]:
        import importlib.util
        here = Path(__file__).resolve().parent
        spec = importlib.util.spec_from_file_location(
            "bytecode_refs_selftest", here / "bytecode-refs-selftest.py")
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        return module.main([])
    problems = []
    for arg in argv:
        for label, data in iter_classes(Path(arg)):
            class_problems, lines = check_class(label, data)
            for line in lines:
                print(line)
            problems.extend(class_problems)
    if problems:
        print("FAIL:")
        for problem in problems:
            print(f"  {problem}")
        return 1
    print("PASS: every generated class stays inside the allow-list; all class versions <= 55")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
