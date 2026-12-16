"""从当前 workspace 的 Windows 安装包和可选 ZIP 生成并签名 latest.json。"""
import argparse
import hashlib
import json
import os
import re
import subprocess
import tomllib
import zipfile
from datetime import datetime, timezone
from pathlib import Path
from tempfile import TemporaryDirectory

from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey

ROOT = Path(__file__).resolve().parents[1]


def check_zip(archive, version, digest):
    with zipfile.ZipFile(archive) as package:
        entries = package.infolist()
        names = set(package.namelist())
        if (len(names) != len(entries) or len(names) + int(any("/" in name for name in names)) > 2048
                or sum(entry.file_size for entry in entries) > 256 << 20
                or any(not 0 < entry.file_size <= 128 << 20
                       or entry.compress_type not in (zipfile.ZIP_STORED, zipfile.ZIP_DEFLATED)
                       for entry in entries)
                or package.getinfo("manifest.json").file_size > 256 << 10):
            raise ValueError("ZIP 条目或展开量超限")
        manifest = json.loads(package.read("manifest.json"))
        if (manifest["version"] != version or manifest["distribution"] != "zip"
                or not re.fullmatch("[0-9A-F]{40}", manifest["signer"])):
            raise ValueError("ZIP 不是同版的正式发行包")
    # 沿用手动升级对 .zip.cat、逐文件摘要、PE 版本与签名的完整验证，不能只信包内的签名标识。
    with TemporaryDirectory() as temp:
        subprocess.run([
            "powershell.exe", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "RemoteSigned",
            "-File", str(ROOT / "scripts/switch-package.ps1"), "-Archive", str(archive),
            "-Sha256", digest, "-CertificateThumbprint", manifest["signer"],
            "-Destination", str(Path(temp) / "Island"),
        ], check=True, stdout=subprocess.DEVNULL)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--setup", required=True, type=Path)
    parser.add_argument("--zip", type=Path, help="同版 Windows x64 正式 ZIP")
    parser.add_argument("--key", required=True, type=Path, help="应用专用 Ed25519 原始 32 字节种子文件")
    parser.add_argument("--notes", default="")
    args = parser.parse_args()
    setup = args.setup.resolve(strict=True)
    with (ROOT / "Cargo.toml").open("rb") as cargo:
        version = tomllib.load(cargo)["workspace"]["package"]["version"]
    parts = version.split(".")
    if len(parts) != 3 or any(not n.isdecimal() or int(n) > 65535 or str(int(n)) != n for n in parts):
        parser.error("稳定版须使用三段规范十进制版本")
    packages = {"windows-x64": (setup, "-setup.exe")}
    if args.zip:
        packages["windows-x64-zip"] = (args.zip.resolve(strict=True), ".zip")
    originals = {}
    for path, suffix in packages.values():
        originals[path] = path.stat()
        if path.name != f"Island-{version}-windows-x64{suffix}" or not 0 < originals[path].st_size <= 128 << 20:
            parser.error("更新包名称、版本或大小不符")
    # 只读取 PE 资源；通过环境变量传递路径，不执行安装包或把路径拼入命令。
    versions = subprocess.check_output([
        "powershell.exe", "-NoProfile", "-NonInteractive", "-Command",
        "$v = [Diagnostics.FileVersionInfo]::GetVersionInfo($env:ISLAND_SETUP); "
        "$v.FileVersion; $v.ProductVersion",
    ], env={**os.environ, "ISLAND_SETUP": str(setup)}, text=True).splitlines()
    # Inno Setup 的版本资源有时会填充尾空格。
    if len(versions) != 2 or any(v.strip() not in (version, version + ".0") for v in versions):
        parser.error("安装包 FileVersion / ProductVersion 与 workspace 不符")
    if args.key.stat().st_size != 32:
        parser.error("应用私钥须为原始 32 字节种子")
    key = Ed25519PrivateKey.from_private_bytes(args.key.read_bytes())
    public = (ROOT / "crates/island/update-key.hex").read_text("ascii").strip()
    if key.public_key().public_bytes_raw().hex() != public:
        parser.error("应用私钥与内置公钥不匹配")
    timestamp = datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
    targets = {}
    for target, (path, _) in packages.items():
        original = originals[path]
        size = original.st_size
        with path.open("rb") as file:
            digest = hashlib.file_digest(file, "sha256").hexdigest()
        if target == "windows-x64-zip":
            try:
                check_zip(path, version, digest)
            except (KeyError, ValueError, TypeError, zipfile.BadZipFile, subprocess.CalledProcessError) as error:
                parser.error(f"ZIP 验证失败：{error}")
        current = path.stat()
        if (size, original.st_mtime_ns) != (current.st_size, current.st_mtime_ns):
            parser.error("检查期间更新包已变化")
        url = f"https://island.nodelane.net/releases/{version}/{path.name}"
        # 两个目标分别签名，安装版的签名原文与旧客户端保持一致。
        payload = ["app", 1, "stable", version, timestamp, args.notes, target, url, size, digest]
        message = json.dumps(payload, ensure_ascii=False, separators=(",", ":")).encode()
        targets[target] = dict(url=url, size=size, sha256=digest, signature=key.sign(message).hex())
    latest = dict(version=version, published_at=timestamp, notes=args.notes, targets=targets)
    result = dict(schema=1, channel="stable", latest=latest)
    content = (json.dumps(result, ensure_ascii=False, indent=2) + "\n").encode()
    if len(content) > 64 << 10:
        parser.error("更新清单超出 64 KiB")
    output = setup.with_name("latest.json")
    output.write_bytes(content)
    print(output)


if __name__ == "__main__":
    main()
