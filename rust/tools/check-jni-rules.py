#!/usr/bin/env python3
"""Enforce ADR-023 mechanical JNI transfer rules.

Checks:
1. No `*_critical` JNI calls (e.g. `GetPrimitiveArrayCritical`, `GetStringCritical`,
   `get_array_elements_critical`, `get_string_critical`) anywhere in Rust source under `rust/`.
2. No `thread::spawn`, `thread::Builder`, or `attach_current_thread` in `rust/host/jni/src`
   outside `rust/host/jni/src/lib.rs`'s `JNI_OnLoad` function.
3. Every `NativeMethod::from_raw_parts` descriptor uses only ADR-023 allowed types:
   primitives (`Z B C S I J F D`), `V` (return only), `Ljava/lang/String;`,
   1D/2D primitive arrays (`[T`, `[[T`), `[Ljava/lang/String;`, and `[Ljava/lang/Object;`.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

PRIMITIVES = set("ZBCSIJFD")
ALLOWED_REF_TYPES = {
    "Ljava/lang/String;",
    "[Ljava/lang/String;",
    "[Ljava/lang/Object;",
}


def strip_rust_comments(text: str) -> str:
    """Replace comments with spaces while preserving line count and string literals."""
    out: list[str] = []
    i = 0
    n = len(text)
    block_depth = 0
    in_string = False
    in_raw_hashes: int | None = None

    while i < n:
        ch = text[i]

        if block_depth > 0:
            if ch == "/" and i + 1 < n and text[i + 1] == "*":
                block_depth += 1
                out.append("  ")
                i += 2
            elif ch == "*" and i + 1 < n and text[i + 1] == "/":
                block_depth -= 1
                out.append("  ")
                i += 2
            else:
                out.append("\n" if ch == "\n" else " ")
                i += 1
            continue

        if in_string:
            out.append(ch)
            if ch == "\\" and i + 1 < n:
                out.append(text[i + 1])
                i += 2
                continue
            if ch == '"':
                in_string = False
            i += 1
            continue

        if in_raw_hashes is not None:
            out.append(ch)
            if ch == '"':
                end = i + 1 + in_raw_hashes
                if end <= n and text[i + 1 : end] == "#" * in_raw_hashes:
                    out.append("#" * in_raw_hashes)
                    i = end
                    in_raw_hashes = None
                    continue
            i += 1
            continue

        # Raw string start: r"..." or r#"..."# (or br#"..."#, c"...", cr#"..."#)
        if ch in ("r", "b", "c"):
            j = i
            if ch in ("b", "c") and j + 1 < n and text[j + 1] == "r":
                j += 1
            if text[j] == "r":
                k = j + 1
                while k < n and text[k] == "#":
                    k += 1
                if k < n and text[k] == '"':
                    hashes = k - (j + 1)
                    out.append(text[i : k + 1])
                    i = k + 1
                    in_raw_hashes = hashes
                    continue

        if ch == '"':
            in_string = True
            out.append(ch)
            i += 1
            continue

        if ch == "/" and i + 1 < n and text[i + 1] == "/":
            while i < n and text[i] != "\n":
                out.append(" ")
                i += 1
            continue

        if ch == "/" and i + 1 < n and text[i + 1] == "*":
            block_depth = 1
            out.append("  ")
            i += 2
            continue

        out.append(ch)
        i += 1

    return "".join(out)


def strip_rust_comments_and_strings(text: str) -> str:
    """Replace comments and string literals with spaces (preserving line numbers)."""
    no_comments = strip_rust_comments(text)
    out: list[str] = []
    i = 0
    n = len(no_comments)
    in_string = False
    in_raw_hashes: int | None = None

    while i < n:
        ch = no_comments[i]
        if in_string:
            if ch == "\\" and i + 1 < n:
                out.append(" " if no_comments[i + 1] != "\n" else "\n")
                out.append(" ")
                i += 2
                continue
            if ch == '"':
                in_string = False
                out.append(" ")
            else:
                out.append("\n" if ch == "\n" else " ")
            i += 1
            continue

        if in_raw_hashes is not None:
            if ch == '"':
                end = i + 1 + in_raw_hashes
                if end <= n and no_comments[i + 1 : end] == "#" * in_raw_hashes:
                    out.append(" " * (1 + in_raw_hashes))
                    i = end
                    in_raw_hashes = None
                    continue
            out.append("\n" if ch == "\n" else " ")
            i += 1
            continue

        if ch in ("r", "b", "c"):
            j = i
            if ch in ("b", "c") and j + 1 < n and no_comments[j + 1] == "r":
                j += 1
            if no_comments[j] == "r":
                k = j + 1
                while k < n and no_comments[k] == "#":
                    k += 1
                if k < n and no_comments[k] == '"':
                    hashes = k - (j + 1)
                    out.append(" " * (k + 1 - i))
                    i = k + 1
                    in_raw_hashes = hashes
                    continue

        if ch == '"':
            in_string = True
            out.append(" ")
            i += 1
            continue

        out.append(ch)
        i += 1

    return "".join(out)


def parse_jvm_type(desc: str, pos: int) -> tuple[str, int] | None:
    if pos >= len(desc):
        return None
    ch = desc[pos]
    if ch in PRIMITIVES or ch == "V":
        return ch, pos + 1
    if ch == "[":
        j = pos
        while j < len(desc) and desc[j] == "[":
            j += 1
        inner = parse_jvm_type(desc, j)
        if inner is None:
            return None
        _, next_pos = inner
        return desc[pos:next_pos], next_pos
    if ch == "L":
        semi = desc.find(";", pos + 1)
        if semi == -1:
            return None
        return desc[pos : semi + 1], semi + 1
    return None


def is_allowed_type(ty: str, *, is_return: bool) -> bool:
    if ty == "V":
        return is_return
    if ty in PRIMITIVES:
        return True
    if ty in ALLOWED_REF_TYPES:
        return True
    if len(ty) == 2 and ty[0] == "[" and ty[1] in PRIMITIVES:
        return True
    if len(ty) == 3 and ty[:2] == "[[" and ty[2] in PRIMITIVES:
        return True
    return False


def validate_descriptor(desc: str) -> str | None:
    if not desc.startswith("("):
        return f"descriptor {desc!r} does not start with '('"
    close = desc.find(")")
    if close == -1:
        return f"descriptor {desc!r} missing ')'"

    pos = 1
    while pos < close:
        parsed = parse_jvm_type(desc, pos)
        if parsed is None:
            return f"malformed parameter type at offset {pos} in {desc!r}"
        ty, pos = parsed
        if not is_allowed_type(ty, is_return=False):
            return f"disallowed parameter type {ty!r} in {desc!r}"

    ret_parsed = parse_jvm_type(desc, close + 1)
    if ret_parsed is None or ret_parsed[1] != len(desc):
        return f"malformed return type in {desc!r}"
    ret_ty, _ = ret_parsed
    if not is_allowed_type(ret_ty, is_return=True):
        return f"disallowed return type {ret_ty!r} in {desc!r}"

    return None


def find_jni_onload_span(code: str) -> tuple[int, int] | None:
    """Return (start_line, end_line) 1-based inclusive of `fn JNI_OnLoad` in lib.rs."""
    m = re.search(r"\bfn\s+JNI_OnLoad\b", code)
    if not m:
        return None
    brace_open = code.find("{", m.end())
    if brace_open == -1:
        return None
    depth = 0
    idx = brace_open
    while idx < len(code):
        ch = code[idx]
        if ch == "{":
            depth += 1
        elif ch == "}":
            depth -= 1
            if depth == 0:
                start_line = code.count("\n", 0, m.start()) + 1
                end_line = code.count("\n", 0, idx) + 1
                return (start_line, end_line)
        idx += 1
    return None


def iter_rust_files(root: Path) -> list[Path]:
    files: list[Path] = []
    skip_dirs = {"target", ".rust-anything", "dist", "node_modules", ".git"}
    for path in sorted(root.rglob("*.rs")):
        rel_parts = path.relative_to(root).parts
        if any(part in skip_dirs for part in rel_parts):
            continue
        files.append(path)
    return files


CRITICAL_RE = re.compile(
    r"\b(?:[A-Za-z0-9_]+_critical|(?:Get|Release)(?:PrimitiveArray|String)Critical)\b"
)
THREAD_OR_ATTACH_RE = re.compile(
    r"\b(?:thread::spawn|thread::Builder|attach_current_thread)\b"
)
FROM_RAW_PARTS_RE = re.compile(
    r"NativeMethod::from_raw_parts\s*\(\s*"
    r"(?:jni_str!\s*\(\s*\"([^\"]*)\"\s*\)|\"([^\"]*)\")\s*,\s*"
    r"(?:jni_str!\s*\(\s*\"([^\"]*)\"\s*\)|\"([^\"]*)\")\s*,",
    re.DOTALL,
)


def main() -> int:
    repo_root = Path(__file__).resolve().parents[2]
    rust_root = repo_root / "rust"
    jni_src_root = rust_root / "host" / "jni" / "src"

    errors: list[str] = []
    descriptor_count = 0

    for rs_path in iter_rust_files(rust_root):
        raw = rs_path.read_text(encoding="utf-8")
        no_comments = strip_rust_comments(raw)
        code_only = strip_rust_comments_and_strings(raw)
        rel = rs_path.relative_to(repo_root).as_posix()

        # Rule 1: no *_critical JNI call anywhere under rust/
        for m in CRITICAL_RE.finditer(code_only):
            line = code_only.count("\n", 0, m.start()) + 1
            errors.append(
                f"{rel}:{line}: forbidden critical-region JNI call `{m.group(0)}` (ADR-023 rule 2)"
            )

        # Rule 2: no thread::spawn, thread::Builder, or attach_current_thread in rust/host/jni/src
        # outside lib.rs's JNI_OnLoad.
        try:
            rs_path.relative_to(jni_src_root)
            in_jni_src = True
        except ValueError:
            in_jni_src = False

        if in_jni_src:
            onload_span = (
                find_jni_onload_span(code_only) if rs_path.name == "lib.rs" else None
            )
            for m in THREAD_OR_ATTACH_RE.finditer(code_only):
                line = code_only.count("\n", 0, m.start()) + 1
                if (
                    onload_span is not None
                    and onload_span[0] <= line <= onload_span[1]
                    and m.group(0) == "attach_current_thread"
                ):
                    continue
                errors.append(
                    f"{rel}:{line}: forbidden `{m.group(0)}` in rust/host/jni/src (ADR-023 rule 4)"
                )

        # Rule 3: validate NativeMethod::from_raw_parts descriptors.
        for m in FROM_RAW_PARTS_RE.finditer(no_comments):
            descriptor_count += 1
            line = no_comments.count("\n", 0, m.start()) + 1
            method_name = m.group(1) if m.group(1) is not None else m.group(2)
            descriptor = m.group(3) if m.group(3) is not None else m.group(4)
            err = validate_descriptor(descriptor)
            if err is not None:
                errors.append(
                    f"{rel}:{line}: NativeMethod `{method_name}`: {err} (ADR-023)"
                )

        # Catch any NativeMethod::from_raw_parts whose descriptor wasn't a string literal we parsed.
        total_calls = len(re.findall(r"\bNativeMethod::from_raw_parts\b", code_only))
        matched_calls = len(FROM_RAW_PARTS_RE.findall(no_comments))
        if total_calls != matched_calls:
            errors.append(
                f"{rel}: found {total_calls} NativeMethod::from_raw_parts call(s) "
                f"but only parsed {matched_calls} literal descriptor(s)"
            )

    if descriptor_count == 0:
        errors.append("no NativeMethod::from_raw_parts calls found under rust/")

    if errors:
        for e in errors:
            print(f"JNI RULE VIOLATION: {e}", file=sys.stderr)
        return 1

    print(
        f"check-jni-rules: OK ({descriptor_count} NativeMethod descriptor(s) checked)"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
