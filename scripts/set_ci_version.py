#!/usr/bin/env python3
import json
import re
import sys
from pathlib import Path


VERSION_PATTERN = re.compile(r"^\d+\.\d+\.\d+$")


def update_json_version(path: Path, version: str) -> None:
    data = json.loads(path.read_text())
    data["version"] = version
    path.write_text(f"{json.dumps(data, ensure_ascii=False, indent=2)}\n")


def main() -> None:
    if len(sys.argv) != 2 or not VERSION_PATTERN.fullmatch(sys.argv[1]):
        raise SystemExit("Usage: set_ci_version.py MAJOR.MINOR.PATCH")

    version = sys.argv[1]
    root = Path(__file__).resolve().parents[1]

    update_json_version(root / "package.json", version)

    package_lock = root / "package-lock.json"
    lock_data = json.loads(package_lock.read_text())
    lock_data["version"] = version
    lock_data["packages"][""]["version"] = version
    package_lock.write_text(f"{json.dumps(lock_data, ensure_ascii=False, indent=2)}\n")

    update_json_version(root / "src-tauri/tauri.conf.json", version)

    cargo_manifest = root / "src-tauri/Cargo.toml"
    manifest_text = cargo_manifest.read_text()
    package_section = re.search(r"(?ms)^\[package\]\n(.*?)(?=^\[|\Z)", manifest_text)
    if package_section is None:
        raise SystemExit(f"Could not find [package] section in {cargo_manifest}")
    version_line = re.compile(r'(?m)^version\s*=\s*"[^"]+"$')
    updated_section, replacements = version_line.subn(
        f'version = "{version}"',
        package_section.group(1),
        count=1,
    )
    if replacements != 1:
        raise SystemExit(f"Could not update package version in {cargo_manifest}")
    manifest_text = (
        manifest_text[: package_section.start(1)]
        + updated_section
        + manifest_text[package_section.end(1) :]
    )
    cargo_manifest.write_text(manifest_text)

    cargo_lock = root / "src-tauri/Cargo.lock"
    lock_text = cargo_lock.read_text()
    root_package = re.compile(
        r'(?m)(^\[\[package\]\]\nname = "scorpion-watermark"\nversion = ")[^"]+(")'
    )
    lock_text, replacements = root_package.subn(rf"\g<1>{version}\2", lock_text, count=1)
    if replacements != 1:
        raise SystemExit(f"Could not update root package version in {cargo_lock}")
    cargo_lock.write_text(lock_text)


if __name__ == "__main__":
    main()
