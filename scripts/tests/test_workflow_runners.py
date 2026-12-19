"""Check automatic and manually dispatched build targets without running builds."""

import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import textwrap
import unittest


WORKFLOWS = Path(__file__).resolve().parents[2] / ".github/workflows"


class RunnerTests(unittest.TestCase):
    def test_ci_matrices(self):
        ci = (WORKFLOWS / "ci.yml").read_text()
        for job in ("test", "build"):
            with self.subTest(job=job):
                matrix = ci.split(f"\n  {job}:\n", 1)[1].split("    steps:", 1)[0]
                self.assertIn("github.event_name == 'workflow_dispatch' &&", matrix)
                manual, automatic = re.findall(r"'(\[.*\])'", matrix)
                self.assertEqual([row["runner"] for row in json.loads(automatic)], ["ubuntu-latest"])
                self.assertCountEqual([row["runner"] for row in json.loads(manual)],
                                      ["ubuntu-latest", "macos-latest", "windows-latest"])

    def test_release_targets(self):
        release = (WORKFLOWS / "release.yml").read_text()
        select = release.split("        id: select\n", 1)[1].split("        run: |\n", 1)[1]
        script = textwrap.dedent(select.split("\n  build:", 1)[0])
        for event in ("push", "workflow_dispatch"):
            with self.subTest(event=event), tempfile.TemporaryDirectory() as tmp:
                output = Path(tmp) / "output"
                subprocess.run(["bash", "-c", script], check=True,
                               env=dict(os.environ, EVENT_NAME=event, GITHUB_OUTPUT=str(output)))
                rows = json.loads(output.read_text().splitlines()[1])["include"]
                runners = ["ubuntu-latest"] * 4
                if event == "workflow_dispatch":
                    runners.extend(["macos-latest", "macos-latest", "windows-latest"])
                self.assertCountEqual([row["os"] for row in rows], runners)
