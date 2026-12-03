#!/usr/bin/env python3
"""
Interactive local 3-node Magic Mirror sandbox.

Spins up 1 SQLite coordinator + 3 synced folders (alpha, beta, gamma) in a temp
directory so you can test multi-node sync, conflicts, and Finder join keys on a
single machine in seconds.

Usage:
    python3 scripts/sandbox.py [--nodes 3] [--repo sandbox] [--keep]
"""

import argparse
import json
import os
import secrets
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def http_json(url: str, token: str = "", method: str = "GET", payload=None):
    headers = {}
    if token:
        headers["Authorization"] = f"Bearer {token}"
    data = None
    if payload is not None:
        headers["Content-Type"] = "application/json"
        data = json.dumps(payload).encode()
    req = urllib.request.Request(url, data=data, headers=headers, method=method)
    with urllib.request.urlopen(req, timeout=5) as resp:
        return json.loads(resp.read().decode())


def wait_for_health(base_url: str, timeout: float = 10.0):
    deadline = time.time() + timeout
    while time.time() < deadline:
        try:
            data = http_json(f"{base_url}/v1/health")
            if data.get("status") == "ok":
                return
        except Exception:
            time.sleep(0.15)
    raise RuntimeError(f"Coordinator did not become healthy at {base_url}")


def ensure_mirror_binary() -> Path:
    binary = ROOT / "target" / "debug" / "mirror"
    if not binary.exists():
        print("==> Building mirror CLI...")
        subprocess.run(["cargo", "build", "-p", "mirror-cli", "--bin", "mirror"], cwd=ROOT, check=True)
    return binary


def main():
    parser = argparse.ArgumentParser(description="Interactive multi-node Magic Mirror sandbox")
    parser.add_argument("--nodes", type=int, default=3, help="Number of local peer folders (default: 3)")
    parser.add_argument("--repo", default="sandbox", help="Repository ID (default: sandbox)")
    parser.add_argument("--keep", action="store_true", help="Keep sandbox directory on exit")
    args = parser.parse_args()

    binary = ensure_mirror_binary()
    lab = Path(tempfile.mkdtemp(prefix="magic-mirror-sandbox."))
    procs = []

    def cleanup(*_):
        for p in reversed(procs):
            if p.poll() is None:
                p.terminate()
        for p in reversed(procs):
            try:
                p.wait(timeout=3)
            except subprocess.TimeoutExpired:
                p.kill()
        if not args.keep:
            shutil.rmtree(lab, ignore_errors=True)
            print(f"\nCleaned up {lab}")
        else:
            print(f"\nKept sandbox directory: {lab}")

    signal.signal(signal.SIGINT, lambda *_: sys.exit(0))
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(0))

    try:
        coord_port = free_port()
        base_url = f"http://127.0.0.1:{coord_port}"
        peer_secret = secrets.token_hex(32)
        admin_secret = secrets.token_hex(32)

        devices = [
            {
                "id": "sandbox-admin",
                "secret": admin_secret,
                "peer": "",
                "write": True,
                "principal": "sandbox",
                "deviceName": "Sandbox Admin",
                "hostId": "host-admin",
                "role": "admin",
            }
        ]
        devices_path = lab / "devices.json"
        devices_path.write_text(json.dumps(devices, indent=2))
        os.chmod(devices_path, 0o600)

        env = os.environ.copy()
        env["MIRROR_PEER_SECRET"] = peer_secret

        coord_log = open(lab / "coordinator.log", "w")
        procs.append(
            subprocess.Popen(
                [
                    str(binary),
                    "coordinator",
                    "--listen",
                    f"127.0.0.1:{coord_port}",
                    "--devices",
                    str(devices_path),
                    "--db",
                    str(lab / "coordinator.sqlite"),
                    "--advertise",
                    base_url,
                ],
                env=env,
                stdout=coord_log,
                stderr=subprocess.STDOUT,
            )
        )
        wait_for_health(base_url)

        http_json(
            f"{base_url}/v1/repos",
            token=admin_secret,
            method="POST",
            payload={"id": args.repo, "name": f"Sandbox ({args.repo})", "minIndependentCopies": 1},
        )

        names = ["alpha", "beta", "gamma", "delta", "epsilon"]
        node_dirs = []
        for idx in range(args.nodes):
            name = names[idx] if idx < len(names) else f"node-{idx + 1}"
            root_dir = lab / name
            state_dir = lab / f"{name}-state"
            root_dir.mkdir(parents=True, exist_ok=True)
            state_dir.mkdir(parents=True, exist_ok=True)
            peer_port = free_port()

            inv = http_json(
                f"{base_url}/v1/repos/{args.repo}/invites",
                token=admin_secret,
                method="POST",
                payload={"role": "write", "ttlSeconds": 3600, "maxUses": 1, "advertiseServer": base_url},
            )
            joined = http_json(
                f"{base_url}/v1/join",
                method="POST",
                payload={
                    "inviteCode": inv["invite"]["code"],
                    "repoId": args.repo,
                    "deviceId": name,
                    "deviceName": f"Sandbox {name}",
                    "principal": "sandbox",
                    "hostId": f"host-{name}",
                    "peerUrl": f"http://127.0.0.1:{peer_port}",
                },
            )

            node_env = env.copy()
            node_env["MIRROR_DEVICE_SECRET"] = joined["secret"]
            node_log = open(lab / f"{name}.log", "w")
            procs.append(
                subprocess.Popen(
                    [
                        str(binary),
                        "agent",
                        "--repo",
                        args.repo,
                        "--root",
                        str(root_dir),
                        "--state",
                        str(state_dir),
                        "--listen",
                        f"127.0.0.1:{peer_port}",
                        "--server",
                        base_url,
                        "--quiet",
                        "1s",
                    ],
                    env=node_env,
                    stdout=node_log,
                    stderr=subprocess.STDOUT,
                )
            )
            node_dirs.append((name, root_dir))

        read_inv = http_json(
            f"{base_url}/v1/repos/{args.repo}/invites",
            token=admin_secret,
            method="POST",
            payload={"role": "read", "ttlSeconds": 86400, "maxUses": 10, "advertiseServer": base_url},
        )["key"]
        write_inv = http_json(
            f"{base_url}/v1/repos/{args.repo}/invites",
            token=admin_secret,
            method="POST",
            payload={"role": "write", "ttlSeconds": 86400, "maxUses": 10, "advertiseServer": base_url},
        )["key"]

        print(f"\nMagic Mirror {args.nodes}-node sandbox running at {base_url}")
        print(f"Sandbox root: {lab}")
        for name, path in node_dirs:
            print(f"  - {name:8s}: {path}")
        print(f"\nRead invite key : {read_inv}")
        print(f"Write invite key: {write_inv}")
        print("\nEdit files in any folder above to watch them sync. Press Ctrl-C to stop.\n")

        last_seq = -1
        while True:
            time.sleep(1.5)
            snap = http_json(f"{base_url}/v1/repos/{args.repo}/snapshot", token=admin_secret)
            seq = snap.get("sequence", 0)
            if seq != last_seq:
                files = [p for p, e in snap.get("entries", {}).items() if e.get("manifest")]
                conflicts = [p for p, e in snap.get("entries", {}).items() if e.get("conflict")]
                print(f"[seq {seq}] {len(files)} files, {len(conflicts)} conflicts")
                last_seq = seq
    finally:
        cleanup()


if __name__ == "__main__":
    main()
