"""One offline Granite batch in the fixed Mac job's process group."""
import json
from pathlib import Path
import sys


def main():
    root = Path(__file__).resolve().parent.parent
    sys.path[:0] = [str(root / ".gmax-mlx/packages"), str(root / "mlx-embed-server")]
    import server
    from mlx_embeddings import load

    texts = json.load(sys.stdin)
    if not isinstance(texts, list) or not 1 <= len(texts) <= 16 or not all(isinstance(t, str) for t in texts):
        raise ValueError("Expected one bounded batch")
    mx = server.mx
    if not mx.metal.is_available():
        raise RuntimeError("Metal is unavailable")
    mx.set_default_device(mx.gpu)
    mx.set_memory_limit(768 * 1024 ** 2)
    mx.set_cache_limit(32 * 1024 ** 2)
    snapshot = sys.argv[1]
    server.model, _ = load(snapshot)
    server.tokenizer = server.AutoTokenizer.from_pretrained(snapshot, local_files_only=True)
    vectors = server.embed_texts(texts).tolist()
    json.dump({"model": server.MODEL_ID, "dim": len(vectors[0]), "vectors": vectors},
              sys.stdout, allow_nan=False)


if __name__ == "__main__":
    main()
