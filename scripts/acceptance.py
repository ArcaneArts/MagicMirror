#!/usr/bin/env python3
import argparse
import hashlib
import http.client
import http.server
import json
import os
from pathlib import Path
import secrets
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.request


REPO = Path(__file__).resolve().parents[1]
RELEASE = "RELEASE.2025-09-07T16-13-09Z"


def passed(name):
    print("QA_EVT " + json.dumps(dict(event=name, status="pass")), flush=True)


def run(*args, **options):
    try:
        return subprocess.run(args, check=True, text=True, **options)
    except subprocess.CalledProcessError as error:
        if error.stderr:
            print(error.stderr, end="", file=sys.stderr)
        raise


def port():
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


def eventual(description, check, limit=35):
    end = time.monotonic() + limit
    while time.monotonic() < end:
        try:
            result = check()
            if result:
                return result
        except (FileNotFoundError, OSError, urllib.error.URLError):
            pass
        time.sleep(0.15)
    raise AssertionError(f"timed out: {description}")


class S3FaultProxy(http.server.ThreadingHTTPServer):
    daemon_threads = True

    def __init__(self, upstream):
        self.upstream = upstream
        self.cut_digest = None
        self.corrupt_digest = None
        self.pause_path = None
        self.interrupted = threading.Event()
        self.corrupted = threading.Event()
        self.paused = threading.Event()
        self.release = threading.Event()
        super().__init__(("127.0.0.1", 0), S3Forwarder)

    @property
    def url(self):
        return f"http://127.0.0.1:{self.server_port}"


class S3Forwarder(http.server.BaseHTTPRequestHandler):
    def forward(self):
        upstream = http.client.HTTPConnection(self.server.upstream, timeout=5)
        try:
            upstream.putrequest(self.command, self.path, skip_host=True, skip_accept_encoding=True)
            for name, value in self.headers.items():
                upstream.putheader(name, value)
            upstream.endheaders()
            size = int(self.headers.get("Content-Length", 0))
            if self.command == "GET" and self.path == self.server.pause_path:
                self.server.paused.set()
                assert self.server.release.wait(16), "timed out waiting for concurrent edit"
            cut = self.command == "PUT" and self.server.cut_digest and self.path.endswith("/" + self.server.cut_digest)
            if cut:
                assert size > 1024, size
                upstream.send(self.rfile.read(1024))
                upstream.sock.shutdown(socket.SHUT_WR)
                self.server.interrupted.set()
            elif size:
                upstream.send(self.rfile.read(size))
            response = upstream.getresponse()
            body = response.read()
            if (self.command == "GET" and self.server.corrupt_digest
                    and ("/objects/sha256/" + self.server.corrupt_digest) in self.path
                    and response.status == 200 and len(body) > 0):
                body = bytes([body[0] ^ 0xFF]) + body[1:]
                self.server.corrupted.set()
            self.send_response(response.status)
            for name, value in response.getheaders():
                if name.lower() not in {"transfer-encoding", "connection", "server", "date"}:
                    self.send_header(name, value)
            if response.getheader("Content-Length") is None:
                self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            if self.command != "HEAD":
                self.wfile.write(body)
        except (OSError, http.client.HTTPException):
            self.send_error(400 if self.command == "PUT" else 502)
        finally:
            upstream.close()

    do_GET = do_HEAD = do_PUT = forward

    def log_message(self, *_):
        pass


class Lab:
    def __init__(self, root, with_minio, minio_binary):
        self.root = root
        self.children = []
        self.env = os.environ.copy()
        self.env.update(MIRROR_PEER_SECRET=secrets.token_hex(32),
                        MIRROR_S3_ACCESS_KEY=secrets.token_hex(8), MIRROR_S3_SECRET_KEY=secrets.token_hex(24))
        self.listen = f"127.0.0.1:{port()}"
        self.server = f"http://{self.listen}"
        self.s3_address = f"127.0.0.1:{port()}"
        self.endpoint = f"http://{self.s3_address}"
        self.bucket = "magic-mirror-" + secrets.token_hex(6)
        self.devices = {}
        registrations = []
        for name in ("alpha", "beta", "finder"):
            directory = root / name
            directory.mkdir()
            token = secrets.token_hex(32)
            peer = f"127.0.0.1:{port()}" if name != "finder" else ""
            self.devices[name] = (directory, peer, token)
            registrations.append(dict(id=name, secret=token, peer=("http://" + peer if peer else ""), write=bool(peer)))
        self.config = root / "devices.json"
        self.config.write_text(json.dumps(registrations))
        self.config.chmod(0o600)
        self.db = root / "pg"
        self.socket_dir = root / "sock"
        self.socket_dir.mkdir(mode=0o700)
        self.dbport = str(port())
        self.env["MIRROR_POSTGRES_DSN"] = f"host={self.socket_dir} port={self.dbport} dbname=postgres sslmode=disable"
        self.minio_binary = minio_binary
        self.with_minio = with_minio
        self.binary = root / "mirror"
        self.qa_binary = root / "mirror-qa"
        self.proxy = None

    def spawn(self, label, *args, env=None):
        with (self.root / f"{label}.log").open("ab") as log:
            child = subprocess.Popen(args, env=env or self.env, stdout=log, stderr=subprocess.STDOUT)
        self.children.append(child)
        return child

    def start(self):
        run("cargo", "build", "-p", "mirror-cli", "--bin", "mirror", cwd=REPO)
        shutil.copy2(REPO / "target/debug/mirror", self.binary)
        run("initdb", "-D", self.db, "-A", "trust", "--no-instructions", stdout=subprocess.DEVNULL)
        self.pg = self.spawn("postgres", "postgres", "-D", self.db, "-h", "", "-k", self.socket_dir, "-p", self.dbport)
        eventual("local PostgreSQL socket", lambda: (self.socket_dir / f".s.PGSQL.{self.dbport}").is_socket())
        if self.with_minio:
            run("cargo", "build", "-p", "mirror-cli", "--bin", "mirror", "--features", "mirrorqa", cwd=REPO)
            shutil.copy2(REPO / "target/debug/mirror", self.qa_binary)
            self.start_minio()
            run(self.binary, "s3-init", "--s3", self.endpoint, "--bucket", self.bucket, env=self.env)
        self.start_coordinator(False)

    def start_minio(self):
        config = self.env | dict(MINIO_ROOT_USER=self.env["MIRROR_S3_ACCESS_KEY"],
                                 MINIO_ROOT_PASSWORD=self.env["MIRROR_S3_SECRET_KEY"],
                                 MINIO_BROWSER="off", MINIO_UPDATE="off")
        self.minio = self.spawn("minio", self.minio_binary, "server", self.root / "minio-data", "--address", self.s3_address,
                                "--console-address", f"127.0.0.1:{port()}", env=config)
        eventual("MinIO read health", lambda: urllib.request.urlopen(self.endpoint + "/minio/health/ready", timeout=1).status == 200)

    def start_coordinator(self, simulate, endpoint=None):
        args = ["coordinator", "--devices", self.config, "--listen", self.listen]
        if self.with_minio:
            args.extend(["--s3", endpoint or self.endpoint, "--bucket", self.bucket, "--s3-external"])
        env = self.env | {"MIRROR_SIMULATED_TOPOLOGY": "1" if simulate else "0"}
        self.coordinator = self.spawn("coordinator", self.qa_binary if simulate else self.binary, *args, env=env)
        eventual("authenticated collection read", self.snapshot)

    def start_agent(self, name, quiesced=False):
        directory, peer, token = self.devices[name]
        args = ["agent", "--root", directory, "--state", self.root / f"{name}-state", "--listen", peer, "--server", self.server]
        if quiesced:
            args.append("--quiesced-git")
        return self.spawn(name, self.binary, *args, env=self.env | {"MIRROR_DEVICE_SECRET": token})

    def request(self, route, method="GET", body=None, device="finder"):
        token = self.devices[device][2]
        request = urllib.request.Request(self.server + route, data=body, method=method, headers={"Authorization": f"Bearer {token}"})
        with urllib.request.urlopen(request, timeout=5) as response:
            return json.load(response)

    def snapshot(self):
        return self.request("/v1/snapshot")

    def command(self, *args):
        return run(self.binary, args[0], "--server", self.server, *args[1:], env=self.env | {"MIRROR_DEVICE_SECRET": self.devices["finder"][2]}, capture_output=True)

    @staticmethod
    def stop(child):
        if child.poll() is None:
            child.terminate()
            try:
                child.wait(timeout=8)
            except subprocess.TimeoutExpired:
                child.kill()
                child.wait(timeout=5)

    def close(self):
        for child in reversed(self.children):
            self.stop(child)
        if self.proxy is not None:
            self.proxy.shutdown()
            self.proxy.server_close()


def require_http_failure(check, status):
    try:
        check()
    except urllib.error.HTTPError as error:
        assert error.code == status, error
    else:
        raise AssertionError(f"expected HTTP {status}")


def bytes_at(path, value):
    return path.read_bytes() == value


def peer_scenario(lab):
    alpha, beta = (lab.devices[name][0] for name in ("alpha", "beta"))
    node_a = lab.start_agent("alpha")
    node_b = lab.start_agent("beta")
    (alpha / "hello").write_bytes(b"alpha")
    (alpha / "empty.txt").write_bytes(b"")
    script = alpha / "tool.sh"
    script.write_bytes(b"#!/bin/sh\necho ok\n")
    script.chmod(0o755)
    eventual("alpha to beta", lambda: bytes_at(beta / "hello", b"alpha") and bytes_at(beta / "empty.txt", b"")
             and bytes_at(beta / "tool.sh", b"#!/bin/sh\necho ok\n") and ((beta / "tool.sh").stat().st_mode & 0o777) == 0o755)
    (beta / "other").write_bytes(b"beta")
    eventual("beta to alpha", lambda: bytes_at(alpha / "other", b"beta"))
    (beta / "other").rename(beta / "renamed")
    eventual("rename converges", lambda: not (alpha / "other").exists() and bytes_at(alpha / "renamed", b"beta"))
    (alpha / "renamed").unlink()
    eventual("delete converges", lambda: not (beta / "renamed").exists())
    assert lab.snapshot()["entries"]["renamed"]["manifest"] is None
    passed("peer-write-rename-delete")

    # Verify unsaved local edits are never overwritten by incoming remote updates.
    (alpha / "hello").write_bytes(b"remote winner")
    remote_digest = hashlib.sha256(b"remote winner").hexdigest()
    (beta / "hello").write_bytes(b"unsaved local 0")
    unsaved_step = 1
    deadline = time.monotonic() + 12
    while lab.snapshot()["entries"]["hello"]["manifest"]["digest"] != remote_digest:
        assert time.monotonic() < deadline, "timed out waiting for alpha remote edit"
        (beta / "hello").write_bytes(f"unsaved local {unsaved_step}".encode())
        unsaved_step += 1
        time.sleep(0.2)
    # Give beta a couple of sync ticks while still dirty; remote update must NOT clobber beta/hello.
    time.sleep(0.6)
    expected_unsaved = f"unsaved local {unsaved_step - 1}".encode()
    assert bytes_at(beta / "hello", expected_unsaved), "remote update overwrote unsaved local edit"
    def live_conflict_converged():
        matches = list(alpha.glob("hello.conflict-beta-*"))
        return (len(matches) == 1 and bytes_at(matches[0], expected_unsaved)
                and bytes_at(beta / matches[0].name, expected_unsaved) and bytes_at(beta / "hello", b"remote winner"))
    eventual("unsaved local edit preserved on settle", live_conflict_converged)
    passed("unsaved-local-edit-protected")

    lab.stop(node_b)
    (beta / "hello").write_bytes(b"offline beta")
    (beta / "tool.sh").write_bytes(b"offline edit vs remote delete")
    (alpha / "hello").write_bytes(b"online alpha")
    (alpha / "tool.sh").unlink()
    expected = hashlib.sha256(b"online alpha").hexdigest()
    eventual("online writer commits first", lambda: lab.snapshot()["entries"]["hello"]["manifest"]["digest"] == expected
             and lab.snapshot()["entries"]["tool.sh"]["manifest"] is None)
    node_b = lab.start_agent("beta")
    def converged_conflict():
        hello_conflicts = [p for p in alpha.glob("hello.conflict-beta-*") if bytes_at(p, b"offline beta")]
        del_conflicts = list(alpha.glob("tool.sh.conflict-beta-*"))
        return (len(hello_conflicts) == 1 and bytes_at(beta / hello_conflicts[0].name, b"offline beta")
                and bytes_at(beta / "hello", b"online alpha")
                and len(del_conflicts) == 1 and bytes_at(del_conflicts[0], b"offline edit vs remote delete")
                and bytes_at(beta / del_conflicts[0].name, b"offline edit vs remote delete")
                and not (beta / "tool.sh").exists())
    eventual("restart preserves both offline edits and delete-vs-edit conflict", converged_conflict)
    require_http_failure(lambda: lab.request("/v1/commit", method="POST", body=b"{}"), 403)
    passed("restart-and-offline-conflict")

    hot = alpha / "hot-build"
    until = time.monotonic() + 3.1
    count = 0
    while time.monotonic() < until:
        hot.write_bytes(("build " + str(count)).encode())
        assert "hot-build" not in lab.snapshot()["entries"], "busy file was published"
        count += 1
        time.sleep(0.12)
    hot.write_bytes(b"finished")
    eventual("settled build is mirrored", lambda: bytes_at(beta / hot.name, b"finished"))
    passed("build-settle")

    lab.stop(node_a)
    lab.stop(node_b)
    source = alpha / "sample-repo"
    run("git", "init", "-q", source)
    (source / "tracked").write_text("original\n")
    run("git", "-C", source, "add", "tracked")
    run("git", "-C", source, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "fixture")
    (source / "tracked").write_text("staged\n")
    run("git", "-C", source, "add", "tracked")
    (source / "tracked").write_text("unstaged\n")
    expected_status = run("git", "-C", source, "--no-optional-locks", "status", "--porcelain", capture_output=True).stdout
    lockfile = source / ".git" / "index.lock"
    lockfile.write_text("active git operation\n")
    (alpha / "sibling.txt").write_bytes(b"unblocked sibling")
    node_a = lab.start_agent("alpha", quiesced=True)
    node_b = lab.start_agent("beta", quiesced=True)
    target = beta / source.name
    eventual("sibling syncs while locked git repo stays deferred", lambda: bytes_at(beta / "sibling.txt", b"unblocked sibling"))
    assert not target.exists(), "locked Git repository was mirrored before quiescent"
    passed("git-lockfile-held-pending")
    lockfile.unlink()
    entries = {item.relative_to(source) for item in source.rglob("*") if item.is_file()}
    eventual("complete Git generation", lambda: all((target / item).is_file() and (target / item).read_bytes() == (source / item).read_bytes() for item in entries))
    run("git", "-C", target, "--no-optional-locks", "fsck", "--full")
    assert run("git", "-C", target, "--no-optional-locks", "status", "--porcelain", capture_output=True).stdout == expected_status
    assert run("git", "-C", target, "show-ref", capture_output=True).stdout == run("git", "-C", source, "show-ref", capture_output=True).stdout
    passed("quiesced-git-reconstruction")


def minio_scenario(lab, keep_finder=False, *, use_proxy=False):
    alpha = lab.devices["alpha"][0]
    node = lab.start_agent("alpha")
    payload = b"a" * (4 << 20) + b"b" * (4 << 20) + b"tail"
    (alpha / "multi.bin").write_bytes(payload)
    (alpha / "folder").mkdir()
    (alpha / "folder" / "pending-check.txt").write_text("fixture\n")
    entry = eventual("versioned MinIO placement", lambda: lab.snapshot()["entries"].get("multi.bin", {}))
    assert entry["cloudCatalog"]["version"] and len(entry["cloud"]) == 3
    require_http_failure(lambda: lab.request("/v1/protection/" + entry["revision"]), 409)
    passed("production-rejects-same-host-protection")

    lab.stop(lab.coordinator)
    if not keep_finder or use_proxy:
        lab.proxy = S3FaultProxy(lab.s3_address)
        threading.Thread(target=lab.proxy.serve_forever, daemon=True).start()
    lab.start_coordinator(True, lab.proxy.url if lab.proxy else None)
    unknown = "0" * 64
    require_http_failure(lambda: lab.request("/v1/protection/" + unknown), 409)
    assert lab.request("/v1/protection/" + entry["revision"])["revision"] == entry["revision"]
    lab.command("fetch", "--path", "multi.bin", "--state", lab.root / "mixed-cache", "--out", lab.root / "mixed.bin")
    assert (lab.root / "mixed.bin").read_bytes() == payload
    log = (lab.root / "coordinator.log").read_text()
    assert "source=peer" in log and "source=minio" in log
    passed("parallel-peer-and-minio-reads")

    if keep_finder:
        return node

    # Corrupt chunk 1 on MinIO: multi-source fetch must detect checksum mismatch and fall back to peer;
    # protection check on that revision must fail closed with 503.
    chunk1_digest = entry["manifest"]["chunks"][1]["digest"]
    lab.proxy.corrupted.clear()
    lab.proxy.corrupt_digest = chunk1_digest
    lab.command("fetch", "--path", "multi.bin", "--state", lab.root / "fallback-cache", "--out", lab.root / "fallback.bin")
    assert lab.proxy.corrupted.is_set(), "fault proxy did not serve corrupt chunk"
    assert (lab.root / "fallback.bin").read_bytes() == payload
    require_http_failure(lambda: lab.request("/v1/protection/" + entry["revision"]), 503)
    lab.proxy.corrupt_digest = None
    passed("corrupt-minio-chunk-falls-back-to-peer-and-blocks-protection")

    digest, version = next(iter(entry["cloud"].items()))
    run("cargo", "test", "-p", "mirror-core", "--test", "s3_integration", "--", "--exact", "test_s3_retained_version_cannot_be_deleted", cwd=REPO,
        env=lab.env | dict(MIRROR_TEST_S3=lab.endpoint, MIRROR_TEST_BUCKET=lab.bucket,
                           MIRROR_TEST_DIGEST=digest, MIRROR_TEST_VERSION=version["version"]))
    passed("minio-refuses-deletion-of-retained-exact-version")

    interrupted_payload = b"interrupted at MinIO" * 70000
    lab.proxy.cut_digest = hashlib.sha256(interrupted_payload).hexdigest()
    (alpha / "multi.bin").write_bytes(interrupted_payload)
    interrupted = eventual("interrupted update commits with origin only", lambda: (
        candidate if (candidate := lab.snapshot()["entries"]["multi.bin"])["manifest"]["digest"] == lab.proxy.cut_digest else None))
    assert lab.proxy.interrupted.is_set() and not interrupted.get("cloudCatalog")
    require_http_failure(lambda: lab.request("/v1/protection/" + interrupted["revision"]), 409)
    require_http_failure(lambda: lab.request("/v1/files/" + interrupted["revision"]), 409)
    assert lab.request("/v1/projection")["entries"]["multi.bin"]["revision"] == entry["revision"]
    assert lab.request("/v1/protection/" + entry["revision"])["revision"] == entry["revision"]
    passed("interrupted-minio-upload-keeps-last-protected-finder-revision")

    new_payload = b"new revision while old copy stays protected"
    (alpha / "multi.bin").write_bytes(new_payload)
    new_digest = hashlib.sha256(new_payload).hexdigest()
    newer = eventual("new protected revision", lambda: (
        current if (current := lab.snapshot()["entries"]["multi.bin"])["manifest"]["digest"] == new_digest
        and current.get("cloudCatalog") else None))
    assert lab.request("/v1/protection/" + entry["revision"])["revision"] == entry["revision"]
    # Verify exact-content historical protection lookup for the older revision while newer is head.
    old_match = lab.request(f"/v1/protection-match?path=multi.bin&digest={entry['manifest']['digest']}&size={entry['manifest']['size']}")
    assert old_match["revision"] == entry["revision"]
    require_http_failure(lambda: lab.request(f"/v1/protection-match?path=multi.bin&digest={'1'*64}&size=10"), 409)
    lab.stop(node)
    lab.command("fetch", "--path", "multi.bin", "--state", lab.root / "new-cache", "--out", lab.root / "restored.bin")
    assert (lab.root / "restored.bin").read_bytes() == new_payload
    passed("fresh-restore-with-seeder-stopped")

    # With seeder stopped and MinIO returning corrupt bytes, fetch and protection must both fail closed.
    lab.proxy.corrupted.clear()
    lab.proxy.corrupt_digest = newer["manifest"]["chunks"][0]["digest"]
    bad_out = lab.root / "corrupt-should-not-exist.bin"
    failed_fetch = subprocess.run(
        [lab.binary, "fetch", "--server", lab.server, "--path", "multi.bin", "--state", lab.root / "corrupt-cache", "--out", bad_out],
        env=lab.env | {"MIRROR_DEVICE_SECRET": lab.devices["finder"][2]}, capture_output=True, text=True)
    assert failed_fetch.returncode != 0 and not bad_out.exists() and lab.proxy.corrupted.is_set()
    require_http_failure(lambda: lab.request("/v1/protection/" + newer["revision"]), 503)
    lab.proxy.corrupt_digest = None
    passed("corrupt-sole-source-fails-closed")

    lab.stop(lab.coordinator)
    lab.start_coordinator(True)
    lab.stop(lab.minio)
    require_http_failure(lambda: lab.request("/v1/protection/" + newer["revision"]), 503)
    passed("protection-denied-when-provider-unavailable")
    lab.start_minio()
    assert lab.request("/v1/protection/" + entry["revision"])["revision"] == entry["revision"]
    passed("exact-old-revision-persists-across-minio-restart")


def main():
    parser = argparse.ArgumentParser(description="Run isolated Magic Mirror acceptance scenarios")
    parser.add_argument("scenario", choices=["peer", "minio", "finder"])
    parser.add_argument("--minio-bin", default=shutil.which("minio"))
    args = parser.parse_args()
    if args.scenario != "peer" and not args.minio_bin:
        parser.error(f"supply a MinIO binary built from {RELEASE} with --minio-bin")
    root = Path(tempfile.mkdtemp(prefix="mm-", dir="/tmp"))
    print(f"Artifacts: {root}", flush=True)
    lab = Lab(root, args.scenario != "peer", args.minio_bin)
    try:
        lab.start()
        if args.scenario == "peer":
            peer_scenario(lab)
        elif args.scenario == "minio":
            minio_scenario(lab)
        else:
            minio_scenario(lab, keep_finder=True)
            config = root / "finder.json"
            config.write_text(json.dumps(dict(server=lab.server, token=lab.devices["finder"][2])))
            config.chmod(0o600)
            print(f"Finder fixture: {config}\nLeave this running while using Finder. Press Ctrl-C to stop.", flush=True)
            while True:
                time.sleep(1)
    except KeyboardInterrupt:
        pass
    finally:
        lab.close()


if __name__ == "__main__":
    main()
