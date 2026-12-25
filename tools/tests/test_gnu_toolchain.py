import importlib.util
import pathlib
import tempfile
import unittest

spec = importlib.util.spec_from_file_location(
    "toolchain", pathlib.Path(__file__).resolve().parents[1]/"gnu-toolchain.py")
toolchain = importlib.util.module_from_spec(spec)
spec.loader.exec_module(toolchain)

class RuntimeHeadersTest(unittest.TestCase):
    def test_stale_target_copies_are_refreshed(self):
        with tempfile.TemporaryDirectory() as directory:
            root=pathlib.Path(directory)
            sdk=root/"sdk"
            sdk.mkdir()
            (sdk/"math.h").write_text("new math")
            (sdk/"sys").mkdir()
            (sdk/"sys/time.h").write_text("new time")
            prefix=root/"cross"
            for name in ("include","sys-include"):
                dest=prefix/toolchain.TRIPLE/name
                dest.mkdir(parents=True)
                (dest/"math.h").write_text("old math")
                (dest/"compiler-owned.h").write_text("keep")
            toolchain.sync_runtime_headers(sdk,prefix)
            for name in ("include","sys-include"):
                dest=prefix/toolchain.TRIPLE/name
                self.assertEqual((dest/"math.h").read_text(),"new math")
                self.assertEqual((dest/"sys/time.h").read_text(),"new time")
                self.assertEqual((dest/"compiler-owned.h").read_text(),"keep")
                self.assertEqual((sdk/"math.h").read_text(),"new math")

if __name__ == "__main__":
    unittest.main()
