#!/usr/bin/env python3
"""Launch smoke tests for the vitalite native host executable.

Usage:
    python rust/tools/smoke.py --exe <path> [--jar <path>] [--app-args "..."] [--expect-log <regex>] [--jvm <opt>]... help|badint|badport|client|mem
    python rust/tools/smoke.py help|badint|badport|client|mem --exe <path> [--jar <path>] [--app-args "..."] [--expect-log <regex>] [--jvm <opt>]...

`client` and `mem` start the client the way the launcher does; each `--jvm <opt>` becomes a
`-J<opt>` token right after the executable. `mem` samples the process every 2 s until 60 s after
`Client initialization took`, prints one `MEM {...}` JSON line per sample and ends with
`MEMSUMMARY steady_private=<median private bytes of the last 20 s> steady_ws=<median working set>
steady_private_ws=<median private working set> peak_private=<highest private bytes the kernel
saw, or of the samples> init_ms=<n> [gc_heap_used_mb=<n> gc_heap_committed_mb=<n>]`. Private
bytes are the commit charge (`PagefileUsage`) on Windows and `Private_Dirty + Private_Clean` of
`smaps_rollup` on Linux; the private working set is `PrivateWorkingSetSize` there and the same
as the private bytes on Linux.
"""

from __future__ import annotations

import argparse
import datetime
import json
import os
import re
import shlex
import signal
import socket
import statistics
import subprocess
import sys
import tempfile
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


def parse_init_ms(path: Path, initial_offsets: dict[Path, int]) -> int:
    """The `<n>` of `Client initialization took <n>ms` in the new text of `path` (0 when absent)."""
    found = _INIT_MS_LINE.search(read_new_text(path, initial_offsets))
    return int(found.group(1)) if found else 0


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


class ClientLaunch:
    """One `-safeLaunch --launcherCom <ephemeral port>` client start with its `Done` listener
    and log-offset watch. Shared by the `client` and `mem` modes; `jvm_opts` are passed as
    `-J<opt>` tokens right after the executable."""

    def __init__(
        self, exe: str, jar: str | None, app_args: list[str], jvm_opts: list[str]
    ) -> None:
        self.sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        self.sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self.sock.bind(("127.0.0.1", 0))
        self.port = self.sock.getsockname()[1]
        self.sock.listen(4)
        self.sock.settimeout(1.0)

        self.done_event = threading.Event()
        self._stop_listener = threading.Event()
        threading.Thread(target=self._accept_loop, daemon=True).start()

        self.vitalite_log = vitalite_today_log_path()
        self.log_paths = candidate_log_paths()
        self.initial_offsets = {p: file_size_or_zero(p) for p in self.log_paths}
        self.start_time = time.monotonic()
        self.init_log: Path | None = None
        self.init_seen_at: float | None = None

        popen_kwargs: dict[str, object] = {"env": make_env(jar)}
        if sys.platform != "win32":
            popen_kwargs["start_new_session"] = True

        self.cmd = [
            exe,
            *(f"-J{opt}" for opt in jvm_opts),
            "-safeLaunch",
            "--launcherCom",
            str(self.port),
            *app_args,
        ]
        try:
            self.proc: subprocess.Popen[bytes] = subprocess.Popen(
                self.cmd, **popen_kwargs
            )
        except OSError:
            self.stop()
            raise

    def _accept_loop(self) -> None:
        while not self._stop_listener.is_set():
            try:
                conn, _ = self.sock.accept()
            except socket.timeout:
                continue
            except OSError:
                break
            try:
                conn.settimeout(2.0)
                buf = b""
                while not self._stop_listener.is_set():
                    try:
                        chunk = conn.recv(4096)
                    except socket.timeout:
                        continue
                    if not chunk:
                        break
                    buf += chunk
                    for line in buf.splitlines():
                        if line.decode("utf-8", errors="replace").strip() == "Done":
                            self.done_event.set()
                            return
            except OSError:
                pass
            finally:
                try:
                    conn.close()
                except OSError:
                    pass

    def check_init(self) -> Path | None:
        """The client log holding a new `Client initialization took` line (None until then)."""
        if self.init_log is None:
            self.init_log = check_log_for_init(self.log_paths, self.initial_offsets)
            if self.init_log is not None:
                self.init_seen_at = time.monotonic()
        return self.init_log

    def stop(self) -> None:
        """Ends the `Done` listener and terminates the process tree, if it was started."""
        self._stop_listener.set()
        try:
            self.sock.close()
        except OSError:
            pass
        proc = getattr(self, "proc", None)
        if proc is not None:
            terminate_tree(proc)


def run_client(
    exe: str,
    jar: str | None,
    app_args: list[str],
    expect_log: str | None,
    jvm_opts: list[str],
) -> int:
    expect_pattern = re.compile(expect_log) if expect_log is not None else None
    try:
        launch = ClientLaunch(exe, jar, app_args, jvm_opts)
    except OSError as exc:
        return fail(f"failed to start executable: {exc}")

    try:
        deadline = launch.start_time + 300.0
        expect_seen_at: float | None = None if expect_pattern is not None else 0.0

        while time.monotonic() < deadline:
            if launch.proc.poll() is not None:
                return fail(f"process exited early with code {launch.proc.returncode}")

            init_log = launch.check_init()

            if expect_pattern is not None and expect_seen_at is None:
                if check_log_for_regex(
                    launch.vitalite_log, launch.initial_offsets, expect_pattern
                ):
                    expect_seen_at = time.monotonic()

            if (
                launch.done_event.is_set()
                and init_log is not None
                and launch.init_seen_at is not None
                and expect_seen_at is not None
            ):
                last_awaited = max(launch.init_seen_at, expect_seen_at)
                remaining_stay = 15.0 - (time.monotonic() - last_awaited)
                if remaining_stay > 0:
                    end_wait = time.monotonic() + remaining_stay
                    while time.monotonic() < end_wait:
                        if launch.proc.poll() is not None:
                            return fail(
                                f"process died within 15s after client init (exit code {launch.proc.returncode})"
                            )
                        time.sleep(0.5)
                if launch.proc.poll() is not None:
                    return fail(
                        f"process died right after 15s stability window (exit code {launch.proc.returncode})"
                    )
                return ok(f"client initialized (log={init_log.name}, port={launch.port})")

            time.sleep(0.5)

        missing = []
        if not launch.done_event.is_set():
            missing.append("Done on --launcherCom listener")
        if launch.init_log is None:
            missing.append("'Client initialization took' in client/vitalite log")
        if expect_pattern is not None and expect_seen_at is None:
            missing.append(f"pattern {expect_log!r} in {launch.vitalite_log.name}")
        return fail(f"timed out after 300s waiting for: {', '.join(missing)}")
    finally:
        launch.stop()


MEM_INTERVAL = 2.0
MEM_IDLE_SECONDS = 60.0
MEM_STEADY_SECONDS = 20.0
MEM_TIMEOUT_SECONDS = 300.0
MEM_ALERTS = (
    "OutOfMemoryError: Metaspace",
    "CodeCache is full",
    "code cache is full",
    "StackOverflowError",
)
_INIT_MS_LINE = re.compile(r"Client initialization took (\d+)ms")
_GC_HEAP_LINE = re.compile(r"(\d+)M->(\d+)M\((\d+)M\)")

if sys.platform == "win32":
    import ctypes
    from ctypes import wintypes

    class _ProcessMemoryCounters(ctypes.Structure):
        """`PROCESS_MEMORY_COUNTERS_EX2`: the 10 fields of `PROCESS_MEMORY_COUNTERS`,
        then `PrivateUsage` (the `_EX` layout, 80 bytes on x64), `PrivateWorkingSetSize`
        and `SharedCommitUsage` (96 bytes on x64)."""

        _fields_ = [
            ("cb", wintypes.DWORD),
            ("PageFaultCount", wintypes.DWORD),
            ("PeakWorkingSetSize", ctypes.c_size_t),
            ("WorkingSetSize", ctypes.c_size_t),
            ("QuotaPeakPagedPoolUsage", ctypes.c_size_t),
            ("QuotaPagedPoolUsage", ctypes.c_size_t),
            ("QuotaPeakNonPagedPoolUsage", ctypes.c_size_t),
            ("QuotaNonPagedPoolUsage", ctypes.c_size_t),
            ("PagefileUsage", ctypes.c_size_t),
            ("PeakPagefileUsage", ctypes.c_size_t),
            ("PrivateUsage", ctypes.c_size_t),
            ("PrivateWorkingSetSize", ctypes.c_size_t),
            ("SharedCommitUsage", ctypes.c_ulonglong),
        ]

    # `cb` of the `_EX` layout: the struct without `PrivateWorkingSetSize` (SIZE_T) and
    # `SharedCommitUsage` (ULONGLONG)
    _EX_CB = (
        ctypes.sizeof(_ProcessMemoryCounters)
        - ctypes.sizeof(ctypes.c_size_t)
        - ctypes.sizeof(ctypes.c_ulonglong)
    )

    _PROCESS_QUERY_INFORMATION = 0x0400
    _PROCESS_VM_READ = 0x0010
    _kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    _kernel32.OpenProcess.restype = wintypes.HANDLE
    _kernel32.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
    _kernel32.CloseHandle.argtypes = [wintypes.HANDLE]
    _psapi = ctypes.WinDLL("psapi", use_last_error=True)
    _psapi.GetProcessMemoryInfo.restype = wintypes.BOOL
    _psapi.GetProcessMemoryInfo.argtypes = [
        wintypes.HANDLE,
        ctypes.POINTER(_ProcessMemoryCounters),
        wintypes.DWORD,
    ]


class MemorySampler:
    """Memory figures of one process: working set (`ws`), private bytes (`private`), the
    resident private part of the working set (`private_ws`) and the peaks the kernel
    tracked (`peak_ws`, on Windows also `peak_private`). Windows reads
    `GetProcessMemoryInfo` (`PROCESS_MEMORY_COUNTERS_EX2`; `_EX` when that is rejected),
    where `PagefileUsage` is the private commit charge and `PrivateWorkingSetSize` the
    private working set (Task Manager's "Memory" column); Linux reads `/proc/<pid>/status`
    and, when readable, the private lines of `smaps_rollup` (else `private` is `VmRSS`;
    `private_source` names which, and `private_ws` equals `private`)."""

    def __init__(self, pid: int) -> None:
        self.pid = pid
        self._handle: object = None
        if sys.platform == "win32":
            self._handle = _kernel32.OpenProcess(
                _PROCESS_QUERY_INFORMATION | _PROCESS_VM_READ, False, pid
            )
            if not self._handle:
                raise OSError(ctypes.get_last_error(), "OpenProcess")

    def sample(self) -> dict[str, object] | None:
        if sys.platform == "win32":
            counters = _ProcessMemoryCounters(cb=ctypes.sizeof(_ProcessMemoryCounters))
            if _psapi.GetProcessMemoryInfo(
                self._handle, ctypes.byref(counters), counters.cb
            ):
                private_ws, ws_source = (
                    counters.PrivateWorkingSetSize,
                    "PrivateWorkingSetSize",
                )
            else:
                counters.cb = _EX_CB
                if not _psapi.GetProcessMemoryInfo(
                    self._handle, ctypes.byref(counters), counters.cb
                ):
                    return None
                private_ws, ws_source = counters.WorkingSetSize, "ws"
            return {
                "ws": counters.WorkingSetSize,
                "peak_ws": counters.PeakWorkingSetSize,
                "private": counters.PagefileUsage,
                "peak_private": counters.PeakPagefileUsage,
                "private_source": "PagefileUsage",
                "private_ws": private_ws,
                "private_ws_source": ws_source,
            }
        return _linux_memory(self.pid)

    def close(self) -> None:
        if self._handle:
            _kernel32.CloseHandle(self._handle)
            self._handle = None


def _proc_kb(path: str, key: str) -> int | None:
    """`<key>:  <n> kB` from one `/proc` file, in bytes (None when absent or unreadable)."""
    try:
        with open(path, encoding="ascii", errors="replace") as fh:
            for line in fh:
                if line.startswith(f"{key}:"):
                    return int(line.split()[1]) * 1024
    except (OSError, ValueError, IndexError):
        pass
    return None


def _linux_memory(pid: int) -> dict[str, object] | None:
    status = f"/proc/{pid}/status"
    ws = _proc_kb(status, "VmRSS")
    if ws is None:
        return None
    rollup = f"/proc/{pid}/smaps_rollup"
    dirty = _proc_kb(rollup, "Private_Dirty")
    clean = _proc_kb(rollup, "Private_Clean")
    if dirty is None or clean is None:
        private, source = ws, "VmRSS"
    else:
        private, source = dirty + clean, "smaps_rollup"
    return {
        "ws": ws,
        "peak_ws": _proc_kb(status, "VmHWM") or 0,
        "private": private,
        "private_source": source,
        "private_ws": private,
        "private_ws_source": source,
    }


def _read_text(path: Path) -> str:
    try:
        return path.read_text(encoding="utf-8", errors="replace")
    except OSError:
        return ""


def _xlog_file(opt: str) -> str | None:
    """The `file=` target of one `-Xlog…` option (None when it logs elsewhere), split as
    HotSpot splits it: a name in quotation marks, or an unquoted name ending at the next
    `:` (a drive letter's excepted)."""
    if "file=" not in opt:
        return None
    rest = opt.split("file=", 1)[1]
    if rest.startswith('"'):
        return rest[1:].partition('"')[0] or None
    name = re.match(r"[A-Za-z]:[^:]*|[^:]*", rest).group(0)
    return name or None


def _gc_heap(gc_text: str) -> tuple[int, int] | None:
    """Heap used after collection and the heap capacity (MB) of the last
    `before->after(capacity)` GC line of a `-Xlog:gc` file."""
    last = None
    for line in gc_text.splitlines():
        found = _GC_HEAP_LINE.search(line)
        if found:
            last = found
    return (int(last.group(2)), int(last.group(3))) if last else None


def _print_sample(sample: dict[str, object]) -> None:
    print("MEM " + json.dumps(sample, separators=(",", ":")), flush=True)


def _mem_measure(launch: ClientLaunch, gc_file: Path | None) -> int:
    """Samples the launched client every `MEM_INTERVAL` until `MEM_IDLE_SECONDS` after the
    init line, stops it and prints the summary. The caller stops the launch and deletes a
    GC log it owns."""
    try:
        sampler = MemorySampler(launch.proc.pid)
    except OSError as exc:
        return fail(f"failed to open the client process for sampling: {exc}")

    samples: list[dict[str, object]] = []
    init_log: Path | None = None
    init_seen_at = 0.0
    try:
        next_sample_at = 0.0
        init_marked = False
        while True:
            now = time.monotonic()
            if launch.proc.poll() is not None:
                return fail(
                    f"process exited before the idle window ended (exit code {launch.proc.returncode})"
                )
            seen = launch.check_init()
            if seen is not None and launch.done_event.is_set():
                if now >= launch.init_seen_at + MEM_IDLE_SECONDS:
                    init_log, init_seen_at = seen, launch.init_seen_at
                    break
            elif now >= launch.start_time + MEM_TIMEOUT_SECONDS:
                missing = []
                if not launch.done_event.is_set():
                    missing.append("Done on --launcherCom listener")
                if seen is None:
                    missing.append("'Client initialization took' in client/vitalite log")
                return fail(f"timed out after 300s waiting for: {', '.join(missing)}")
            if now >= next_sample_at:
                figures = sampler.sample()
                if figures is not None:
                    if seen is not None:
                        point = "idle" if init_marked else "init"
                        init_marked = True
                    else:
                        point = "done" if launch.done_event.is_set() else "launch"
                    sample = {
                        "t": round(now - launch.start_time, 1),
                        "point": point,
                        **figures,
                    }
                    samples.append(sample)
                    _print_sample(sample)
                next_sample_at = now + MEM_INTERVAL
            time.sleep(min(0.5, max(0.0, next_sample_at - time.monotonic())))
        figures = sampler.sample()
        if figures is not None:
            sample = {
                "t": round(time.monotonic() - launch.start_time, 1),
                "point": "idle",
                **figures,
            }
            samples.append(sample)
            _print_sample(sample)
    finally:
        launch.stop()
        sampler.close()

    init_t = init_seen_at - launch.start_time
    steady = [
        s
        for s in samples
        if s["t"] - init_t >= MEM_IDLE_SECONDS - MEM_STEADY_SECONDS
    ]
    gc_text = _read_text(gc_file) if gc_file is not None else ""
    gc = _gc_heap(gc_text)
    parts = [
        f"steady_private={int(statistics.median(s['private'] for s in steady))}",
        f"steady_ws={int(statistics.median(s['ws'] for s in steady))}",
        f"steady_private_ws={int(statistics.median(s['private_ws'] for s in steady))}",
        f"peak_private={max(s.get('peak_private', s['private']) for s in samples)}",
        f"init_ms={parse_init_ms(init_log, launch.initial_offsets)}",
    ]
    if gc is not None:
        parts.extend((f"gc_heap_used_mb={gc[0]}", f"gc_heap_committed_mb={gc[1]}"))
    result = ok("mem")
    texts = (
        ("vitalite log", read_new_text(launch.vitalite_log, launch.initial_offsets)),
        ("GC log", gc_text),
    )
    for name, text in texts:
        for needle in MEM_ALERTS:
            if needle in text:
                print(f"MEMWARN {needle} in {name}", flush=True)
    print("MEMSUMMARY " + " ".join(parts), flush=True)
    return result


def run_mem(exe: str, jar: str | None, app_args: list[str], jvm_opts: list[str]) -> int:
    if sys.platform == "darwin":
        print("MEM UNSUPPORTED (darwin)", flush=True)
        return 1

    own_gc_log = not any(o.startswith("-Xlog") for o in jvm_opts)
    gc_file: Path | None = None
    if own_gc_log:
        fd, name = tempfile.mkstemp(prefix="vitalite-gc-", suffix=".log")
        os.close(fd)
        os.unlink(name)  # the JVM creates it; a file already there is rotated to `<name>.0`
        gc_file = Path(name)
        jvm_opts = [*jvm_opts, f'-Xlog:gc:file="{gc_file}"']
    else:
        gc_file = next(
            (Path(p) for o in jvm_opts if o.startswith("-Xlog") if (p := _xlog_file(o))),
            None,
        )

    try:
        try:
            launch = ClientLaunch(exe, jar, app_args, jvm_opts)
        except OSError as exc:
            return fail(f"failed to start executable: {exc}")
        return _mem_measure(launch, gc_file)
    finally:
        if own_gc_log and gc_file is not None:
            gc_file.unlink(missing_ok=True)


def _join_jvm_values(argv: list[str]) -> list[str]:
    """`--jvm <opt>` as `--jvm=<opt>`: argparse refuses an option value that starts with
    `-`, as every JVM option does. A trailing `--jvm` is left for argparse to reject."""
    joined = []
    i = 0
    while i < len(argv):
        if argv[i] == "--jvm" and i + 1 < len(argv):
            joined.append("--jvm=" + argv[i + 1])
            i += 2
        else:
            joined.append(argv[i])
            i += 1
    return joined


def parse_args(argv: list[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description="VitaLite Rust host launch smoke tests")
    parser.add_argument(
        "mode",
        choices=["help", "badint", "badport", "client", "mem"],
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
    parser.add_argument(
        "--jvm",
        action="append",
        default=[],
        metavar="OPT",
        help="JVM option passed as -J<opt> right after the executable (client and mem modes; repeatable)",
    )
    return parser.parse_args(_join_jvm_values(argv))


def main(argv: list[str]) -> int:
    args = parse_args(argv)
    extra_args = shlex.split(args.app_args) if args.app_args else []
    if args.mode == "help":
        return run_help(args.exe, args.jar)
    if args.mode == "badint":
        return run_badint(args.exe, args.jar)
    if args.mode == "badport":
        return run_badport(args.exe, args.jar, extra_args)
    if args.mode == "client":
        return run_client(args.exe, args.jar, extra_args, args.expect_log, args.jvm)
    return run_mem(args.exe, args.jar, extra_args, args.jvm)
if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
