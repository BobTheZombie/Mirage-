import importlib.util
from pathlib import Path
import struct
import subprocess
import tempfile
import unittest
import zlib

TOOLS = Path(__file__).resolve().parents[1]
REPO = TOOLS.parent
spec = importlib.util.spec_from_file_location('build_qfs_usb', TOOLS / 'build-qfs-usb.py')
builder = importlib.util.module_from_spec(spec)
spec.loader.exec_module(builder)


class QfsUsb(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.path = Path(self.temp.name)
        self.esp = self.path / 'esp.img'
        self.root = self.path / 'root.img'
        self.image = self.path / 'usb.img'
        # Small synthetic boot sectors test assembly/verification, not bootability.
        esp = bytearray(512 * 8)
        esp[510:512] = b'\x55\xaa'
        esp[82:90] = b'FAT32   '
        esp[550:555] = b'efi!!'
        self.esp.write_bytes(esp)
        qfs = bytearray(512 * 513)
        qfs[:8] = b'MIRQFS\0\0'
        struct.pack_into('<HH', qfs, 8, 5, 512)
        struct.pack_into('<Q', qfs, 48, 513)
        qfs[600:605] = b'data!'
        self.root.write_bytes(qfs)

    def flash(self, *args, ok=True):
        result = subprocess.run([str(REPO / 'build/qfsflash'), '--image', str(self.image), *map(str,args), '--verify'], capture_output=True, text=True)
        self.assertEqual(result.returncode == 0, ok, result.stdout+result.stderr)
        return result

    def test_gpt_and_payload(self):
        builder.build(self.esp, self.root, self.image, 8*1024*1024)
        data = self.image.read_bytes()
        last = len(data)//512 - 1
        self.assertEqual(data[450], 0xee)
        self.assertEqual(struct.unpack_from('<I', data, 458)[0], last)
        for sector in (1,last):
            h = bytearray(data[sector*512:(sector+1)*512])
            crc = struct.unpack_from('<I',h,16)[0]
            h[16:20] = b'\0'*4
            self.assertEqual(zlib.crc32(h[:92]), crc)
        table = data[1024:1024+16384]
        self.assertEqual(table, data[(last-32)*512:last*512])
        self.assertEqual(table[:16], builder.ESP_TYPE.bytes_le)
        self.assertEqual(table[128:144], builder.QFS_TYPE.bytes_le)
        rs, re = struct.unpack_from('<QQ',table,160)
        es, ee = struct.unpack_from('<QQ',table,32)
        self.assertEqual(data[es*512:(ee+1)*512], self.esp.read_bytes())
        self.assertEqual(data[rs*512:(re+1)*512], self.root.read_bytes())
        self.assertLess(re,last-32)

    def test_writer_verifies_and_rejects_wrong_geometry(self):
        builder.build(self.esp,self.root,self.image)
        target=self.path/'target.img'; target.write_bytes(b'\xcc'*self.image.stat().st_size)
        self.flash('--test-file',target)
        self.assertEqual(target.read_bytes(), self.image.read_bytes())
        target.write_bytes(b'too small')
        self.flash('--test-file',target,ok=False)
        self.assertEqual(target.read_bytes(),b'too small')

    def test_writer_rejects_corrupt_gpt_and_regular_device(self):
        builder.build(self.esp,self.root,self.image)
        target=self.path/'target.img'; target.write_bytes(b'\xcc'*self.image.stat().st_size)
        self.flash('--device',target,ok=False)
        with self.image.open('r+b') as f:
            f.seek(512+16); f.write(b'\0\0\0\0')
        self.flash('--test-file',target,ok=False)
        self.assertEqual(target.read_bytes(),b'\xcc'*target.stat().st_size)

    def test_fast_writer_only_updates_gpt_and_partitions(self):
        builder.build(self.esp,self.root,self.image,8*1024*1024)
        original=self.image.read_bytes()
        target=self.path/'target.img'
        target.write_bytes(b'\xcc'*len(original))
        result=self.flash('--fast','--test-file',target)
        self.assertIn('unpartitioned space untouched',result.stdout)
        actual=target.read_bytes()
        es,ee=struct.unpack_from('<QQ',original,1024+32)
        rs,re=struct.unpack_from('<QQ',original,1024+160)
        ranges=[(0,34*512),(es*512,(ee+1)*512),(rs*512,(re+1)*512),
                (len(original)-33*512,len(original))]
        expected=bytearray(b'\xcc'*len(original))
        for start,end in ranges:
            expected[start:end]=original[start:end]
        self.assertEqual(actual,expected)
        result=self.flash('--fast','--test-file',target)
        self.assertIn('wrote 0 bytes',result.stderr)
        self.assertEqual(target.read_bytes(),expected)

    def flash_esp(self, target, ok=True):
        result=subprocess.run([str(REPO/'build/qfsflash'),'--esp',str(self.esp),
                               '--test-file',str(target),'--verify'],
                              capture_output=True,text=True)
        self.assertEqual(result.returncode==0,ok,result.stdout+result.stderr)
        return result

    def test_esp_update_preserves_gpt_root_and_unpartitioned_bytes(self):
        builder.build(self.esp,self.root,self.image,8*1024*1024)
        target=self.path/'target.img'
        target.write_bytes(b'\xcd'*self.image.stat().st_size)
        self.flash('--fast','--test-file',target)
        before=bytearray(target.read_bytes())
        es,ee=struct.unpack_from('<QQ',before,1024+32)
        rs=struct.unpack_from('<Q',before,1024+160)[0]
        # Simulate user data changed since the original root image was built.
        before[rs*512+700:rs*512+710]=b'guest-data'
        target.write_bytes(before)
        with self.esp.open('r+b') as f:
            f.seek(550);f.write(b'new!!')
        result=self.flash_esp(target)
        self.assertIn('QFS and GPT preserved',result.stdout)
        before[es*512:(ee+1)*512]=self.esp.read_bytes()
        self.assertEqual(target.read_bytes(),before)
        self.assertIn('wrote 0 bytes',self.flash_esp(target).stderr)

    def test_esp_update_rejects_wrong_size_and_unrecognized_target(self):
        builder.build(self.esp,self.root,self.image)
        target=self.path/'target.img'
        target.write_bytes(self.image.read_bytes())
        before=target.read_bytes()
        with self.esp.open('ab') as f:f.write(b'\0'*512)
        self.flash_esp(target,ok=False)
        self.assertEqual(target.read_bytes(),before)
        self.esp.write_bytes(self.esp.read_bytes()[:-512])
        target.write_bytes(b'\xcc'*len(before))
        self.flash_esp(target,ok=False)
        self.assertEqual(target.read_bytes(),b'\xcc'*len(before))

    def test_builder_rejects_bad_qfs_and_too_small_disk(self):
        with self.assertRaises(ValueError):
            builder.build(self.esp,self.root,self.image,512)
        self.assertFalse(self.image.exists())
        self.root.write_bytes(b'\0'*512)
        with self.assertRaises(ValueError):
            builder.build(self.esp,self.root,self.image)
        self.assertFalse(self.image.exists())


if __name__=='__main__':
    unittest.main()
