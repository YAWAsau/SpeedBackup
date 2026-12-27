"""Run with Python 3.12+, Git, and the Android GNU tar 1.35.90 build kit."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def prepare(kit, dest):
    for name in ("build.py", "prepare_compat_libc.py", "android_build_note.py",
                 "arc4random_kernel.c", "SOURCE_MANIFEST.json", "README.md"):
        shutil.copy2(kit / name, dest / name)
    tree = dest / "upstream"
    shutil.copytree(kit / "upstream", tree)
    source = tree / "src/create.c"
    if sha(source) != "db33f841c18b68fcac0e393deba09c9ff23e3ed374e5bb8031f56791fe5eb52f":
        raise ValueError("Unexpected upstream create.c")
    extract = tree / "src/extract.c"
    if sha(extract) != "986e3d7cc727e8f4648dbafa2200a7b2915600021c26e9be5901f3b0847522a6":
        raise ValueError("Unexpected upstream extract.c")
    patch = Path(__file__).resolve().with_name("speedbackup.patch")
    subprocess.run(["git", "-c", "core.autocrlf=false", "apply", "--no-index", "--whitespace=nowarn", str(patch)],
                   cwd=tree, check=True)
    path = dest / "SOURCE_MANIFEST.json"
    manifest = json.loads(path.read_bytes())
    manifest["files"]["src/create.c"] = sha(source)
    manifest["files"]["src/extract.c"] = sha(extract)
    path.write_text(json.dumps(manifest, indent=2), encoding="utf8")
    return sha(patch)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("kit", type=Path)
    parser.add_argument("output", type=Path)
    args, options = parser.parse_known_args()
    out = args.output.resolve()
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        digest = prepare(args.kit, root)
        subprocess.run([sys.executable, str(root / "build.py"), *options,
                        "--output", str(out)], check=True, env=dict(os.environ, PYTHONUTF8="1"))
    path = out / "BUILD_MANIFEST.json"
    manifest = json.loads(path.read_bytes())
    manifest.update(upstream_source_modified=True, speedbackup_patch_sha256=digest)
    path.write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf8")


if __name__ == "__main__":
    main()
