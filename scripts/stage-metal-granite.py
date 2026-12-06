"""Stage the measured Metal and ColBERT assets for the fixed job's offline prepare."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import runpy
import shutil
import tempfile


REVISION = "2ab6fa8ea2d674564defd37171ae19079b864b33"
SNAPSHOT = "ead103a0cc80e4c3fe9f440a496a9bcf2181d0031230dae20bc58031926dc2f1"
WHEEL = "mlx_embeddings-0.1.1-py2.py3-none-any.whl"
WHEEL_SHA = "be993225853c42373f8629479dedf48705846bbea9aaed4db68689e3b9e7c13c"
GENERATION = "8e2958f019e85b3201906cbb2ae8dc35ef1d8bbc2787b0c8350ffe45c12717e4"
GRANITE = "ibm-granite/granite-embedding-small-english-r2"
COLBERT = "ryandono/mxbai-edge-colbert-v0-17m-onnx-int8"


def digest(file):
    with file.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def main():
    args = argparse.ArgumentParser(description=__doc__)
    args.add_argument("--commit", required=True)
    args.add_argument("--snapshot", required=True, type=Path)
    args.add_argument("--models", required=True, type=Path, help="Root of the prepared ONNX model cache")
    args.add_argument("--lock", required=True, type=Path, help="uv.lock from the measured Mac runtime")
    args.add_argument("--wheel", required=True, type=Path)
    args.add_argument("--assets-dir", required=True, type=Path, help="Parent of the new commit directory")
    args = args.parse_args()
    if not re.fullmatch(r"[a-f0-9]{40}", args.commit) or digest(args.wheel) != WHEEL_SHA:
        raise ValueError("Invalid source commit or MLX wheel")
    if digest(args.lock) != "44ecd724d13e26e3facc50c08ff52172743fc8bd6be0ff396bf95c9e05c269da":
        raise ValueError("MLX package lock differs from the measured runtime")
    verify = runpy.run_path(str(Path(__file__).with_name("remote-embedding-pro-mlx.py")))["verified_snapshot"]
    if args.snapshot.resolve(strict=True).name != REVISION:
        raise ValueError("Expected the pinned Granite snapshot directory")
    args.assets_dir.mkdir(mode=0o700, parents=True, exist_ok=True)
    target = args.assets_dir / args.commit
    if target.exists():
        raise FileExistsError(target)
    with tempfile.TemporaryDirectory(prefix=".metal-", dir=args.assets_dir) as tmp:
        stage = Path(tmp) / "assets"
        models = stage / "models"
        # A full model-hub cache can also contain documentation. Select the
        # eight physical inputs covered by the measured snapshot digest.
        copy = Path(tmp) / "models--ibm-granite--granite-embedding-small-english-r2" / "snapshots" / REVISION
        for name in ("1_Pooling/config.json", "config.json", "model.safetensors", "modules.json",
                     "sentence_bert_config.json", "special_tokens_map.json", "tokenizer.json", "tokenizer_config.json"):
            src = args.snapshot / name
            if not src.is_file() or src.stat().st_size > 1024 ** 3:
                raise ValueError("Missing or oversized Granite asset: " + name)
            dst = copy / name
            dst.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(src, dst)
        verify(copy, REVISION, SNAPSHOT)
        (models / GRANITE).parent.mkdir(parents=True)
        copy.rename(models / GRANITE)
        for name in ("config.json", "tokenizer.json", "tokenizer_config.json", "skiplist.json", "onnx/model_int8.onnx"):
            dest = models / COLBERT / name
            dest.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(args.models / COLBERT / name, dest)
        assets = [{"path": p.relative_to(models).as_posix(), "bytes": p.stat().st_size, "sha256": digest(p)}
                  for p in sorted(models.rglob("*")) if p.is_file()]
        colbert_hashes = {
            "config.json": "69f36f1a2c14ed309d3f7f7197d7123153a3053c2f73c9387a9dd7e135b3761b",
            "tokenizer.json": "594291000b476c98ed600cbb1914ff128c79642a9433aac86213c7a5562d7c1a",
            "tokenizer_config.json": "b90169fbc9d84d112cce181ca326b0a46515e155ff9987e04d2b55ec282c3798",
            "skiplist.json": "2dc13c564fbf6f9e4cd9229600da6f6a75a35da1768be25ae4a6654d4223bbd5",
            "onnx/model_int8.onnx": "bf220582767b501f17fc8a9b484f92f43c7756908ea87f7ac5053682be495ded",
        }
        for entry in assets:
            if entry["path"].startswith(COLBERT + "/") and entry["sha256"] != colbert_hashes[entry["path"][len(COLBERT) + 1:]]:
                raise ValueError("ColBERT bytes differ from the measured runtime")
        shutil.copyfile(args.lock, stage / "uv.lock")
        shutil.copyfile(args.wheel, stage / WHEEL)
        spec = {"schemaVersion": 1, "commit": args.commit, "generationFingerprint": GENERATION,
                "colbertDim": 48, "preprocessing": "gmax-mlx-hybrid-v1", "models": assets}
        (stage / "input.json").write_text(json.dumps(spec))
        stage.rename(target)
    print(target)


if __name__ == "__main__":
    main()
