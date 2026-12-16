"""Build, package and verify the x64 Windows release from the checkout root."""
import hashlib
import os
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import shutil


def run(*args):
    subprocess.run(args, check=True)


def main():
    version = os.environ["CHASM_BUILD_ID"]
    seq = os.environ["CHASM_BUILD_SEQ"]
    os.environ.update(CHASM_RELEASE="1", PYTHONUTF8="1")
    out = Path("target/windows-release")
    out.mkdir(parents=True, exist_ok=True)
    archive = out / f"chasm-{version}-windows-x86_64.tar.gz"
    build = ["cargo", "build", "--release", "--locked"]
    run(*build, "-p", "chasm", "-p", "chasm-daemon", "-p", "chasm-shim")
    run(*build, "-p", "chasm-app")
    run(*build, "-p", "chasm-release")
    notices = subprocess.check_output(
        [sys.executable, "scripts/third-party-licenses", "--required"], text=True
    ).strip()
    binaries = Path(os.environ.get("CARGO_TARGET_DIR", "target")) / "release"
    with tempfile.TemporaryDirectory() as tmp:
        tree = Path(tmp) / "chasm-windows"
        tree.mkdir()
        (tree / ".chasm-windows").write_bytes(f"chasm-windows {version}\n".encode())
        for name in ("chasm", "chasm-app", "chasmd", "chasm-shim"):
            exe = binaries / f"{name}.exe"
            if b"CHASM_UPDATE_PUBKEY" in exe.read_bytes():
                sys.exit(f"{exe} contains the update-test override")
            shutil.copyfile(exe, tree / exe.name)
        shutil.copy("LICENSE", tree)
        shutil.copy(notices, tree)
        with tarfile.open(archive, "w:gz", format=tarfile.USTAR_FORMAT) as tar:
            tar.add(tree, arcname=tree.name)
    run(binaries / "chasm-release.exe", "verify-archive", archive,
        "--version", version, "--build-seq", seq)
    digest = hashlib.sha256(archive.read_bytes()).hexdigest()
    Path(f"{archive}.sha256").write_bytes(f"{digest}  {archive.name}\n".encode())


if __name__ == "__main__":
    main()
