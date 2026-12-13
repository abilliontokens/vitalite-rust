#!/usr/bin/env python3
"""Launch smoke tests for the vitalite native host executable.

Usage:
    python rust/tools/smoke.py --exe <path> [--jar <path>] [--app-args "..."] [--expect-log <regex>] help|badint|badport|client
    python rust/tools/smoke.py help|badint|badport|client --exe <path> [--jar <path>] [--app-args "..."] [--expect-log <regex>]
"""

from __future__ import annotations

import argparse
import datetime
import os
import re
import shlex
import signal
import socket
import subprocess
import sys
import threading
import time
from pathlib import Path


def make_env(jar: str | None) -> dict[str, str]:
    env = os.environ.copy()
    if jar is not None:
        env["VITALITE_JAR"] = str(Path(jar).resolve())
    else:
        env.pop("VITALITE_JAR", None)
    return env


def fail(reason: str) -> int:
    print(f"SMOKE FAIL: {reason}", flush=True)
    return 1


def ok(detail: str = "") -> int:
    if detail:
        print(f"SMOKE PASS ({detail})", flush=True)
    else:
        print("SMOKE PASS", flush=True)
    return 0


def run_help(exe: str, jar: str | None) -> int:
    try:
        proc = subprocess.run(
            [exe, "-help"],
            env=make_env(jar),
            capture_output=True,
            text=True,
            timeout=120,
        )
    except subprocess.TimeoutExpired:
        return fail("timed out after 120s")
    except OSError as exc:
        return fail(f"failed to start executable: {exc}")

    if proc.returncode != 0:
        return fail(
            f"exit code {proc.returncode} (expected 0); stdout={proc.stdout!r} stderr={proc.stderr!r}"
        )
    if "Usage: vitalite [options]" not in proc.stdout:
        return fail(f"stdout missing 'Usage: vitalite [options]': {proc.stdout!r}")
    if "-J<option>" not in proc.stdout:
        return fail(f"stdout missing '-J<option>': {proc.stdout!r}")
    return ok("help")


def run_badint(exe: str, jar: str | None) -> int:
    try:
        proc = subprocess.run(
            [exe, "-world", "abc"],
            env=make_env(jar),
            capture_output=True,
            text=True,
            timeout=120,
        )
    except subprocess.TimeoutExpired:
        return fail("timed out after 120s")
    except OSError as exc:
        return fail(f"failed to start executable: {exc}")

    if proc.returncode != 1:
        return fail(
            f"exit code {proc.returncode} (expected 1); stdout={proc.stdout!r} stderr={proc.stderr!r}"
        )
    if "needs a whole number" not in proc.stderr:
        return fail(f"stderr missing 'needs a whole number': {proc.stderr!r}")
    return ok("badint")

def run_badport(exe: str, jar: str | None, app_args: list[str]) -> int:
    cmd = [exe, "-safeLaunch", "--launcherCom", "abc", *app_args]
    try:
        proc = subprocess.run(
            cmd,
            env=make_env(jar),
            capture_output=True,
            text=True,
            timeout=300,
        )
    except subprocess.TimeoutExpired:
        return fail("badport timed out after 300s")
    except OSError as exc:
        return fail(f"failed to start executable: {exc}")

    if proc.returncode != 1:
        return fail(
            f"exit code {proc.returncode} (expected 1); stdout={proc.stdout!r} stderr={proc.stderr!r}"
        )
    expected = 'java.lang.NumberFormatException: For input string: "abc"'
    if expected not in proc.stderr:
        return fail(f"stderr missing {expected!r}: {proc.stderr!r}")
    return ok("badport")



def terminate_tree(proc: subprocess.Popen[bytes]) -> None:
    if proc.poll() is not None:
        return
    try:
        if sys.platform == "win32":
            subprocess.run(
                ["taskkill", "/T", "/F", "/PID", str(proc.pid)],
                capture_output=True,
                timeout=30,
            )
        else:
            try:
                os.killpg(os.getpgid(proc.pid), signal.SIGKILL)
            except ProcessLookupError:
                pass
    except Exception:
        try:
            proc.kill()
        except Exception:
            pass
    try:
        proc.wait(timeout=15)
    except Exception:
        pass


def vitalite_today_log_path() -> Path:
    home = Path.home()
    today = datetime.date.today().strftime("%Y-%m-%d")
    return home / ".runelite" / "vitalite" / "logs" / f"vitalite-{today}.log"


def candidate_log_paths() -> list[Path]:
    home = Path.home()
    return [
        home / ".runelite" / "logs" / "client.log",
        vitalite_today_log_path(),
    ]


def file_size_or_zero(path: Path) -> int:
    try:
        return path.stat().st_size
    except OSError:
        return 0


def read_new_text(path: Path, initial_offsets: dict[Path, int]) -> str:
    if not path.exists():
        return ""
    try:
        size = path.stat().st_size
        start_off = initial_offsets.get(path, 0)
        if size < start_off:
            start_off = 0
            initial_offsets[path] = 0
        if size == start_off:
            return ""
        with path.open("rb") as fh:
            fh.seek(start_off)
            data = fh.read()
        return data.decode("utf-8", errors="replace")
    except OSError:
        return ""


def check_log_for_init(
    paths: list[Path], initial_offsets: dict[Path, int]
) -> Path | None:
    needle = "Client initialization took"
    for p in paths:
        text = read_new_text(p, initial_offsets)
        if needle in text:
            return p
    return None


def check_log_for_regex(
    path: Path, initial_offsets: dict[Path, int], pattern: re.Pattern[str]
) -> bool:
    text = read_new_text(path, initial_offsets)
    if not text:
        return False
    for line in text.splitlines():
        if pattern.search(line):
            return True
    return False


def run_client(
    exe: str,
    jar: str | None,
    app_args: list[str],
    expect_log: str | None,
) -> int:
    expect_pattern = re.compile(expect_log) if expect_log is not None else None
    sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    sock.bind(("127.0.0.1", 0))
    port = sock.getsockname()[1]
    sock.listen(4)
    sock.settimeout(1.0)

    done_event = threading.Event()
    stop_listener = threading.Event()

    def accept_loop() -> None:
        while not stop_listener.is_set():
            try:
                conn, _ = sock.accept()
            except socket.timeout:
                continue
            except OSError:
                break
            try:
                conn.settimeout(2.0)
                buf = b""
                while not stop_listener.is_set():
                    try:
                        chunk = conn.recv(4096)
                    except socket.timeout:
                        continue
                    if not chunk:
                        break
                    buf += chunk
                    for line in buf.splitlines():
                        if line.decode("utf-8", errors="replace").strip() == "Done":
                            done_event.set()
                            return
            except OSError:
                pass
            finally:
                try:
                    conn.close()
                except OSError:
                    pass

    listener = threading.Thread(target=accept_loop, daemon=True)
    listener.start()

    vitalite_log = vitalite_today_log_path()
    log_paths = candidate_log_paths()
    initial_offsets = {p: file_size_or_zero(p) for p in log_paths}
    start_time = time.monotonic()

    popen_kwargs: dict[str, object] = {
        "env": make_env(jar),
    }
    if sys.platform != "win32":
        popen_kwargs["start_new_session"] = True

    cmd = [exe, "-safeLaunch", "--launcherCom", str(port), *app_args]
    try:
        proc = subprocess.Popen(cmd, **popen_kwargs)
    except OSError as exc:
        stop_listener.set()
        sock.close()
        return fail(f"failed to start executable: {exc}")

    try:
        deadline = start_time + 300.0
        init_log: Path | None = None
        init_seen_at: float | None = None
        expect_seen_at: float | None = None if expect_pattern is not None else 0.0

        while time.monotonic() < deadline:
            if proc.poll() is not None:
                return fail(f"process exited early with code {proc.returncode}")

            if init_log is None:
                init_log = check_log_for_init(log_paths, initial_offsets)
                if init_log is not None:
                    init_seen_at = time.monotonic()

            if expect_pattern is not None and expect_seen_at is None:
                if check_log_for_regex(vitalite_log, initial_offsets, expect_pattern):
                    expect_seen_at = time.monotonic()

            if (
                done_event.is_set()
                and init_log is not None
                and init_seen_at is not None
                and expect_seen_at is not None
            ):
                last_awaited = max(init_seen_at, expect_seen_at)
                remaining_stay = 15.0 - (time.monotonic() - last_awaited)
                if remaining_stay > 0:
                    end_wait = time.monotonic() + remaining_stay
                    while time.monotonic() < end_wait:
                        if proc.poll() is not None:
                            return fail(
                                f"process died within 15s after client init (exit code {proc.returncode})"
                            )
                        time.sleep(0.5)
                if proc.poll() is not None:
                    return fail(
                        f"process died right after 15s stability window (exit code {proc.returncode})"
                    )
                return ok(f"client initialized (log={init_log.name}, port={port})")

            time.sleep(0.5)

        missing = []
        if not done_event.is_set():
            missing.append("Done on --launcherCom listener")
        if init_log is None:
            missing.append("'Client initialization took' in client/vitalite log")
        if expect_pattern is not None and expect_seen_at is None:
            missing.append(f"pattern {expect_log!r} in {vitalite_log.name}")
        return fail(f"timed out after 300s waiting for: {', '.join(missing)}")
    finally:
        stop_listener.set()
        try:
            sock.close()
        except OSError:
            pass
        terminate_tree(proc)


def parse_args(argv: list[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description="VitaLite Rust host launch smoke tests")
    parser.add_argument(
        "mode",
        choices=["help", "badint", "badport", "client"],
        help="Smoke test mode",
    )
    parser.add_argument("--exe", required=True, help="Path to vitalite executable")
    parser.add_argument("--jar", default=None, help="Path to VitaLite jar (sets VITALITE_JAR)")
    parser.add_argument(
        "--app-args",
        default="",
        help="Extra arguments appended to client and badport invocations",
    )
    parser.add_argument(
        "--expect-log",
        default=None,
        help="Regex that must also match a new line in vitalite-<today>.log during client smoke",
    )
    return parser.parse_args(argv)


def main(argv: list[str]) -> int:
    args = parse_args(argv)
    extra_args = shlex.split(args.app_args) if args.app_args else []
    if args.mode == "help":
        return run_help(args.exe, args.jar)
    if args.mode == "badint":
        return run_badint(args.exe, args.jar)
    if args.mode == "badport":
        return run_badport(args.exe, args.jar, extra_args)
    return run_client(args.exe, args.jar, extra_args, args.expect_log)
if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
