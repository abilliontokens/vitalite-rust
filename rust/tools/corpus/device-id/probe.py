#!/usr/bin/env python3
"""Local-only corpus check for the `device-id` unit: runs DeviceIdProbe, which compares the Java probe
(`DeviceID.vanillaGetDeviceID` with `-Dvitalite.unit.device-id=java`) against the native one (natives bound from
rust/host/target/release) on this machine and prints only whether they agree. The device id itself is a machine
identifier and is never printed or recorded. Run from anywhere:

    python rust/tools/corpus/device-id/probe.py
"""
from __future__ import annotations

import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path


def java_home() -> Path:
    home = os.environ.get("JAVA_HOME")
    if home and (Path(home) / "bin" / "java.exe").exists():
        return Path(home)
    candidates = sorted(Path.home().glob(".gradle/jdks/jdk-11*/bin/java.exe"))
    if candidates:
        return candidates[0].parent.parent
    raise SystemExit("no JDK 11 found: set JAVA_HOME")


def native_lib(release: Path) -> Path:
    suffixes = {".dll", ".so", ".dylib"}
    for path in sorted(release.glob("vitalite_jni.*")) + sorted(release.glob("libvitalite_jni.*")):
        if path.suffix in suffixes:
            return path
    raise SystemExit(f"no vitalite_jni library in {release}: build rust/host first (cargo build --release)")


def classpath(root: Path, env: dict) -> str:
    cmd = ["cmd.exe", "/c", "gradlew.bat", "-q", "-I", r"rust\tools\print-classpath.gradle",
           ":base-api:jar", "printAllDepCp", "--no-daemon"]
    out = subprocess.run(cmd, cwd=root, env=env, capture_output=True, text=True, timeout=900)
    lines = [line.strip() for line in out.stdout.splitlines() if line.strip()]
    if out.returncode != 0 or not lines:
        raise SystemExit(f"printAllDepCp failed:\n{out.stdout}\n{out.stderr}")
    return lines[-1]


def main() -> int:
    root = Path(__file__).resolve().parents[3]
    here = Path(__file__).resolve().parent
    home = java_home()
    java = str(home / "bin" / "java.exe")
    javac = str(home / "bin" / "javac.exe")
    env = dict(os.environ)
    env["JAVA_HOME"] = str(home)
    env.setdefault("TMP", str(Path.home() / "AppData" / "Local" / "Temp"))
    env.setdefault("TEMP", env["TMP"])
    root = Path(__file__).resolve().parents[4]
    lib = native_lib(root / "rust" / "host" / "target" / "release")
    cp = classpath(root, env)

    with tempfile.TemporaryDirectory(prefix="device-id-probe-") as tmp:
        subprocess.run([javac, "-cp", cp, "-d", tmp, str(here / "DeviceIdProbe.java")],
                       check=True, env=env, capture_output=True, text=True)
        # user.home points at the temp dir so nothing reads or writes the real ~/.runelite
        run = subprocess.run(
            [java, f"-Duser.home={tmp}", f"-Dvitalite.native.lib={lib}", "-cp", cp + os.pathsep + tmp,
             "DeviceIdProbe"],
            env=env, capture_output=True, text=True, timeout=300)
        sys.stdout.write(run.stdout)
        if run.returncode != 0:
            sys.stderr.write(run.stderr)
            return run.returncode
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
