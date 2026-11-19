"""Serve the existing Granite MLX implementation on an experiment-owned Unix socket."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import sys


def verified_snapshot(snapshot, revision, expected_hash):
    if not re.fullmatch(r"[0-9a-f]{40}", revision):
        raise ValueError("Invalid pinned MLX revision")
    snapshot = snapshot.resolve(strict=True)
    cache = snapshot.parent.parent
    if (cache.name != "models--ibm-granite--granite-embedding-small-english-r2"
            or snapshot.parent.name != "snapshots" or snapshot.name != revision):
        raise ValueError("Unexpected Granite snapshot")
    files = []
    for path in sorted(snapshot.rglob("*"), key=lambda p: p.relative_to(snapshot).as_posix()):
        if path.is_dir() and not path.is_symlink():
            continue
        target = path.resolve(strict=True)
        physical = not path.is_symlink() and target == path
        if not target.is_file() or (physical and not expected_hash) or (not physical and target.parent != cache / "blobs"):
            raise ValueError("Unverified snapshot blob")
        size = target.stat().st_size
        if size > 1024 ** 3 or len(files) >= 128:
            raise ValueError("Snapshot exceeds small model budget")
        sha = hashlib.sha256()
        blob = hashlib.sha1(b"blob " + str(size).encode() + b"\0")
        with target.open("rb") as stream:
            while data := stream.read(1 << 20):
                sha.update(data)
                blob.update(data)
        if not physical and target.name not in (sha.hexdigest(), blob.hexdigest()):
            raise ValueError("Snapshot blob hash differs")
        files.append((str(path.relative_to(snapshot)), size, sha.hexdigest()))
    if sum(f[1] for f in files) >= 1024 ** 3 or not any(f[0].endswith(".safetensors") for f in files):
        raise ValueError("Incomplete or oversized Granite checkpoint")
    digest = hashlib.sha256(json.dumps(files, separators=(",", ":")).encode()).hexdigest()
    if expected_hash and digest != expected_hash:
        raise ValueError("Granite snapshot inventory differs from the admitted cache")
    return digest


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("server_root", type=Path)
    parser.add_argument("snapshot", type=Path)
    parser.add_argument("revision")
    parser.add_argument("socket")
    parser.add_argument("snapshot_digest", nargs="?", default="")
    args = parser.parse_args()
    snapshot_hash = verified_snapshot(args.snapshot, args.revision, args.snapshot_digest)
    os.environ.update(MLX_EMBED_MODEL="ibm-granite/granite-embedding-small-english-r2",
                      GMAX_HF_OFFLINE="1", HF_HUB_OFFLINE="1", TRANSFORMERS_OFFLINE="1")
    sys.path.insert(0, str(args.server_root.resolve(strict=True)))
    import server
    from mlx_embeddings import load

    def memory():
        mx = server.mx
        return {"active": mx.get_active_memory(), "cache": mx.get_cache_memory(),
                "peak": mx.get_peak_memory()}

    def load_granite():
        mx = server.mx
        if not mx.metal.is_available():
            raise RuntimeError("Metal GPU unavailable")
        mx.set_default_device(mx.gpu)
        if mx.default_device().type != mx.gpu:
            raise RuntimeError("MLX GPU device selection failed")
        # Leave room for Python, tokenization and the companion ONNX session
        # under the native supervisor's aggregate 2 GiB ceiling.
        mx.set_memory_limit(768 * 1024**2)
        mx.set_cache_limit(32 * 1024**2)
        memory()  # Fail before loading if allocation metrics are unavailable.
        server.model, _ = load(str(args.snapshot))
        server.tokenizer = server.AutoTokenizer.from_pretrained(str(args.snapshot), local_files_only=True)

    server.load_model = load_granite  # Keep the first model forward inside the first timed request.

    @server.app.get("/comparison")
    async def identity():
        return {"pid": os.getpid(), "model": server.MODEL_ID, "device": "gpu",
                "revision": args.revision, "snapshotDigest": snapshot_hash, "metal": memory()}

    server.uvicorn.run(server.app, uds=args.socket, log_level="warning", access_log=False)


if __name__ == "__main__":
    main()
