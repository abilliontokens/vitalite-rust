#!/usr/bin/env python3
"""Self-test for rust/tools/bytecode-refs.py (Phase 7, finding S-2).

Builds crafted class files in memory and asserts the strict scanner
exits 1 on each of the reviewer's false-pass shapes — major version
56; a Methodref owned by `org/rustlang/runtime/Pointer`; references
to `org/rustlang/std/f64`, `org/rustlang/core/num`,
`org/rustlang/runtime/RustCopy`, `.../Numbers` and `.../MemoryBytes`;
an array descriptor of `Pointer` — and exits 0 on a clean crafted
class and on the five real generated classes when the selective
classes directory exists.

Usage:
    python rust/tools/bytecode-refs-selftest.py [--classes DIR]
    python rust/tools/bytecode-refs.py --selftest

--classes defaults to rust/bytecode/target/selective-classes
relative to the repo root; when that directory (or any of the five
classes) is absent the real-class checks print SKIP instead of
failing, so the crafted checks still run standalone.
"""

import struct
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
TOOL = HERE / "bytecode-refs.py"
REPO = HERE.parents[1]
REAL_CLASSES = ["distance", "worldpoint", "compass", "varint", "textutil"]


def build_class(major=52, this="bytecode_spike/crafted", refs=(),
                methodref_owner=None):
    """Assemble a minimal class file: constant pool with a Class entry
    per name in refs (plus this and java/lang/Object), optionally one
    Methodref owned by methodref_owner, then empty members."""
    entries = []  # (tag, payload)
    index = {}

    def intern(key, make):
        if key not in index:
            index[key] = len(entries) + 1
            entries.append(make())
        return index[key]

    def utf8(text):
        raw = text.encode("utf-8")
        return intern(("utf8", text), lambda: (1, struct.pack(">H", len(raw)) + raw))

    def class_ref(name):
        name_idx = utf8(name)
        return intern(("class", name), lambda: (7, struct.pack(">H", name_idx)))

    this_idx = class_ref(this)
    super_idx = class_ref("java/lang/Object")
    for ref in refs:
        class_ref(ref)
    if methodref_owner is not None:
        owner_idx = class_ref(methodref_owner)
        nat_idx = intern(("nat",), lambda: (12, struct.pack(
            ">HH", utf8("probe"), utf8("()V"))))
        intern(("methodref", methodref_owner),
               lambda: (10, struct.pack(">HH", owner_idx, nat_idx)))

    pool = bytearray()
    for tag, payload in entries:
        pool.append(tag)
        pool += payload
    out = bytearray(b"\xca\xfe\xba\xbe")
    out += struct.pack(">HH", 0, major)
    out += struct.pack(">H", len(entries) + 1)
    out += pool
    out += struct.pack(">HHH", 0x0021, this_idx, super_idx)
    out += struct.pack(">H", 0)  # interfaces
    out += struct.pack(">H", 0)  # fields
    out += struct.pack(">H", 0)  # methods
    out += struct.pack(">H", 0)  # attributes
    return bytes(out)


def run_tool(classes):
    """classes: list of (filename, bytes). Returns (exit_code, output)."""
    with tempfile.TemporaryDirectory(prefix="bytecode-refs-selftest-") as tmp:
        paths = []
        for name, data in classes:
            path = Path(tmp) / name
            path.write_bytes(data)
            paths.append(str(path))
        proc = subprocess.run(
            [sys.executable, str(TOOL), *paths],
            capture_output=True, text=True)
        return proc.returncode, proc.stdout + proc.stderr


def main(argv):
    classes_dir = REPO / "rust/bytecode/target/selective-classes"
    args = list(argv)
    if "--classes" in args:
        i = args.index("--classes")
        classes_dir = Path(args[i + 1])
        del args[i:i + 2]
    if args:
        print(__doc__.strip(), file=sys.stderr)
        return 2

    failures = []

    def expect(desc, classes, want):
        code, out = run_tool(classes)
        ok = code == want
        print(f"{'ok  ' if ok else 'FAIL'} {desc}: exit {code} (want {want})")
        if not ok:
            failures.append(desc)
            print(out)

    expect("major 56",
           [("Crafted56.class", build_class(major=56))], 1)
    expect("Methodref owned by Pointer",
           [("CraftedPtr.class", build_class(
               methodref_owner="org/rustlang/runtime/Pointer"))], 1)
    for ref in ("org/rustlang/std/f64",
                "org/rustlang/core/num",
                "org/rustlang/runtime/RustCopy",
                "org/rustlang/runtime/Numbers",
                "org/rustlang/runtime/MemoryBytes",
                "[Lorg/rustlang/runtime/Pointer;"):
        expect(f"ref {ref}",
               [("CraftedRef.class", build_class(refs=[ref]))], 1)
    expect("clean crafted class",
           [("CraftedClean.class", build_class(refs=[
               "java/lang/Math",
               "org/rustlang/runtime/Intrinsics",
               "org/rustlang/runtime/Intrinsics$Nested",
               "bytecode_spike/sibling",
               "[I",
               "[Lorg/rustlang/runtime/Intrinsics;",
           ]))], 0)

    for name in REAL_CLASSES:
        path = classes_dir / "bytecode_spike" / f"{name}.class"
        if path.is_file():
            code, out = run_tool([(path.name, path.read_bytes())])
            ok = code == 0
            print(f"{'ok  ' if ok else 'FAIL'} real class {name}: exit {code} (want 0)")
            if not ok:
                failures.append(f"real {name}")
                print(out)
        else:
            print(f"SKIP real class {name}: {path} not present "
                  f"(run the opt-in build, -Pvitalite.bytecode=true, first)")

    if failures:
        print(f"SELFTEST FAIL: {len(failures)} case(s): {', '.join(failures)}")
        return 1
    print("SELFTEST PASS")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
