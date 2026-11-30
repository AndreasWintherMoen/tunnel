"""Exercise the release prompt and version edits in a disposable Git workspace."""

import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[1]


class ReleaseVersionTest(unittest.TestCase):
    def command(self, *args, reply=""):
        return subprocess.run(
            args, cwd=self.repo, input=reply, text=True, capture_output=True,
            check=True, env={**os.environ, "CARGO_NET_OFFLINE": "true",
                             "CARGO_TARGET_DIR": str(self.repo / "target")},
        ).stdout

    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.repo = Path(temporary.name)
        (self.repo / "scripts").mkdir()
        shutil.copy(ROOT / "Makefile", self.repo)
        shutil.copy(ROOT / "scripts/release_version.py", self.repo / "scripts")
        (self.repo / "Cargo.toml").write_text(
            '[workspace]\nmembers = ["server", "client", "protocol"]\nresolver = "2"\n'
            '[workspace.package]\nversion = "1.2.9"\n'
        )
        for crate in ("server", "client", "protocol"):
            directory = self.repo / crate
            (directory / "src").mkdir(parents=True)
            (directory / "Cargo.toml").write_text(
                f'[package]\nname = "tunnel-{crate}"\nversion.workspace = true\nedition = "2021"\n'
            )
            (directory / "src/main.rs").write_text('fn main() { println!(env!("CARGO_PKG_VERSION")); }')
        self.command("cargo", "generate-lockfile")
        self.command("git", "init", "-q")
        self.command("git", "add", ".")
        self.command("git", "-c", "user.name=Test", "-c", "user.email=test@example.invalid",
                     "-c", "commit.gpgsign=false", "commit", "-qm", "fixture")
        self.command("git", "-c", "tag.gpgsign=false", "tag", "v1.2.9")

    def test_answer_then_build(self):
        (self.repo / "server/src/new.rs").touch()
        for reply in ("n\n", ""):
            output = self.command("make", "release-server", reply=reply)
            self.assertIn("[Y/n]", output)
            self.assertEqual(self.command("target/release/tunnel-server").strip(), "1.2.9")
        output = self.command("make", "release", "release-server", reply="maybe\nY\n")
        self.assertIn("Please enter y or n", output)
        self.assertEqual(output.count("Bumped Tunnel"), 1)
        self.assertEqual(self.command("target/release/tunnel-client").strip(), "1.2.10")
        self.assertEqual(self.command("target/release/tunnel-server").strip(), "1.2.10")
        self.assertNotIn("[Y/n]", self.command("make", "release-server", reply="y\n"))

    def test_failed_lockfile_update_restores_the_original_version(self):
        files = [self.repo / name for name in ("Cargo.toml", "Cargo.lock")]
        before = [file.read_bytes() for file in files]
        (self.repo / "server/Cargo.toml").write_text("invalid TOML")
        with self.assertRaises(subprocess.CalledProcessError):
            self.command("make", "bump-patch")
        self.assertEqual([file.read_bytes() for file in files], before)

    def test_scope_enter_and_standalone_bump(self):
        self.assertNotIn("[Y/n]", self.command("make", "release", reply="y\n"))
        (self.repo / "README.md").touch()
        (self.repo / "client/src/extra.rs").touch()
        self.command("git", "add", "client/src/extra.rs")
        self.assertNotIn("[Y/n]", self.command("make", "release-server", reply="y\n"))
        self.assertIn("Bumped Tunnel", self.command("make", "release", reply="\n"))
        self.command("make", "bump-patch")
        self.assertIn('version = "1.2.11"', (self.repo / "Cargo.toml").read_text())
        self.assertEqual((self.repo / "Cargo.lock").read_text().count('version = "1.2.11"'), 3)


if __name__ == "__main__":
    unittest.main()
