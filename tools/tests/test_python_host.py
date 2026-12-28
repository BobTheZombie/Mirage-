"""Host CPython selection/bootstrap tests, without compiling CPython in unit tests."""
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import mirage_python_host as host


class PythonHostTests(unittest.TestCase):
    def test_prefers_usable_installed_python(self):
        with mock.patch.object(host.shutil, "which", return_value="/usr/bin/python3.12"), \
                mock.patch.object(host, "usable", return_value=True):
            self.assertEqual(host.find_host("auto"), Path("/usr/bin/python3.12"))

    def test_missing_or_incompatible_uses_bootstrap(self):
        with mock.patch.object(host.shutil, "which", return_value=None):
            self.assertIsNone(host.find_host("auto"))
        with mock.patch.object(host.shutil, "which", return_value="/usr/bin/python3"), \
                mock.patch.object(host, "usable", return_value=False):
            self.assertIsNone(host.find_host("auto"))
            with self.assertRaisesRegex(SystemExit, "PYTHON_PORT_HOST=auto"):
                host.find_host("python3")

    def test_forced_bootstrap_does_not_use_installed_python(self):
        with mock.patch.object(host.shutil, "which") as which:
            self.assertIsNone(host.find_host("bootstrap"))
            which.assert_not_called()

    def test_explicit_compatible_executable(self):
        with mock.patch.object(host.shutil, "which", return_value="/opt/python/bin/python3.12"), \
                mock.patch.object(host, "usable", return_value=True):
            self.assertEqual(host.find_host("/opt/python/bin/python3.12"),
                             Path("/opt/python/bin/python3.12"))

    def test_host_environment_drops_target_overrides(self):
        with mock.patch.dict(os.environ, {
            "CC": "mirage-gcc", "CFLAGS": "-ffreestanding", "PYTHONPATH": "/target",
            "MAKEFLAGS": " -j4 --jobserver-auth=3,4 -- CC=mirage-gcc",
            "MFLAGS": "-j4", "MAKEOVERRIDES": "CC=mirage-gcc",
        }, clear=True):
            env = host.native_environment("cc")
        self.assertEqual(env["CC"], "cc")
        self.assertEqual(env["CFLAGS"], "-O1 -g0")
        self.assertEqual(env["MAKEFLAGS"], " -j4 --jobserver-auth=3,4")
        for key in ("MAKEOVERRIDES", "MFLAGS", "PYTHONPATH"):
            self.assertNotIn(key, env)

    def test_unverified_source_fails_before_building(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            sources = root / "sources"
            source = sources / ("Python-" + host.VERSION)
            source.mkdir(parents=True)
            (source / "configure").touch()
            build = root / "build"
            with self.assertRaisesRegex(SystemExit, "verified source required"):
                host.bootstrap_host(sources, build, "make", "cc")
            self.assertFalse(build.exists())


if __name__ == "__main__":
    unittest.main()
