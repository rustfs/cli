#!/usr/bin/env python3
import argparse
import datetime as dt
import hashlib
import json
import os
import re
import sys
import tomllib
import uuid
from pathlib import Path

PACKAGE = "rustfs-cli"


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Generate release SBOM and provenance files for rustfs-cli assets.",
    )
    parser.add_argument("--asset-dir", required=True, help="Directory containing release assets.")
    parser.add_argument("--version", required=True, help="Release version or tag, e.g. v0.1.38.")
    parser.add_argument("--tag", default="", help="Release tag.")
    parser.add_argument("--build-type", default="release", help="Build type, such as release or prerelease.")
    parser.add_argument("--repository", default=os.getenv("GITHUB_REPOSITORY", "rustfs/cli"))
    parser.add_argument("--ref", default=os.getenv("GITHUB_REF", ""))
    parser.add_argument("--sha", default=os.getenv("GITHUB_SHA", ""))
    parser.add_argument("--run-id", default=os.getenv("GITHUB_RUN_ID", ""))
    parser.add_argument("--run-attempt", default=os.getenv("GITHUB_RUN_ATTEMPT", ""))
    parser.add_argument("--cargo-lock", default="Cargo.lock", help="Cargo.lock path.")
    parser.add_argument("--workflow", default="release.yml", help="Workflow that assembled these assets.")
    parser.add_argument("--metadata-file", help="Use an existing cargo metadata JSON file.")
    parser.add_argument("--receipts-dir", help="Directory with build producer receipt JSON files.")
    parser.add_argument("--update-checksums", action="store_true", help="Rewrite SHA256SUMS after generating the supply-chain files.")
    return parser.parse_args()


def load_packages(metadata_file: str | None, cargo_lock: str) -> list[dict]:
    if metadata_file:
        with open(metadata_file, "r", encoding="utf-8") as handle:
            packages = json.load(handle).get("packages", [])
    else:
        with open(cargo_lock, "rb") as handle:
            packages = tomllib.load(handle).get("package", [])
    if not packages:
        raise RuntimeError("no packages found in the Cargo lockfile/metadata")
    return packages


def utc_now() -> str:
    return dt.datetime.now(dt.UTC).replace(microsecond=0).isoformat().replace("+00:00", "Z")


def safe_version(version: str) -> str:
    return re.sub(r"[^A-Za-z0-9._-]+", "-", version).strip("-") or "unknown"


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def package_type(package: dict) -> str:
    for target in package.get("targets", []):
        if "bin" in target.get("kind", []) and target.get("name") == PACKAGE:
            return "application"
    return "library"


def component_from_package(package: dict) -> dict:
    component = {
        "type": package_type(package),
        "name": package["name"],
        "version": package["version"],
        "purl": f"pkg:cargo/{package['name']}@{package['version']}",
    }

    license_expr = package.get("license")
    if license_expr:
        component["licenses"] = [{"expression": license_expr}]

    source = package.get("source")
    if source:
        component["externalReferences"] = [{"type": "distribution", "url": source}]

    checksum = package.get("checksum")
    if checksum:
        component["hashes"] = [{"alg": "SHA-256", "content": checksum}]

    return component


def build_sbom(packages: list[dict], args: argparse.Namespace, timestamp: str) -> dict:
    components = [component_from_package(package) for package in packages]
    components.sort(key=lambda item: (item["name"], item.get("version", "")))
    component_version = args.version.lstrip("v")

    return {
        "bomFormat": "CycloneDX",
        "specVersion": "1.6",
        "serialNumber": f"urn:uuid:{uuid.uuid4()}",
        "version": 1,
        "metadata": {
            "timestamp": timestamp,
            "tools": {
                "components": [
                    {
                        "type": "application",
                        "name": "Cargo.lock",
                        "version": "version 4",
                    },
                    {
                        "type": "application",
                        "name": "generate_release_supply_chain_assets.py",
                        "version": "1",
                    },
                ]
            },
            "component": {
                "type": "application",
                "name": PACKAGE,
                "version": component_version,
                "purl": f"pkg:cargo/{PACKAGE}@{component_version}",
            },
            "properties": [
                {
                    "name": "rustfs:sbom:scope",
                    "value": "resolved Cargo.lock inventory across all workspace targets and features, including development dependencies; not an observed distribution inventory",
                },
                {
                    "name": "rustfs:sbom:source",
                    "value": args.cargo_lock,
                },
                {
                    "name": "rustfs:sbom:lockfile-sha256",
                    "value": sha256_file(Path(args.cargo_lock)),
                },
            ],
        },
        "components": components,
    }


def is_release_asset(path: Path) -> bool:
    name = path.name
    if name.endswith((".sbom.cdx.json", ".provenance.json", ".sha256", ".sha256.sigstore.json")):
        return False
    return name.endswith((".zip", ".tar.gz", ".tgz", ".deb", ".rpm"))


def load_receipts(receipts_dir: str | None) -> list[dict]:
    if not receipts_dir:
        return []
    path = Path(receipts_dir)
    if not path.is_dir():
        raise RuntimeError(f"receipts directory does not exist: {receipts_dir}")
    receipts = []
    for item in sorted(path.glob("*.json")):
        data = json.loads(item.read_text(encoding="utf-8"))
        if not isinstance(data, dict):
            raise RuntimeError(f"receipt {item.name} is not a JSON object")
        receipts.append(data)
    return receipts


def build_provenance(asset_dir: Path, args: argparse.Namespace, timestamp: str, receipts: list[dict]) -> dict:
    subjects = []
    for asset in sorted(path for path in asset_dir.iterdir() if path.is_file() and is_release_asset(path)):
        subjects.append(
            {
                "name": asset.name,
                "digest": {"sha256": sha256_file(asset)},
            }
        )

    if not subjects:
        raise RuntimeError(f"no release assets found in {asset_dir}")

    workflow_ref = f"{args.repository}/.github/workflows/{args.workflow}"
    invocation = args.run_id
    if args.run_attempt:
        invocation = f"{invocation}/attempts/{args.run_attempt}" if invocation else args.run_attempt

    producer_commits = {receipt.get("commit") for receipt in receipts if receipt.get("commit")}
    if args.sha and any(commit != args.sha for commit in producer_commits):
        raise RuntimeError("build receipts do not match the release source commit")
    if not args.sha and len(producer_commits) == 1:
        args.sha = next(iter(producer_commits))
    producer_runs = {
        (receipt.get("run_id"), receipt.get("run_attempt"))
        for receipt in receipts
        if receipt.get("run_id")
    }
    if len(producer_runs) == 1:
        run_id, run_attempt = next(iter(producer_runs))
        invocation = f"{run_id}/attempts/{run_attempt}" if run_attempt else str(run_id)

    internal_parameters = {
        "sha": args.sha,
        "repository": args.repository,
    }
    if receipts:
        internal_parameters["producers"] = receipts

    return {
        "_type": "https://in-toto.io/Statement/v1",
        "subject": subjects,
        "predicateType": "https://slsa.dev/provenance/v1",
        "predicate": {
            "buildDefinition": {
                "buildType": "https://github.com/ActionsWorkflow@v1",
                "externalParameters": {
                    "workflow": workflow_ref,
                    "ref": args.ref,
                    "tag": args.tag,
                    "version": args.version,
                    "buildType": args.build_type,
                },
                "internalParameters": internal_parameters,
                "resolvedDependencies": [
                    {
                        "uri": f"git+https://github.com/{args.repository}.git",
                        "digest": {"gitCommit": args.sha},
                    }
                ],
            },
            "runDetails": {
                "builder": {"id": f"https://github.com/{args.repository}/actions"},
                "metadata": {
                    "invocationId": invocation,
                },
            },
        },
    }


def update_checksums(asset_dir: Path) -> None:
    names = sorted(
        path.name
        for path in asset_dir.iterdir()
        if path.is_file()
        and (is_release_asset(path) or path.name.endswith((".sbom.cdx.json", ".provenance.json")))
    )
    lines = []
    for name in names:
        lines.append(f"{sha256_file(asset_dir / name)}  {name}")
    (asset_dir / "SHA256SUMS").write_text("\n".join(lines) + "\n", encoding="utf-8")


def write_json(path: Path, payload: dict) -> None:
    with path.open("w", encoding="utf-8") as handle:
        json.dump(payload, handle, indent=2, sort_keys=True)
        handle.write("\n")


def main() -> int:
    args = parse_args()
    asset_dir = Path(args.asset_dir)
    if not asset_dir.is_dir():
        raise RuntimeError(f"asset directory does not exist: {asset_dir}")

    timestamp = utc_now()
    packages = load_packages(args.metadata_file, args.cargo_lock)
    receipts = load_receipts(args.receipts_dir)
    version = safe_version(args.version)

    sbom_path = asset_dir / f"{PACKAGE}-{version}.sbom.cdx.json"
    provenance_path = asset_dir / f"{PACKAGE}-{version}.provenance.json"

    write_json(sbom_path, build_sbom(packages, args, timestamp))
    write_json(provenance_path, build_provenance(asset_dir, args, timestamp, receipts))
    if args.update_checksums:
        update_checksums(asset_dir)

    print(f"Generated {sbom_path}")
    print(f"Generated {provenance_path}")
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except Exception as exc:
        print(f"error: {exc}", file=sys.stderr)
        raise SystemExit(1)
