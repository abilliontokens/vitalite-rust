#!/usr/bin/env python3
"""Download the four platform vitalite executables from the latest green rust-port CI run
into rust/dist/<platform>/.
"""

from __future__ import annotations

import argparse
import json
import shutil
import subprocess
import sys
from pathlib import Path

PLATFORMS = [
    ("windows-x64", "vitalite.exe"),
    ("linux-x64", "vitalite"),
    ("macos-x64", "vitalite"),
    ("macos-arm64", "vitalite"),
]


def latest_green_run_id(repo: str, branch: str) -> str:
    out = subprocess.check_output(
        [
            "gh",
            "run",
            "list",
            "-R",
            repo,
            "--workflow",
            "rust-port.yml",
            "--branch",
            branch,
            "--status",
            "success",
            "--limit",
            "1",
            "--json",
            "databaseId,headSha,createdAt",
        ],
        text=True,
    )
    runs = json.loads(out)
    if not runs:
        raise RuntimeError(f"No successful rust-port.yml run found on {repo} branch {branch}")
    run = runs[0]
    print(f"Using run {run['databaseId']} (sha={run['headSha'][:8]}, created={run['createdAt']})")
    return str(run["databaseId"])


def main() -> int:
    parser = argparse.ArgumentParser(description="Fetch vitalite binaries from CI")
    parser.add_argument("--repo", default="abilliontokens/vitalite-rust", help="GitHub owner/repo")
    parser.add_argument("--run-id", default=None, help="Explicit GitHub Actions run ID")
    parser.add_argument("--branch", default="rust-port", help="Branch to query if --run-id omitted")
    args = parser.parse_args()

    repo_root = Path(__file__).resolve().parents[2]
    dist_root = repo_root / "rust" / "dist"
    run_id = args.run_id or latest_green_run_id(args.repo, args.branch)

    for platform, exe_name in PLATFORMS:
        target_dir = dist_root / platform
        if target_dir.exists():
            shutil.rmtree(target_dir)
        target_dir.mkdir(parents=True, exist_ok=True)
        artifact = f"vitalite-{platform}"
        print(f"Downloading {artifact} -> {target_dir}...", flush=True)
        subprocess.check_call(
            [
                "gh",
                "run",
                "download",
                run_id,
                "-R",
                args.repo,
                "-n",
                artifact,
                "-D",
                str(target_dir),
            ]
        )
        exe_path = target_dir / exe_name
        if not exe_path.is_file():
            raise RuntimeError(f"Expected {exe_path} after downloading {artifact}")
        print(f"  OK: {exe_path} ({exe_path.stat().st_size} bytes)")

    return 0


if __name__ == "__main__":
    sys.exit(main())
