import hashlib
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
GENERATOR = ROOT / "scripts/security/generate_release_supply_chain_assets.py"
VERIFIER = ROOT / "scripts/security/verify_release_supply_chain_assets.py"

CARGO_LOCK = """version = 4

[[package]]
name = "rustfs-cli"
version = "0.1.38"

[[package]]
name = "serde"
version = "1.0.229"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
"""

ARCHIVES = [
    "rustfs-cli-linux-amd64-gnu-v0.1.38.tar.gz",
    "rustfs-cli-linux-arm64-gnu-v0.1.38.tar.gz",
    "rustfs-cli-linux-amd64-v0.1.38.tar.gz",
    "rustfs-cli-linux-arm64-v0.1.38.tar.gz",
]
PACKAGES = [
    "rustfs-cli_0.1.38_amd64.deb",
    "rustfs-cli_0.1.38_arm64.deb",
    "rustfs-cli-0.1.38-1.x86_64.rpm",
    "rustfs-cli-0.1.38-1.aarch64.rpm",
]
VERSION = "v0.1.38"
COMMIT = "0123456789abcdef0123456789abcdef01234567"


def sha256(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


class SupplyChainAssetsTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        self.assets = self.root / "release-assets"
        self.receipts = self.root / "build-receipts"
        self.assets.mkdir()
        self.receipts.mkdir()
        for name in ARCHIVES + PACKAGES:
            (self.assets / name).write_bytes(("payload-" + name).encode())
        (self.receipts / "build-receipt-linux-amd64.json").write_text(
            json.dumps(
                {
                    "schema": 1,
                    "repository": "rustfs/cli",
                    "workflow": "release.yml",
                    "ref": "refs/tags/" + VERSION,
                    "commit": COMMIT,
                    "run_id": "12345",
                    "run_attempt": "1",
                    "target": "x86_64-unknown-linux-gnu",
                    "os": "linux",
                    "arch": "amd64",
                    "archive": ARCHIVES[0],
                    "sha256": sha256(self.assets / ARCHIVES[0]),
                    "built_at": "2026-12-31T00:00:00Z",
                }
            ),
            encoding="utf-8",
        )
        (self.receipts / "build-receipt-linux-arm64.json").write_text(
            json.dumps(
                {
                    "schema": 1,
                    "repository": "rustfs/cli",
                    "workflow": "release.yml",
                    "ref": "refs/tags/" + VERSION,
                    "commit": COMMIT,
                    "run_id": "12345",
                    "run_attempt": "1",
                    "target": "aarch64-unknown-linux-gnu",
                    "os": "linux",
                    "arch": "arm64",
                    "archive": ARCHIVES[1],
                    "sha256": sha256(self.assets / ARCHIVES[1]),
                    "built_at": "2026-12-31T00:00:00Z",
                }
            ),
            encoding="utf-8",
        )

    def tearDown(self):
        self.tmp.cleanup()

    def generate(self, lock: str = CARGO_LOCK, expect_ok: bool = True) -> subprocess.CompletedProcess:
        lock_file = self.root / "Cargo.lock"
        lock_file.write_text(lock, encoding="utf-8")
        result = subprocess.run(
            [
                sys.executable,
                str(GENERATOR),
                "--asset-dir",
                str(self.assets),
                "--version",
                VERSION,
                "--tag",
                VERSION,
                "--build-type",
                "release",
                "--repository",
                "rustfs/cli",
                "--ref",
                "refs/tags/" + VERSION,
                "--sha",
                COMMIT,
                "--run-id",
                "12345",
                "--run-attempt",
                "1",
                "--cargo-lock",
                str(lock_file),
                "--receipts-dir",
                str(self.receipts),
                "--update-checksums",
                "--workflow",
                "release.yml",
            ],
            capture_output=True,
            text=True,
            cwd=ROOT,
        )
        if expect_ok:
            self.assertEqual(result.returncode, 0, result.stderr)
        return result

    def verify(self) -> subprocess.CompletedProcess:
        return subprocess.run(
            [
                sys.executable,
                str(VERIFIER),
                "--asset-dir",
                str(self.assets),
                "--version",
                VERSION,
            ],
            capture_output=True,
            text=True,
            cwd=ROOT,
        )

    def test_generates_exact_records_and_covers_all_release_assets(self):
        self.generate()
        sbom_name = f"rustfs-cli-{VERSION}.sbom.cdx.json"
        prov_name = f"rustfs-cli-{VERSION}.provenance.json"
        sbom = json.loads((self.assets / sbom_name).read_text(encoding="utf-8"))
        provenance = json.loads((self.assets / prov_name).read_text(encoding="utf-8"))

        self.assertEqual(sbom["bomFormat"], "CycloneDX")
        self.assertEqual(sbom["specVersion"], "1.6")
        names = [component["name"] for component in sbom["components"]]
        self.assertEqual(names, ["rustfs-cli", "serde"])
        properties = {item["name"]: item["value"] for item in sbom["metadata"]["properties"]}
        self.assertIn("not an observed distribution inventory", properties["rustfs:sbom:scope"])
        self.assertEqual(len(properties["rustfs:sbom:lockfile-sha256"]), 64)
        self.assertEqual(
            {item["name"] for item in provenance["subject"]},
            set(ARCHIVES + PACKAGES),
        )
        for item in provenance["subject"]:
            self.assertEqual(item["digest"]["sha256"], sha256(self.assets / item["name"]))
        sums = (self.assets / "SHA256SUMS").read_text(encoding="utf-8")
        self.assertIn(sbom_name, sums)
        self.assertIn(prov_name, sums)
        for name in PACKAGES:
            self.assertIn(name, sums)

        check = self.verify()
        self.assertEqual(check.returncode, 0, check.stderr)

        # Retry/rerun of the assembly with the same producer receipts must
        # replace the previous records and keep the final coverage valid.
        self.generate()
        check_retry = self.verify()
        self.assertEqual(check_retry.returncode, 0, check_retry.stderr)

    def test_empty_lockfile_is_rejected(self):
        result = self.generate(lock="version = 4\n", expect_ok=False)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("no packages found", result.stderr)


if __name__ == "__main__":
    unittest.main()
