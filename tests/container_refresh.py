"""Verify a real non-root plugin image against a pinned Fribb release and a cold restart."""

import argparse
import contextlib
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time
import urllib.error
import urllib.request

HOST = "raw.githubusercontent.com"
URL = (
    f"https://{HOST}/Fribb/anime-lists/"
    "e16607d1ebd757222d8368ff7b91bbfb4c03945a/anime-list-full.json"
)
SHA256 = "0ed7d6bc051d98d91f3c007d749b9aefe1f415bb1baad63a6dbc0bb2f34a2c5e"
OPENER = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def command(*args):
    return subprocess.check_output(args, text=True, timeout=45).strip()


@contextlib.contextmanager
def plugin(engine, image, cache, offline=False):
    args = [
        engine, "run", "-d", "--read-only", "--cap-drop=ALL",
        "--security-opt=no-new-privileges", "-p", "127.0.0.1::8081",
        "-v", f"{cache}:/cache:rw", "-e", f"MAPPING_DATASET_URLS={URL}",
        "-e", "MAPPING_CACHE_DIR=/cache", "-e", "MAPPING_REFRESH_INTERVAL_SECS=60",
    ]
    if engine == "podman" and os.getuid() != 0:
        args += ["--userns=keep-id:uid=65532,gid=65532"]
    elif os.getuid() != 0:
        args += ["--user", f"{os.getuid()}:{os.getgid()}"]
    else:
        os.chown(cache, 65532, 65532)
    if offline:
        # The only configured upstream must fail the public-IP check. The
        # listener remains reachable to exercise the real wire protocol.
        args += ["--add-host", f"{HOST}:127.0.0.1"]
    cid = command(*args, image)
    try:
        port = command(engine, "port", cid, "8081/tcp").splitlines()[0].split(":")[-1]
        yield f"http://127.0.0.1:{port}"
        if offline:
            logs = command(engine, "logs", cid)
            assert "public addresses" in logs, "outage did not reach the DNS policy"
    finally:
        command(engine, "rm", "-f", cid)


def health(base, expected="healthy"):
    deadline = time.monotonic() + 45
    last = None
    while time.monotonic() < deadline:
        try:
            with OPENER.open(f"{base}/healthz", timeout=3) as response:
                last = json.load(response)
            if last["state"] == expected:
                print(f"health={expected}, mappings={last['details']['total_mappings']}", flush=True)
                return last["details"]
        except (urllib.error.URLError, ConnectionError, TimeoutError):
            pass
        time.sleep(0.25)
    raise AssertionError(f"plugin did not become {expected}, last report {last}")


def rpc(base, method, request, service="MappingPluginService"):
    req = urllib.request.Request(
        f"{base}/suyori.plugin.v1.{service}/{method}",
        data=json.dumps(request).encode(),
        headers={"Content-Type": "application/json", "Connect-Protocol-Version": "1"},
    )
    with OPENER.open(req, timeout=5) as response:
        return json.load(response)


def verify(base):
    details = health(base)
    assert details["loaded_remote_datasets"] == "1"
    assert int(details["total_mappings"]) > 20000
    rev = rpc(base, "GetDatasetRevision", {})
    assert str(rev["totalMappings"]) == details["total_mappings"]
    assert rev["revision"] == details["revision"]
    assert rpc(base, "HealthCheck", {}, "PluginService")["state"] == "HEALTH_STATE_HEALTHY"
    providers = {"anidb", "anilist", "mal", "tvdb", "tmdb"}
    assert providers <= set(rpc(base, "GetMappingCapabilities", {})["capabilities"]["providers"])
    source = {"provider": "anilist", "value": "154587", "domain": "MEDIA_DOMAIN_ANIME"}
    result = rpc(base, "ResolveIds", {"source": source})["result"]
    actual = {(item["provider"], item["value"]) for item in result["resolved"]}
    assert {("anidb", "17617"), ("mal", "52991"), ("tvdb", "424536"), ("tmdb", "209867")} <= actual
    reverse = rpc(base, "BatchResolveIds", {"sources": [
        {**source, "provider": "tmdb", "value": "209867"},
        {**source, "provider": "anidb", "value": "5459"},
    ]})["results"]
    assert any(i["provider"] == "anilist" and i["value"] == "154587" for i in reverse[0]["resolved"])
    assert any(r["episodeOffset"] == 11 and r["targetSeason"] == 0 for r in reverse[1]["episodeRules"])
    print(f"ConnectRPC checks passed, revision={rev['revision']}", flush=True)
    return rev


def run(engine, image):
    with tempfile.TemporaryDirectory() as root:
        cache = Path(root)
        with plugin(engine, image, cache) as base:
            revision = verify(base)
        [file] = cache.glob("*.cache")
        header, body = file.read_bytes().split(b"\n", 1)
        assert hashlib.sha256(body).hexdigest() == SHA256 == json.loads(header)["sha256"]
        with plugin(engine, image, cache, offline=True) as base:
            assert verify(base) == revision
        file.write_bytes(header + b"\n[]")
        with plugin(engine, image, cache, offline=True) as base:
            assert health(base, "degraded")["total_mappings"] == "0"
        with plugin(engine, image, cache) as base:
            assert verify(base) == revision
        assert len(list(cache.iterdir())) == 1
    print("Live refresh, offline restart, corrupt cache rejection and recovery passed")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("image")
    parser.add_argument("--engine", choices=["docker", "podman"], default="podman")
    options = parser.parse_args()
    run(options.engine, options.image)
