import importlib.util
import pathlib
import tarfile
import tempfile
import unittest
from unittest.mock import patch
spec=importlib.util.spec_from_file_location("fetch",pathlib.Path(__file__).resolve().parents[1]/"gnu-fetch.py")
fetch=importlib.util.module_from_spec(spec)
spec.loader.exec_module(fetch)
class FetchTest(unittest.TestCase):
    def test_gawk_release_pin(self):
        name,suffix,base,expected=fetch.PACKAGES["gawk"]
        self.assertEqual((name,suffix,base),("gawk-5.3.1",".tar.xz",fetch.GNU+"gawk/"))
        self.assertEqual(expected,"694db764812a6236423d4ff40ceb7b6c4c441301b72ad502bb5c27e00cd56f78")
    def test_offline_missing(self):
        with tempfile.TemporaryDirectory() as d:
            with self.assertRaises(SystemExit):fetch.fetch(pathlib.Path(d),"hello",True,False)
    def test_cached_wrong_digest(self):
        with tempfile.TemporaryDirectory() as d:
            p=pathlib.Path(d);(p/"hello-2.10.tar.gz").write_bytes(b"bad")
            with self.assertRaises(SystemExit):fetch.fetch(p,"hello",True,False)
    def test_pinned_archive_extract_and_reuse(self):
        with tempfile.TemporaryDirectory() as d:
            p=pathlib.Path(d);name="test-1";archive=p/(name+".tar.gz")
            content=p/"input";content.write_text("ok")
            with tarfile.open(archive,"w:gz") as t:t.add(content,arcname=name+"/configure")
            with patch.dict(fetch.PACKAGES,{"test":(name,".tar.gz","https://example.invalid/",fetch.digest(archive))}):
                fetch.fetch(p,"test",True,True)
                fetch.fetch(p,"test",True,True)
                self.assertEqual((p/name/"configure").read_text(),"ok")

    def test_sha512_pinned_archive(self):
        with tempfile.TemporaryDirectory() as d:
            p=pathlib.Path(d);name="test-512";archive=p/(name+".tar.gz")
            content=p/"input";content.write_text("ok")
            with tarfile.open(archive,"w:gz") as t:t.add(content,arcname=name+"/configure")
            checksum=fetch.digest(archive,"sha512")
            with patch.dict(fetch.PACKAGES,{"test":(name,".tar.gz","https://example.invalid/",checksum)}):
                fetch.fetch(p,"test",True,True)
                self.assertEqual((p/name/".mirage-source-sha256").read_text().strip(),checksum)
