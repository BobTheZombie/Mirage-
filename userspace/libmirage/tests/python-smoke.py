"""Run under the real Mirage Python, not the build host."""
import sys
import os
import time
import math
import json
import hashlib
import encodings.utf_8

assert sys.platform == "mirage", sys.platform
assert sys.version_info[:3] == (3, 12, 10), sys.version
assert sum(i*i for i in range(1000)) == 332833500
assert 2**128 == 340282366920938463463374607431768211456
assert math.isclose(math.sqrt(2),1.4142135623730951,rel_tol=1e-14)
assert math.isclose(math.erf(1),0.8427007929497149,rel_tol=1e-14)
assert math.nextafter(1.0,2.0)>1.0
assert json.loads(json.dumps({"data":[1,2,3]})) == {"data":[1,2,3]}
assert "Mirage π 🚀".encode("utf-8").decode("utf-8") == "Mirage π 🚀"
assert "python312.zip" in encodings.utf_8.__file__, encodings.utf_8.__file__
assert hashlib.sha256(b"hello").hexdigest() == "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
a,b=os.urandom(64),os.urandom(64)
assert len(a)==len(b)==64 and a!=b, "hardware entropy"
assert time.get_clock_info("monotonic").resolution > 0
start=time.monotonic()
time.sleep(0.005)
assert time.monotonic() - start >= 0.004
# QFS read/write, seek, fsync, rename, readdir and unlink. Avoid clobbering
# preexisting files; use exclusive mkdir and clean up only our own paths.
directory="/tmp/py-smoke-"+str(os.getpid())
os.mkdir(directory)
path=directory+"/data"
other=directory+"/renamed"
try:
    with open(path,"xb") as stream:
        stream.write(b"Mirage Python QFS\n")
        stream.flush()
        os.fsync(stream.fileno())
    with open(path,"rb") as stream:
        assert stream.read(6)==b"Mirage"
        stream.seek(0)
        assert stream.read()==b"Mirage Python QFS\n"
    os.rename(path,other)
    assert os.listdir(directory)==["renamed"]
finally:
    for p in (path,other):
        try:
            os.unlink(p)
        except FileNotFoundError:
            pass
    os.rmdir(directory)
print("python-smoke: PASS (native CPython, stdlib ZIP, entropy, math, clock, QFS)")
