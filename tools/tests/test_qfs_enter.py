import argparse
import importlib.util
from pathlib import Path
import struct
import tempfile
import unittest

spec = importlib.util.spec_from_file_location("qfs_enter", Path(__file__).resolve().parents[1] / "qfs-enter.py")
entry = importlib.util.module_from_spec(spec)
spec.loader.exec_module(entry)


class EnterTests(unittest.TestCase):
    def test_disk_validation(self):
        with tempfile.TemporaryDirectory() as temp:
            image = Path(temp) / "disk.img"
            with image.open("wb") as stream:
                stream.truncate(4096)
                header = bytearray(512)
                header[:8] = b"EFI PART"
                struct.pack_into("<QII", header, 72, 2, 128, 128)
                stream.seek(512)
                stream.write(header)
                part = bytearray(128)
                part[:16] = bytes.fromhex("5152494d5346524d89524f4f54000001")
                struct.pack_into("<QQ", part, 32, 4, 7)
                stream.seek(1152)
                stream.write(part)
                stream.seek(2048)
                stream.write(b"MIRQFS\0\0")
            self.assertEqual(entry.regular_file(image), image.resolve())
            entry.validate_disk(image)
            with image.open("r+b") as stream:
                stream.seek(1152)
                stream.write(b"wrong partition!")
            with self.assertRaises(ValueError):
                entry.validate_disk(image)
            with self.assertRaises(ValueError):
                entry.regular_file(Path(temp))
            if Path("/dev/null").exists():
                with self.assertRaises(ValueError):
                    entry.regular_file("/dev/null")

    def test_overlay_and_persistence(self):
        args = argparse.Namespace(qemu="qemu", memory=2048, cpus=4, accel="tcg", write=False)
        cmd = entry.command(args, Path("/tmp/disk,image"), Path("/tmp/code"), Path("/tmp/vars"))
        self.assertIn("-snapshot", cmd)
        self.assertIn("if=none,id=stick,format=raw,file=/tmp/disk,,image", cmd)
        args.write = True
        args.accel = "kvm"
        cmd = entry.command(args, Path("/tmp/disk"), Path("/tmp/code"), Path("/tmp/vars"))
        self.assertNotIn("-snapshot", cmd)
        self.assertIn("host", cmd)
        self.assertIn("mon:stdio", cmd)


if __name__ == "__main__":
    unittest.main()
