"""Host-side packaging checks; execution must be tested inside Mirage."""
import sys
import tempfile
import unittest
import zipfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from mirage_python import DISABLED_MODULES, REQUIRED_MODULES, make_stdlib_zip, module_profile


class PythonPortTests(unittest.TestCase):
    def test_static_profile(self):
        with tempfile.TemporaryDirectory() as directory:
            port = Path(directory)
            profile = (
                "MACHDEP=mirage\nDYNLOADFILE=dynload_stub.o\n"
                "MODBUILT_NAMES=" + " ".join(sorted(REQUIRED_MODULES)) + "\n"
                "MODDISABLED_NAMES=" + " ".join(sorted(DISABLED_MODULES)) + "\n"
                "MODSHARED_NAMES=\n"
            )
            makefile = port / "Makefile"
            makefile.write_text(profile)
            self.assertEqual(module_profile(port), REQUIRED_MODULES)
            for invalid in (
                profile.replace("MODSHARED_NAMES=\n", "MODSHARED_NAMES=_socket\n"),
                profile.replace("MACHDEP=mirage", "MACHDEP=linux"),
                profile.replace("DYNLOADFILE=dynload_stub.o", "DYNLOADFILE=dynload_shlib.o"),
                profile.replace(" math ", " "),
            ):
                makefile.write_text(invalid)
                with self.assertRaises(ValueError):
                    module_profile(port)

    def test_stdlib_zip(self):
        required = ("encodings/__init__.py", "encodings/utf_8.py",
                    "json/__init__.py", "os.py", "site.py", "hashlib.py", "struct.py")
        with tempfile.TemporaryDirectory() as directory:
            base = Path(directory)
            lib = base / "Lib"
            for name in required + ("tests/test_os.py", "ensurepip/__init__.py",
                                    "encodings/__pycache__/file.pyc"):
                target = lib / name
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_text("# fixture\n")
            config = base / "_sysconfigdata__mirage_x86_64-mirage.py"
            config.write_text("build_time_vars = {}\n")
            output = base / "python312.zip"
            self.assertEqual(make_stdlib_zip(lib, output, config), len(required) + 1)
            with zipfile.ZipFile(output) as archive:
                self.assertEqual(set(archive.namelist()), set(required) | {config.name})
                self.assertTrue(all(i.compress_type == zipfile.ZIP_STORED
                                    for i in archive.infolist()))
                self.assertIsNone(archive.testzip())
            (lib / "encodings/utf_8.py").unlink()
            with self.assertRaises(ValueError):
                make_stdlib_zip(lib, output, config)


if __name__ == "__main__":
    unittest.main()
