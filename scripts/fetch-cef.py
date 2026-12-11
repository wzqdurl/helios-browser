#!/usr/bin/env python3
"""
Descarga, verifica (SHA-256) y extrae la distribución binaria oficial de CEF
desde Spotify CDN en `target/cef/<platform>/`.

Solo utiliza la librería estándar de Python 3.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import platform
import shutil
import sys
import tarfile
import urllib.error
import urllib.request
from pathlib import Path

CEF_INDEX_URL = "https://cef-builds.spotifycdn.com/index.json"
CEF_CDN_BASE = "https://cef-builds.spotifycdn.com/"
SUPPORTED_PLATFORMS = ("macosarm64", "windows64")
SUPPORTED_TYPES = ("standard", "minimal")
KEEP_LOCALE_PAKS = frozenset({"en-US.pak", "es.pak"})


def detect_platform() -> str:
    system = platform.system().lower()
    machine = platform.machine().lower()
    if system == "darwin" and machine in ("arm64", "aarch64"):
        return "macosarm64"
    if system == "windows" and machine in ("amd64", "x86_64"):
        return "windows64"
    raise SystemExit(
        f"Unsupported host platform ({system}/{machine}). "
        f"Pass --platform with one of: {', '.join(SUPPORTED_PLATFORMS)}"
    )


def fetch_json(url: str) -> dict:
    req = urllib.request.Request(url, headers={"User-Agent": "helios-fetch-cef/1.0"})
    with urllib.request.urlopen(req, timeout=60) as resp:
        return json.loads(resp.read().decode("utf-8"))


def select_release(index: dict, cef_platform: str, dist_type: str, pinned_version: str | None) -> tuple[str, str, str]:
    platform_entry = index.get(cef_platform)
    if not platform_entry:
        raise SystemExit(f"Platform '{cef_platform}' not found in CEF index.")

    versions = platform_entry.get("versions", [])
    for entry in versions:
        version_str = entry.get("cef_version", "")
        channel = entry.get("channel", "")
        if pinned_version:
            if version_str != pinned_version:
                continue
        elif channel != "stable":
            continue

        for file_info in entry.get("files", []):
            if file_info.get("type") == dist_type and file_info.get("name", "").endswith(".tar.bz2"):
                sha256 = file_info.get("sha256")
                if not sha256:
                    # Fallback: fetch .sha256 sidecar if absent in index
                    sha256 = fetch_sidecar_sha256(file_info["name"])
                return version_str, file_info["name"], sha256

    raise SystemExit(
        f"No matching CEF {dist_type} release found for platform '{cef_platform}'"
        + (f" and version '{pinned_version}'" if pinned_version else "")
    )


def fetch_sidecar_sha256(archive_name: str) -> str:
    url = f"{CEF_CDN_BASE}{archive_name}.sha256"
    req = urllib.request.Request(url, headers={"User-Agent": "helios-fetch-cef/1.0"})
    with urllib.request.urlopen(req, timeout=30) as resp:
        return resp.read().decode("utf-8").strip().split()[0]


def sha256_file(path: Path) -> str:
    hasher = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1024 * 1024), b""):
            hasher.update(chunk)
    return hasher.hexdigest()


def download_file(url: str, dest: Path) -> None:
    dest.parent.mkdir(parents=True, exist_ok=True)
    tmp = dest.with_suffix(dest.suffix + ".part")
    req = urllib.request.Request(url, headers={"User-Agent": "helios-fetch-cef/1.0"})
    print(f"[fetch-cef] Downloading {url}")
    with urllib.request.urlopen(req, timeout=300) as resp, tmp.open("wb") as out:
        total = int(resp.headers.get("Content-Length", "0"))
        downloaded = 0
        last_pct = -1
        while True:
            chunk = resp.read(1024 * 512)
            if not chunk:
                break
            out.write(chunk)
            downloaded += len(chunk)
            if total > 0:
                pct = int(downloaded * 100 / total)
                if pct >= last_pct + 10 or pct == 100:
                    last_pct = pct
                    print(f"[fetch-cef] Progress: {pct}% ({downloaded // (1024 * 1024)} MB / {total // (1024 * 1024)} MB)")
    tmp.replace(dest)


def safe_extract_tar(archive_path: Path, dest_dir: Path) -> None:
    dest_dir.mkdir(parents=True, exist_ok=True)
    dest_resolved = dest_dir.resolve()
    with tarfile.open(archive_path, "r:bz2") as tar:
        for member in tar.getmembers():
            member_path = (dest_dir / member.name).resolve()
            if not str(member_path).startswith(str(dest_resolved)):
                raise SystemExit(f"Blocked unsafe tar member path: {member.name}")
        tar.extractall(path=dest_dir)


def prune_unused_locale_paks(extracted_root: Path) -> tuple[int, int]:
    """Removes unnecessary Chromium locale .pak files, keeping only en-US.pak and es.pak."""
    removed_files = 0
    saved_bytes = 0
    for locales_dir in extracted_root.rglob("locales"):
        if not locales_dir.is_dir():
            continue
        for pak in locales_dir.glob("*.pak"):
            if pak.name not in KEEP_LOCALE_PAKS:
                saved_bytes += pak.stat().st_size
                pak.unlink()
                removed_files += 1
        # Also remove macOS .lproj bundles other than en / es if present
    for lproj in extracted_root.rglob("*.lproj"):
        if lproj.is_dir() and lproj.name not in ("en.lproj", "en_US.lproj", "es.lproj"):
            for f in lproj.rglob("*"):
                if f.is_file():
                    saved_bytes += f.stat().st_size
            shutil.rmtree(lproj)
            removed_files += 1
    return removed_files, saved_bytes


def prune_debug_and_dev_bloat(extracted_root: Path) -> tuple[int, int]:
    """Removes .pdb symbols, Debug/ folders, sample apps, and unused build artifacts."""
    removed_files = 0
    saved_bytes = 0

    for dir_name in ("Debug", "tests", "cmake"):
        for d in list(extracted_root.rglob(dir_name)):
            if d.is_dir():
                for f in d.rglob("*"):
                    if f.is_file():
                        saved_bytes += f.stat().st_size
                shutil.rmtree(d)
                removed_files += 1

    for pattern in ("*.pdb", "*.dSYM", "cefclient*", "cefsimple*", "ceftests*"):
        for item in list(extracted_root.rglob(pattern)):
            if item.is_file():
                saved_bytes += item.stat().st_size
                item.unlink()
                removed_files += 1
            elif item.is_dir():
                for f in item.rglob("*"):
                    if f.is_file():
                        saved_bytes += f.stat().st_size
                shutil.rmtree(item)
                removed_files += 1

    return removed_files, saved_bytes


def main() -> int:
    parser = argparse.ArgumentParser(description="Fetch and verify official CEF binary distribution.")
    parser.add_argument("--platform", choices=SUPPORTED_PLATFORMS, default=None, help="Target CEF platform.")
    parser.add_argument("--type", dest="dist_type", choices=SUPPORTED_TYPES, default="minimal", help="Distribution type.")
    parser.add_argument("--version", default=None, help="Pin exact cef_version (defaults to latest stable).")
    parser.add_argument("--sha256", default=None, help="Optional expected SHA-256 override.")
    parser.add_argument("--output-root", default="target/cef", help="Base output directory.")
    parser.add_argument("--force", action="store_true", help="Re-download and re-extract even if already present.")
    args = parser.parse_args()

    cef_platform = args.platform or detect_platform()
    repo_root = Path(__file__).resolve().parent.parent
    out_dir = (repo_root / args.output_root / cef_platform).resolve()
    marker_file = out_dir / ".cef-version"

    print(f"[fetch-cef] Querying CEF index for {cef_platform} ({args.dist_type})...")
    index = fetch_json(CEF_INDEX_URL)
    version, archive_name, expected_sha256 = select_release(index, cef_platform, args.dist_type, args.version)
    if args.sha256:
        expected_sha256 = args.sha256.lower()

    if not args.force and marker_file.exists():
        installed = marker_file.read_text(encoding="utf-8").strip()
        if installed == f"{version}:{expected_sha256}":
            print(f"[fetch-cef] CEF {version} already installed and verified in {out_dir}")
            return 0

    archive_path = repo_root / args.output_root / archive_name
    if args.force or not archive_path.exists() or sha256_file(archive_path) != expected_sha256:
        download_file(f"{CEF_CDN_BASE}{archive_name}", archive_path)

    actual_sha256 = sha256_file(archive_path)
    if actual_sha256.lower() != expected_sha256.lower():
        archive_path.unlink(missing_ok=True)
        raise SystemExit(
            f"[fetch-cef] SHA-256 mismatch for {archive_name}!\n"
            f"  Expected: {expected_sha256}\n"
            f"  Actual:   {actual_sha256}"
        )
    print(f"[fetch-cef] SHA-256 verified: {actual_sha256}")

    if out_dir.exists():
        shutil.rmtree(out_dir)

    print(f"[fetch-cef] Extracting {archive_name} into {out_dir}...")
    safe_extract_tar(archive_path, out_dir)

    pruned_count, saved_bytes = prune_unused_locale_paks(out_dir)
    saved_mb = saved_bytes / (1024 * 1024)
    print(
        f"[fetch-cef] Pruned {pruned_count} unused locale files/bundles "
        f"(kept {', '.join(sorted(KEEP_LOCALE_PAKS))}, saved {saved_mb:.2f} MB)"
    )

    bloat_count, bloat_bytes = prune_debug_and_dev_bloat(out_dir)
    bloat_mb = bloat_bytes / (1024 * 1024)
    print(
        f"[fetch-cef] Pruned {bloat_count} debug/symbol/sample artifacts "
        f"(.pdb, Debug/, tests/, cmake/, samples; saved {bloat_mb:.2f} MB)"
    )

    marker_file.write_text(f"{version}:{expected_sha256}\n", encoding="utf-8")

    # Remove archive after successful extraction to conserve disk space
    archive_path.unlink(missing_ok=True)
    print(f"[fetch-cef] Ready: CEF {version} at {out_dir}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
