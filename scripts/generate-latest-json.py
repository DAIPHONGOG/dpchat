#!/usr/bin/env python3
"""Generate latest.json + SHA256SUMS.txt for Zalux Rush auto-updater.

Usage:
    python3 scripts/generate-latest-json.py \
        --version 1.0.0 \
        --repo todo-laterx/zalux-r \
        --assets-dir release-assets \
        --notes "Release summary..."

Optional Ed25519 signing:
    Set env UPDATER_SIGNING_KEY to a base64-encoded 32-byte raw Ed25519 private seed
    (or PEM private key). Signs the lowercase SHA-256 hex string of each asset so
    `ring::signature::ED25519` inside `src/system/updater.rs` verifies it directly.
"""

from __future__ import annotations

import argparse
import base64
import datetime
import hashlib
import json
import os
from pathlib import Path
from typing import Optional


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()


def load_ed25519_signer(raw_secret: str):
    secret = raw_secret.strip()
    if not secret:
        return None
    from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
    from cryptography.hazmat.primitives.serialization import load_pem_private_key

    if secret.startswith("-----BEGIN"):
        key = load_pem_private_key(secret.encode("utf-8"), password=None)
        if not isinstance(key, Ed25519PrivateKey):
            raise SystemExit("UPDATER_SIGNING_KEY PEM must be an Ed25519 private key")
        return key

    raw = base64.b64decode(secret)
    if len(raw) == 32:
        return Ed25519PrivateKey.from_private_bytes(raw)
    if len(raw) == 64:
        return Ed25519PrivateKey.from_private_bytes(raw[:32])
    raise SystemExit(
        f"UPDATER_SIGNING_KEY decoded to {len(raw)} bytes; expected 32-byte raw seed or PEM"
    )


def match_platform_key(filename: str) -> Optional[str]:
    low = filename.lower()
    if low.endswith(".appimage"):
        if "aarch64" in low or "arm64" in low:
            return "linux-aarch64-appimage"
        return "linux-x86_64-appimage"
    if "windows" in low and low.endswith(".zip"):
        if "arm64" in low or "aarch64" in low:
            return "windows-aarch64-zip"
        return "windows-x86_64-zip"
    if "macos" in low and low.endswith(".app.tar.gz"):
        if "arm64" in low or "aarch64" in low:
            return "macos-aarch64-tar"
        return "macos-x86_64-tar"
    return None


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--version", required=True)
    parser.add_argument(
        "--base-url",
        default="https://khanhhuyen.store/dpchat",
        help="Base HTTPS URL hosting updates (e.g. https://khanhhuyen.store/dpchat)",
    )
    parser.add_argument("--assets-dir", required=True)
    parser.add_argument("--out-dir", default="", help="Optional output dir for latest.json/releases.json/SHA256SUMS.txt")
    parser.add_argument("--existing-releases", default="", help="Optional path to existing releases.json to prepend to")
    parser.add_argument("--notes", default="")
    parser.add_argument("--require-signing-key", action="store_true")
    args = parser.parse_args()

    version = args.version.lstrip("vV")
    tag = f"v{version}"
    base_url = args.base_url.rstrip("/")
    assets_dir = Path(args.assets_dir)
    out_dir = Path(args.out_dir) if args.out_dir else assets_dir
    if not assets_dir.is_dir():
        raise SystemExit(f"Assets directory not found: {assets_dir}")
    out_dir.mkdir(parents=True, exist_ok=True)

    signer = load_ed25519_signer(os.environ.get("UPDATER_SIGNING_KEY", ""))
    if args.require_signing_key and signer is None:
        raise SystemExit("UPDATER_SIGNING_KEY is required for release signing")

    platforms: dict[str, dict] = {}
    checksum_lines: list[str] = []

    for path in sorted(assets_dir.iterdir()):
        if not path.is_file():
            continue
        if path.name in ("latest.json", "releases.json", "SHA256SUMS.txt"):
            continue
        digest = sha256_file(path)
        checksum_lines.append(f"{digest}  {path.name}")

        plat_key = match_platform_key(path.name)
        if not plat_key:
            continue

        entry: dict = {
            "url": f"{base_url}/{tag}/{path.name}",
            "sha256": digest,
            "size": path.stat().st_size,
        }
        if signer is not None:
            sig_bytes = signer.sign(digest.encode("ascii"))
            entry["sig"] = base64.b64encode(sig_bytes).decode("ascii")
        # Ưu tiên gói cập nhật nhẹ (`*-update-*.zip`) cho Auto-Updater thay vì gói full kèm FFmpeg.
        existing = platforms.get(plat_key)
        if existing is not None and "-update-" in existing.get("url", "").lower() and "-update-" not in path.name.lower():
            continue
        platforms[plat_key] = entry

    pub_date = (
        datetime.datetime.now(datetime.timezone.utc)
        .replace(microsecond=0)
        .isoformat()
        .replace("+00:00", "Z")
    )
    release_url = f"{base_url}/{tag}/"

    manifest = {
        "version": version,
        "notes": args.notes.strip(),
        "pub_date": pub_date,
        "release_url": release_url,
        "platforms": platforms,
    }

    (out_dir / "latest.json").write_text(
        json.dumps(manifest, indent=2, ensure_ascii=False) + "\n",
        encoding="utf-8",
    )
    (out_dir / "SHA256SUMS.txt").write_text(
        "\n".join(checksum_lines) + ("\n" if checksum_lines else ""),
        encoding="utf-8",
    )

    releases: list[dict] = []
    existing_path = Path(args.existing_releases) if args.existing_releases else (out_dir / "releases.json")
    if existing_path.is_file():
        try:
            loaded = json.loads(existing_path.read_text(encoding="utf-8"))
            if isinstance(loaded, list):
                releases = [r for r in loaded if isinstance(r, dict) and r.get("tag_name") != tag]
        except Exception:
            releases = []
    releases.insert(
        0,
        {
            "tag_name": tag,
            "name": f"DPChat {tag}",
            "body": args.notes.strip(),
            "published_at": pub_date,
            "html_url": release_url,
            "draft": False,
            "prerelease": "-" in version,
        },
    )
    (out_dir / "releases.json").write_text(
        json.dumps(releases[:15], indent=2, ensure_ascii=False) + "\n",
        encoding="utf-8",
    )
    print(f"Generated latest.json + releases.json for {tag} with platforms: {sorted(platforms.keys())}")


if __name__ == "__main__":
    main()
