"""Fetch version-pinned GNU/CPython source archives, never execute downloaded code."""
import argparse
import fcntl
import hashlib
import os
from pathlib import Path
import shutil
import tarfile
import tempfile
import urllib.request

# SHA256 from GNU release announcements / distribution source manifests.
GNU = "https://ftp.gnu.org/gnu/"
GCC_INFRA = "https://gcc.gnu.org/pub/gcc/infrastructure/"
PACKAGES = {
    "gawk": ("gawk-5.3.1", ".tar.xz", GNU+"gawk/", "694db764812a6236423d4ff40ceb7b6c4c441301b72ad502bb5c27e00cd56f78"),
    "m4": ("m4-1.4.19", ".tar.xz", GNU+"m4/", "63aede5c6d33b6d9b13511cd0be2cac046f2e70fd0a07aa9573a04a82783af96"),
    "hello": ("hello-2.10", ".tar.gz", GNU+"hello/", "31e066137a962676e89f69d1b65382de95a7ef7d914b8cb956f41ea72e0f516b"),
    "coreutils": ("coreutils-8.32", ".tar.xz", GNU+"coreutils/", "4458d8de7849df44ccab15e16b1548b285224dbba5f08fac070c1c0e0bcc4cfa"),
    "grep": ("grep-3.11", ".tar.xz", GNU+"grep/", "1db2aedde89d0dea42b16d9528f894c8d15dae4e190b59aecc78f5a951276eab"),
    "sed": ("sed-4.9", ".tar.xz", GNU+"sed/", "6e226b732e1cd739464ad6862bd1a1aba42d7982922da7a53519631d24975181"),
    "bash": ("bash-5.2", ".tar.gz", GNU+"bash/", "a139c166df7ff4471c5e0733051642ee5556c1cc8a4a78f145583c5c81ab32fb"),
    "zlib": ("zlib-1.3.2", ".tar.gz", "https://zlib.net/fossils/", "bb329a0a2cd0274d05519d61c667c062e06990d72e125ee2dfa8de64f0119d16"),
    "tar": ("tar-1.35", ".tar.xz", GNU+"tar/", "4d62ff37342ec7aed748535323930c7cf94acf71c3591882b26a7ea50f3edc16"),
    "gzip": ("gzip-1.14", ".tar.xz", GNU+"gzip/", "01a7b881bd220bfdf615f97b8718f80bdfd3f6add385b993dcf6efd14e8c0ac6"),
    "xz": ("xz-5.8.5", ".tar.xz", "https://github.com/tukaani-project/xz/releases/download/v5.8.5/", "753b33d20371fc0765e202763ef7771000b255fcb0b73951cf8c2baa86be47d2"),
    "bzip2": ("bzip2-1.0.8", ".tar.gz", "https://sourceware.org/pub/bzip2/", "ab5a03176ee106d3f0fa90e381da478ddae405918153cca248e682cd0c4a2269"),
    "diffutils": ("diffutils-3.12", ".tar.xz", GNU+"diffutils/", "7c8b7f9fc8609141fdea9cece85249d308624391ff61dedaf528fcb337727dfd"),
    "patch": ("patch-2.8.1", ".tar.xz", GNU+"patch/", "3240c7959c5347c8ed347e3c4201c0337bf4240d5cf09d68889e58eeaba30e17"),
    "make": ("make-4.4.1", ".tar.gz", GNU+"make/", "dd16fb1d67bfab79a72f5e8390735c49e3e8e70b4945a15ab1f81ddb78658fb3"),
    "binutils": ("binutils-2.41", ".tar.xz", GNU+"binutils/", "ae9a5789e23459e59606e6714723f2d3ffc31c03174191ef0d015bdf06007450"),
    "gcc": ("gcc-14.2.0", ".tar.xz", GNU+"gcc/gcc-14.2.0/", "a7b39bc69cbf9e25826c5a60ab26477001f7c08d85cec04bc0e29cabed6f3cc9"),
    # Exact GCC 14.2 contrib/download_prerequisites releases; SHA512
    # published at https://gcc.gnu.org/pub/gcc/infrastructure/sha512.sum.
    "gmp": ("gmp-6.2.1", ".tar.bz2", GCC_INFRA, "8904334a3bcc5c896ececabc75cda9dec642e401fb5397c4992c4fabea5e962c9ce8bd44e8e4233c34e55c8010cc28db0545f5f750cbdbb5f00af538dc763be9"),
    "mpfr": ("mpfr-4.1.0", ".tar.bz2", GCC_INFRA, "410208ee0d48474c1c10d3d4a59decd2dfa187064183b09358ec4c4666e34d74383128436b404123b831e585d81a9176b24c7ced9d913967c5fce35d4040a0b4"),
    "mpc": ("mpc-1.2.1", ".tar.gz", GCC_INFRA, "3279f813ab37f47fdcc800e4ac5f306417d07f539593ca715876e43e04896e1d5bceccfb288ef2908a3f24b760747d0dbd0392a24b9b341bc3e12082e5c836ee"),
    "python": ("Python-3.12.10", ".tar.xz", "https://www.python.org/ftp/python/3.12.10/", "07ab697474595e06f06647417d3c7fa97ded07afc1a7e4454c5639919b46eaea"),
}
def digest(path, algorithm="sha256"):
    with path.open("rb") as f:
        h=hashlib.new(algorithm)
        for chunk in iter(lambda:f.read(1024*1024),b""): h.update(chunk)
    return h.hexdigest()

def fetch(directory, package, offline, extract):
    name, suffix, base, expected = PACKAGES[package]
    algorithm = {64:"sha256",128:"sha512"}[len(expected)]
    archive = directory / (name + suffix)
    with (directory / ("."+name+".lock")).open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        if archive.exists() and digest(archive, algorithm)!=expected:
            raise SystemExit(f"Checksum mismatch: {archive}; remove it and retry")
        if not archive.exists():
            if offline: raise SystemExit(f"Offline: missing {archive}")
            print("Downloading",base+archive.name,flush=True)
            fd,tmp=tempfile.mkstemp(prefix="."+name+".",dir=directory)
            try:
                with os.fdopen(fd,"wb") as out, urllib.request.urlopen(base+archive.name, timeout=60) as response:
                    if not response.geturl().startswith("https://"): raise ValueError("insecure redirect")
                    shutil.copyfileobj(response,out)
                if digest(Path(tmp), algorithm)!=expected: raise ValueError("SHA256 mismatch")
                os.replace(tmp,archive)
            finally:
                Path(tmp).unlink(missing_ok=True)
        print("Verified",archive.name,flush=True)
        if not extract: return
        target=directory/name
        stamp=target/".mirage-source-sha256"
        if target.exists():
            if stamp.is_file() and stamp.read_text().strip()==expected: return
            raise SystemExit(f"Existing unverified tree {target}; move it aside to extract the pinned release")
        # Python data filter rejects traversal, unsafe links, devices and setuid.
        if not hasattr(tarfile,"data_filter"): raise SystemExit("Python tarfile data_filter required (updated Python 3.11+)")
        with tempfile.TemporaryDirectory(prefix="."+name+".",dir=directory) as tmp:
            with tarfile.open(archive) as tar:
                for member in tar.getmembers():
                    if Path(member.name).parts[:1]!=(name,):
                        raise ValueError("unexpected archive root: "+member.name)
                tar.extractall(tmp,filter="data")
            tree=Path(tmp)/name
            (tree/".mirage-source-sha256").write_text(expected+"\n")
            tree.rename(target)

def main():
    p=argparse.ArgumentParser()
    p.add_argument("--directory",required=True,type=Path)
    p.add_argument("--offline",type=int,choices=(0,1),default=0)
    p.add_argument("--extract",action="store_true")
    p.add_argument("packages",nargs="+",choices=PACKAGES)
    args=p.parse_args()
    args.directory.mkdir(parents=True,exist_ok=True)
    for package in args.packages: fetch(args.directory,package,args.offline,args.extract)
if __name__=="__main__": main()
