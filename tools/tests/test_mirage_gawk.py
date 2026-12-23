import importlib.util
import pathlib
import tempfile
import unittest

spec = importlib.util.spec_from_file_location("mirage_gawk", pathlib.Path(__file__).resolve().parents[1] / "mirage_gawk.py")
gawk = importlib.util.module_from_spec(spec)
spec.loader.exec_module(gawk)

class GawkAdapterTest(unittest.TestCase):
    def test_private_copy_and_repeat(self):
        with tempfile.TemporaryDirectory() as directory:
            source = pathlib.Path(directory) / "upstream"
            destination = pathlib.Path(directory) / "private"
            source.mkdir()
            original = '#include "awk.h"\nint x;\n'
            (source / "io.c").write_text(original)
            gawk.prepare_gawk(source, destination)
            gawk.prepare_gawk(source, destination)
            self.assertEqual((source / "io.c").read_text(), original)
            self.assertEqual((destination / "io.c").read_text().count("#include <sys/select.h>"), 1)

    def test_missing_anchor(self):
        with self.assertRaises(ValueError):
            gawk.adapt_io("int x;\n")
