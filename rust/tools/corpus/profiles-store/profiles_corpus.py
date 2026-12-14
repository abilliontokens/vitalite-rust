#!/usr/bin/env python3
"""L3 corpus harness for `profiles-store`: the real profiles.db, Java against Rust.

Copies ~/.runelite/vitalite/profiles.db (and its .bak) into two temporary directories, runs the
same read-only script through `ProfilesSeam.scenario` on one and through the crate's generated
native dispatcher (`ProfilesStoreRsNative.invoke`) on the other, and prints only a verdict: never
the file's contents, and never the decrypted plaintext.

Run from the repository root with the Gradle classpath in CLASSPATH, JDK 11's javac first on
PATH, and the crate built (`rust-anything build rust/profiles-store-rs`):
  python rust/tools/corpus/profiles-store/profiles_corpus.py
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import tempfile
from pathlib import Path

REPO = Path(__file__).resolve().parents[4]
REAL = Path.home() / ".runelite" / "vitalite" / "profiles.db"
CRATE = REPO / "rust" / "profiles-store-rs"
LIB = CRATE / "target" / "release" / "profiles_store_rs.dll"

SHIM = r"""
public class ProfilesShim {
    public static void main(String[] args) {
        String mode = args[0];
        String script = args[1];
        String work = args[2];
        String key = args[3].isEmpty() ? null : args[3];
        if (mode.equals("java")) {
            System.out.print(com.tonic.seams.ProfilesSeam.scenario(work, key, script));
        } else {
            Object out = rustanything.ProfilesStoreRsNative.invoke("scenario", String.class, work, key, script);
            System.out.print(out);
        }
    }
}
"""

SCRIPT = json.dumps(
    {
        "ops": [
            {"op": "refs"},
            {"op": "profileNames"},
            {"op": "getLegacy"},
            {"op": "getJagexList"},
        ]
    }
)


def verdict_line(result: str) -> str:
    """Only the shape of the answer: what the store holds, never its contents."""
    try:
        parsed = json.loads(result)
        legacy = len(json.loads(parsed.get("legacy", "[]")))
        jagex = len(json.loads(parsed.get("jagex", "[]")))
    except Exception:
        return "unparsable"
    load_error = "yes" if parsed.get("loadError") is not None else "no"
    return f"legacy={legacy} jagex={jagex} loadError={load_error} migrated={parsed.get('migrated')}"


def main() -> int:
    if not REAL.exists():
        print("L3 profiles-store: SKIPPED (no ~/.runelite/vitalite/profiles.db on this machine)")
        return 0
    if not LIB.exists():
        print(f"L3 profiles-store: FAIL (no {LIB}; run rust-anything build)")
        return 1
    classpath = os.environ.get("CLASSPATH", "")
    crate_java = CRATE / "java"
    with tempfile.TemporaryDirectory() as raw:
        tmp = Path(raw)
        (tmp / "ProfilesShim.java").write_text(SHIM, encoding="utf-8")
        classes = tmp / "classes"
        compiled = subprocess.run(
            ["javac", "-encoding", "UTF-8", "-d", str(classes), "-cp",
             os.pathsep.join([str(crate_java), classpath]), str(tmp / "ProfilesShim.java")],
            capture_output=True, text=True,
        )
        if compiled.returncode != 0:
            print("L3 profiles-store: FAIL (the shim did not compile)")
            return 1
        run_cp = os.pathsep.join([str(classes), str(crate_java), classpath])
        outputs = {}
        for mode in ("java", "rust"):
            work = tmp / mode
            work.mkdir()
            for suffix in ("", ".bak"):
                source = REAL if not suffix else REAL.with_name(REAL.name + suffix)
                if source.exists():
                    shutil.copy(source, work / ("profiles.db" + suffix))
            run = subprocess.run(
                ["java", f"-Drust-anything.lib.profiles_store_rs={LIB}", "-cp", run_cp,
                 "ProfilesShim", mode, SCRIPT, str(work), ""],
                capture_output=True, text=True,
            )
            if run.returncode != 0:
                print(f"L3 profiles-store: FAIL (the {mode} run failed)")
                return 1
            outputs[mode] = run.stdout

        java_verdict = verdict_line(outputs["java"])
        rust_verdict = verdict_line(outputs["rust"])
        if java_verdict != rust_verdict:
            print(f"L3 profiles-store: FAIL (java {java_verdict}; rust {rust_verdict})")
            return 1
        print(f"L3 profiles-store: PASS on the real profiles.db ({java_verdict})")
        return 0


if __name__ == "__main__":
    raise SystemExit(main())
