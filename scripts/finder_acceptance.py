#!/usr/bin/env python3
import argparse
import errno
import hashlib
import json
import os
from pathlib import Path
import shutil
import stat
import subprocess
import tempfile
import uuid

from acceptance import Lab, RELEASE, bytes_at, eventual, minio_scenario, passed, run


def disk_state(path):
    info = path.stat()
    return bool(info.st_flags & getattr(stat, "SF_DATALESS", 0x40000000)), info.st_blocks


def sha256_size(data: bytes) -> str:
    return f"{hashlib.sha256(data).hexdigest()} {len(data)}"


def finder_scenario(lab, app, *, interactive=True):
    node = minio_scenario(lab, keep_finder=True, use_proxy=True)
    label = "Mirror QA " + lab.root.name
    domain = str(uuid.uuid4()).upper()
    binary = app / "Contents/MacOS/Magic Mirror"
    config = lab.root / "finder.json"
    config.write_text(json.dumps(dict(server=lab.server, token=lab.devices["finder"][2])))
    config.chmod(0o600)

    def qa(command, *args, check=True):
        return subprocess.run([binary, "--qa", command, domain, *args], check=check, capture_output=True, text=True, timeout=50)

    def list_dir(rel_path, disk_path):
        if interactive:
            return set(os.listdir(disk_path))
        return set(qa("list", rel_path, check=False).stdout.splitlines())

    def content_matches(rel_path, disk_path, expected_bytes):
        if interactive:
            return bytes_at(disk_path, expected_bytes)
        res = qa("read", rel_path, check=False)
        return res.returncode == 0 and res.stdout.strip() == sha256_size(expected_bytes)

    if not interactive:
        lsreg = "/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister"
        subprocess.run([lsreg, "-f", "-R", "-trusted", str(app)], check=False, capture_output=True)
        subprocess.run(["pluginkit", "-a", str(app / "Contents/PlugIns/MirrorProvider.appex")], check=False, capture_output=True)
        subprocess.run(["pluginkit", "-e", "use", "-i", "art.arcane.magicmirror.provider"], check=False, capture_output=True)

    with (lab.root / "register.stderr").open("w") as errors:
        run("open", "-g", "-j", "-n", "-W", "-a", app, "--stdin", config, "--stderr", errors.name,
            "--args", "--qa", "register", domain, "-", label)
    try:
        registration_error = (lab.root / "register.stderr").read_text()
        if registration_error:
            raise RuntimeError(registration_error)
        root = Path(qa("root").stdout.strip())
        target = root / "multi.bin"
        nested = root / "folder/pending-check.txt"
        alpha = lab.devices["alpha"][0]
        expected = (alpha / "multi.bin").read_bytes()
        original = lab.snapshot()["entries"]["multi.bin"]
        if interactive:
            print(f"Finder: select Magic Mirror under Locations and click Enable if prompted.\nDomain: {label} ({domain})\nRoot: {root}", flush=True)
        eventual("enabled domain lists file and folder without hydrating", lambda: list_dir(".", root) >= {"multi.bin", "folder"}, limit=180 if interactive else 30)
        assert nested.name in list_dir("folder", nested.parent)
        assert disk_state(target) == disk_state(nested) == (True, 0)
        with (lab.root / "finder-status.log").open("w") as log:
            log.write(run("fileproviderctl", "evaluate", target, capture_output=True).stdout)
            assert content_matches("multi.bin", target, expected)
            log.write(run("fileproviderctl", "evaluate", target, capture_output=True).stdout)
        assert disk_state(target)[0] is False
        passed("finder-metadata-only-browsing-and-posix-hydration")

        try:
            descriptor = os.open(target, os.O_WRONLY)
        except OSError as error:
            assert error.errno in {errno.EPERM, errno.EACCES, errno.EROFS}, error
        else:
            os.close(descriptor)
            raise AssertionError("read-only Finder projection allowed an edit")
        passed("finder-read-only-projection-rejects-local-edits")

        qa("pin", "folder")
        eventual("pinned folder downloads child without reading it", lambda: disk_state(nested)[0] is False, limit=40)
        assert content_matches("folder/pending-check.txt", nested, b"fixture\n")
        assert qa("evict", "folder/pending-check.txt", check=False).returncode != 0
        passed("file-provider-keep-downloaded-materializes-folder-child")

        lab.stop(lab.minio)
        refused = qa("evict", "multi.bin", check=False)
        assert refused.returncode != 0 and "NSFileProviderErrorDomain" in refused.stderr and "HTTP 503" in refused.stderr, refused
        assert disk_state(target)[0] is False
        passed("app-denies-offload-while-minio-is-unavailable")
        lab.start_minio()
        live = qa("evict", "multi.bin", check=False)
        assert live.returncode == 0, live.stderr
        eventual("app offload makes file dataless", lambda: disk_state(target) == (True, 0))
        assert content_matches("multi.bin", target, expected)
        passed("app-offloads-verified-local-revision")

        lab.stop(node)
        if interactive:
            print(f"In Finder, right-click {target.name} in {label} and choose Remove Download. Do not move it to Trash.", flush=True)
            eventual("Finder removes local download", lambda: disk_state(target) == (True, 0), limit=180)
            assert lab.snapshot()["entries"]["multi.bin"]["revision"] == original["revision"]
            assert content_matches("multi.bin", target, expected)
            assert disk_state(target)[0] is False
            passed("finder-offload-restores-same-bytes-with-seeder-stopped")
        else:
            assert qa("evict", "multi.bin", check=False).returncode == 0
            eventual("app offload makes file dataless with seeder stopped", lambda: disk_state(target) == (True, 0))
            assert lab.snapshot()["entries"]["multi.bin"]["revision"] == original["revision"]
            assert content_matches("multi.bin", target, expected)
            assert disk_state(target)[0] is False
            passed("app-offload-restores-same-bytes-with-seeder-stopped")

        if interactive:
            with target.open("rb") as held_open:
                assert held_open.read(1) == expected[:1]
                refused = qa("evict", "multi.bin", check=False)
                assert refused.returncode != 0 and disk_state(target)[0] is False, refused
        else:
            refused = qa("busy-evict", "multi.bin", check=False)
            assert refused.returncode != 0 and disk_state(target)[0] is False, refused
        passed("file-provider-refuses-eviction-of-a-busy-file")

        node = lab.start_agent("alpha")
        # Commit a newer revision BEFORE offload starts; disk still holds clean original bytes.
        pre_update = b"newer revision already committed before offload requested\n"
        (alpha / "multi.bin").write_bytes(pre_update)
        pre_digest = hashlib.sha256(pre_update).hexdigest()
        eventual("pre-offload remote revision commits", lambda: lab.request("/v1/projection")["entries"]["multi.bin"]["manifest"]["digest"] == pre_digest, limit=15)
        assert content_matches("multi.bin", target, expected)
        evict_old = qa("evict", "multi.bin", check=False)
        assert evict_old.returncode == 0, evict_old.stderr
        eventual("clean older revision became dataless", lambda: disk_state(target) == (True, 0))
        assert lab.request("/v1/protection/" + original["revision"])["revision"] == original["revision"]
        qa("signal")
        eventual("Finder presents pre-update verified bytes", lambda: content_matches("multi.bin", target, pre_update), limit=45)
        passed("clean-older-revision-offloads-after-newer-remote-commit")

        mid = lab.request("/v1/projection")["entries"]["multi.bin"]
        digest, version = next(iter(mid["cloud"].items()))
        from urllib.parse import quote

        lab.proxy.pause_path = f"/{lab.bucket}/objects/sha256/{digest}?versionId={quote(version['version'])}"
        lab.proxy.paused.clear()
        lab.proxy.release.clear()
        pending = subprocess.Popen([binary, "--qa", "evict", domain, "multi.bin"], stdout=subprocess.PIPE,
                                   stderr=subprocess.PIPE, text=True)
        try:
            assert lab.proxy.paused.wait(8), "the eviction did not reach exact-version verification"
            newer_bytes = b"new fixture bytes while the old revision is being verified\n"
            (alpha / "multi.bin").write_bytes(newer_bytes)
            newer_digest = hashlib.sha256(newer_bytes).hexdigest()
            eventual("concurrent remote revision commits", lambda: lab.request("/v1/projection")["entries"]["multi.bin"]["manifest"]["digest"] == newer_digest,
                     limit=12)
        finally:
            lab.proxy.release.set()
            _, stderr = pending.communicate(timeout=35)
        assert pending.returncode == 0, stderr
        assert lab.request("/v1/protection/" + mid["revision"])["revision"] == mid["revision"]
        qa("signal")
        eventual("Finder presents the newer verified bytes", lambda: content_matches("multi.bin", target, newer_bytes), limit=45)
        passed("concurrent-remote-update-does-not-retarget-offload")
    finally:
        cleanup = qa("remove", check=False)
        if cleanup.returncode != 0:
            print(f"Could not remove test domain {domain}: {cleanup.stderr}", flush=True)


def main():
    parser = argparse.ArgumentParser(description="Exercise an installed signed Magic Mirror app against local MinIO and Finder")
    parser.add_argument("--app", type=Path, required=True)
    parser.add_argument("--minio-bin", default=shutil.which("minio"))
    parser.add_argument("--non-interactive", action="store_true", help="skip manual Finder menu prompts and verify File Provider headlessly via the signed app")
    args = parser.parse_args()
    if not args.minio_bin:
        parser.error(f"supply a MinIO binary built from {RELEASE} with --minio-bin")
    root = Path(tempfile.mkdtemp(prefix="mm-finder-", dir="/tmp"))
    print(f"Artifacts: {root}", flush=True)
    lab = Lab(root, True, args.minio_bin)
    try:
        lab.start()
        finder_scenario(lab, args.app.resolve(), interactive=not args.non_interactive)
    finally:
        lab.close()


if __name__ == "__main__":
    main()
