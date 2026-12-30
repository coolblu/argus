"""Build the native Argus archive verifier with pinned local codec changes."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import tarfile
import tempfile
import tomllib
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from reference import require_hosted


ROOT = Path(__file__).resolve().parents[1]
CACHE = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo")) / "registry/cache"


def unpack(folder, name):
    packages = tomllib.loads((ROOT / "Cargo.lock").read_text())["package"]
    [item] = [p for p in packages if p["name"] == name and p["version"] == "1.0.0"]
    crate = name + "-" + item["version"]
    for path in CACHE.glob(f"*/{crate}.crate"):
        with path.open("rb") as source:
            if hashlib.file_digest(source, "sha256").hexdigest() != item["checksum"]:
                continue
            source.seek(0)
            with tarfile.open(fileobj=source) as package:
                package.extractall(folder, filter="data")
            return folder / crate
    raise ValueError(f"missing verified {crate} archive, run cargo fetch --locked")


def strict_termination(match):
    indent = match.group(1)
    return "\n".join([
        match[0],
        indent + "    if !eos || cab.pcm_start_byte() > cab.view().0.len() {",
        indent + "        return Err(MbError::Truncated);",
        indent + "    }",
    ])


def build(folder, native, training, overlap, reference=False):
    if reference:
        require_hosted()
    avc = unpack(folder, "rusty_h264-decoder")
    hevc = unpack(folder, "rusty_h265")
    macroblocks = avc / "src/mb16.rs"
    source, count = re.subn(r"^( +)if eos \|\| addr >= total \{", strict_termination,
                            macroblocks.read_text(), flags=re.M)
    if count != 10:
        raise ValueError("unexpected H.264 termination sites")
    macroblocks.write_text(source)
    for source in [hevc / "src/ctu/residual.rs", hevc / "src/cabac.rs"]:
        source.write_text(source.read_text())
    patches = [ROOT / "benchmarks" / name for name in ("hevc-residual.patch", "hevc-bypass.patch")]
    subprocess.run(["git", "apply", "--whitespace=error", *patches], cwd=hevc, check=True)
    if overlap:
        for codec, name in [(avc, "h264-overlap.patch"), (hevc, "hevc-overlap.patch")]:
            subprocess.run(["git", "apply", "--whitespace=error", ROOT / "benchmarks" / name],
                           cwd=codec, check=True)
    overrides = "paths=" + json.dumps([str(avc), str(hevc)])
    command = ["cargo", "--config", overrides, "build", "--offline", "--locked",
               "--release", "-p", "argus-recorder"]
    minimal = ["--no-default-features", "--features", "native-fragment"]
    flags = minimal if native else []
    env = os.environ.copy()
    if reference:
        flags = ["--manifest-path", str(ROOT / "benchmarks/reference/Cargo.toml"),
                 "--features", "codec-shadow"]
        env["CARGO_TARGET_DIR"] = str(Path(env.get("CARGO_TARGET_DIR", "target")) / "reference")
    env.pop("ARGUS_FRAME_OVERLAP_BUILD", None)
    if overlap:
        env["ARGUS_FRAME_OVERLAP_BUILD"] = "1"
    if training:
        host = subprocess.check_output(["rustc", "-vV"], text=True, cwd=ROOT)
        target = next(line.removeprefix("host: ") for line in host.splitlines()
                      if line.startswith("host: "))
        sysroot = subprocess.check_output(["rustc", "--print", "sysroot"], text=True, cwd=ROOT)
        profdata = Path(sysroot.strip()) / "lib/rustlib" / target / "bin/llvm-profdata"
        if not profdata.is_file():
            raise ValueError("training requires the matching Rust llvm-tools component")
        if "CARGO_ENCODED_RUSTFLAGS" in env:
            raise ValueError("use RUSTFLAGS instead of CARGO_ENCODED_RUSTFLAGS for training")
        command.extend(["--target", target])
        raw = folder / "raw"
        raw.mkdir()
        merged = folder / "codec.profdata"
        rustflags = env.get("RUSTFLAGS", "")
        trainer = dict(env, CARGO_TARGET_DIR=str(folder / "trainer"),
                       RUSTFLAGS=f"{rustflags} -C profile-generate={raw}")
        subprocess.run(command + minimal, cwd=ROOT, env=trainer, check=True)
        binary = folder / "trainer" / target / "release/argus-recorder"
        for sample in training:
            subprocess.run([binary, "native-check", sample], check=True, timeout=60,
                           env=dict(env, LLVM_PROFILE_FILE=str(raw / "%m.profraw")))
        subprocess.run([profdata, "merge", "-failure-mode=any", "-o", merged, raw], check=True)
        env["RUSTFLAGS"] = f"{rustflags} -C profile-use={merged}"
    subprocess.run(command + flags, cwd=ROOT, check=True, env=env)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--overlap", action="store_true", help="pipeline reconstruction for synthetic I/P fragments")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--native-archive", action="store_true", help="build indexed native verification (default)")
    mode.add_argument("--reference", action="store_true", help="GitHub-hosted CI comparison only")
    mode.add_argument("--native", action="store_true", help="omit FFmpeg and build only fragment decoding")
    parser.add_argument("--train-on", type=Path, help="profile on trusted synthetic .mp4 fragments in DIR")
    args = parser.parse_args()
    training = []
    if args.train_on is not None:
        training = sorted(p for p in args.train_on.glob("*.mp4") if p.is_file() and not p.is_symlink())
        if not training:
            parser.error("no training fragments")
    if os.environ.get("ARGUS_PACKAGE_BUILD") == "1":
        scratch = ROOT / "target/argus-codecs"
        scratch.mkdir(parents=True)
        build(scratch, args.native, training, args.overlap, args.reference)
    else:
        with tempfile.TemporaryDirectory() as scratch:
            build(Path(scratch), args.native, training, args.overlap, args.reference)
