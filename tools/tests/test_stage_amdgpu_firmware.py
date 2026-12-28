import importlib.util
import lzma
import pathlib
import struct
import tempfile
import unittest

spec = importlib.util.spec_from_file_location("stage_amdgpu", pathlib.Path(__file__).resolve().parents[1] / "stage-amdgpu-firmware.py")
stage = importlib.util.module_from_spec(spec)
spec.loader.exec_module(stage)

class StageTests(unittest.TestCase):
    def test_staging_and_validation(self):
        with tempfile.TemporaryDirectory() as td:
            root = pathlib.Path(td)
            source = root / "amdgpu"
            source.mkdir()
            dst = root / "out"
            blob = struct.pack("<IIHHHHIIII", 36, 32, 1, 0, 4, 1, 123, 4, 32, 0) + b"abcd"
            for name in stage.NAMES:
                (source / (name + ".xz")).write_bytes(lzma.compress(blob))
            stage.stage(root, dst)
            self.assertEqual({p.name for p in dst.iterdir()}, set(stage.NAMES))
            self.assertEqual((dst / stage.NAMES[0]).read_bytes(), blob)
            (source / stage.NAMES[0]).write_bytes(b"invalid")
            with self.assertRaises(ValueError):
                stage.stage(root, dst)
            self.assertEqual((dst / stage.NAMES[0]).read_bytes(), blob)

    def test_bounds(self):
        for blob in [b"", b"\0" * 32, b"\0" * (stage.MAX_BLOB+1)]:
            with self.assertRaises(ValueError):
                stage.container(blob)
