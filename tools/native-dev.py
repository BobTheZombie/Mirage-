"""Opt-in native development ports. Never execute target ELF on Linux."""
import argparse
from importlib.machinery import SourceFileLoader
from pathlib import Path
import os
import shutil
import subprocess
import sys
import zipfile

ROOT = Path(__file__).resolve().parents[1]
t = SourceFileLoader("mirage_native_toolchain", str(ROOT/"tools/gnu-toolchain.py")).load_module()

def make_source(sources,build):
    pristine=t.source(sources,"make-4.4.1")
    src=build/"toolchain/make-mirage-source"
    name="src/makeint.h"
    original=(pristine/name).read_text()
    guard="#if !defined (__GNU_LIBRARY__) && !defined (POSIX) && !defined (_POSIX_VERSION) && !defined(WINDOWS32)"
    if original.count(guard)!=1:
        raise SystemExit("Unexpected GNU Make legacy prototype guard")
    patched=original.replace(guard,guard+" && !defined(__MIRAGE__)")
    if src.is_symlink():
        raise SystemExit("Refusing symlinked Make source directory")
    if not src.exists():
        shutil.copytree(pristine,src,symlinks=True)
    stamp=".mirage-source-sha256"
    if not (src/stamp).is_file() or (src/stamp).read_bytes()!=(pristine/stamp).read_bytes():
        raise SystemExit("Unexpected private GNU Make source directory")
    dest=src/name
    if dest.is_symlink():
        raise SystemExit("Refusing symlinked makeint.h")
    if dest.read_text()!=patched:
        dest.write_text(patched)
    return src

def build_make(sources, build):
    src=make_source(sources,build)
    env=t.clean_env()
    inputs=t.native_cc(build,env)
    out=build/"toolchain/native-make"
    env["CXX"]="false"
    # POSIX advisory record locks are not implemented by libmirage or
    # the kernel. GNU Make 4.4.1 provides this upstream feature guard
    # across posixos.c, output.c, output.h and main.c. Do not fake locks.
    env["CPPFLAGS"]="-DNO_OUTPUT_SYNC=1"
    # GNU Make uses fork/exec, pipes, wait and signals. Do not claim
    # POSIX spawn, dlopen, Guile, or jobserver FIFO on this target.
    t.configure(src,out,["--build="+t.host_triplet(src),"--host="+t.TRIPLE,
                         "--prefix=/usr","--disable-nls","--without-guile",
                         "--disable-load"],env,inputs+[Path(__file__),src/"src/makeint.h"])
    t.native_make(out,env,"all")
    t.check_native(out/"make")
    print("Native GNU Make link validation passed; guest test required.")

def stage_make(build):
    t.stage_files(build,{"usr/bin/make":build/"toolchain/native-make/make"},
                  [(ROOT/"userspace/gnu/make-smoke.sh","usr/share/mirage/make-smoke.sh")])

def python_source(sources,build):
    pristine=t.source(sources,"Python-3.12.10")
    src=build/"toolchain/python-mirage-source"
    src.parent.mkdir(parents=True,exist_ok=True)
    marker="\t*)\n\t\t# for now, limit cross builds to known configurations"
    # Both the generated configure and its autoconf source contain exactly
    # two allowlists: platform identity, then target CPU.
    updates={}
    for name in ("configure","configure.ac"):
        original=(pristine/name).read_text()
        if original.count(marker)!=2:
            raise SystemExit("Unexpected CPython cross host allowlist: "+name)
        first="\tx86_64-*-elf)\n\t\tac_sys_system=Mirage\n\t\t;;\n"
        second="\tx86_64-*-elf)\n\t\t_host_cpu=$host_cpu\n\t\t;;\n"
        before,middle,after=original.split(marker)
        updates[name]=before+first+marker+middle+second+marker+after
    if not src.exists():
        shutil.copytree(pristine,src,symlinks=True)
    if src.is_symlink() or not (src/".mirage-source-sha256").is_file() or (
        src/".mirage-source-sha256").read_bytes()!=(pristine/".mirage-source-sha256").read_bytes():
        raise SystemExit("Unexpected private CPython source directory")
    for name,content in updates.items():
        dest=src/name
        if dest.is_symlink():raise SystemExit("Refusing symlinked CPython configure")
        if dest.read_text()!=content:dest.write_text(content)
    # Keep generated configure newer than configure.ac to avoid invoking
    # a mismatched build-host Autoconf during make.
    if (src/"configure").stat().st_mtime_ns<(src/"configure.ac").stat().st_mtime_ns:
        os.utime(src/"configure",None)
    return src

def python_probe(sources,build):
    src=python_source(sources,build)
    host=shutil.which(os.environ.get("MIRAGE_BUILD_PYTHON", "python3.12"))
    if not host:raise SystemExit("Install a build-host CPython 3.12 or set MIRAGE_BUILD_PYTHON")
    # CPython cross-build generators must use a matching build interpreter.
    version=subprocess.check_output([host,"-c","import sys; print('.'.join(map(str,sys.version_info[:2])))"],text=True).strip()
    if version!="3.12":raise SystemExit("MIRAGE_BUILD_PYTHON must be CPython 3.12")
    env=t.clean_env()
    inputs=t.native_cc(build,env)
    env["CXX"]="false"
    out=build/"toolchain/native-python"
    # Mirage has no /dev/ptmx or /dev/ptc and no shared object loader.
    # Use actual target limits, not optimistic link/run cache answers.
    env.update(ac_cv_file__dev_ptmx="no",ac_cv_file__dev_ptc="no",
               DYNLOADFILE="dynload_stub.o",MODULE_BUILDTYPE="static")
    t.configure(src,out,["--build="+t.host_triplet(src),"--host="+t.TRIPLE,
        "--prefix=/usr","--disable-shared","--without-ensurepip",
        "--disable-test-modules","--with-build-python="+host,
        "DYNLOADFILE=dynload_stub.o","MODULE_BUILDTYPE=static"],
        env,inputs+[Path(__file__),src/"configure.ac",Path(host)])
    print("CPython configure completed; no interpreter has been built or staged.")
    return src,out,env

def build_python(sources,build):
    src,out,env=python_probe(sources,build)
    # The explicit interpreter target avoids installing/running target
    # executables on Linux. Missing static module dependencies fail visibly.
    t.native_make(out,env,"python")
    t.check_native(out/"python")
    archive=out/"python312.zip"
    with zipfile.ZipFile(archive,"w",compression=zipfile.ZIP_STORED) as z:
        for p in sorted((src/"Lib").rglob("*.py")):
            rel=p.relative_to(src/"Lib")
            if any(part in ("test","tests","__pycache__","ensurepip","idlelib","tkinter","turtledemo") for part in rel.parts):
                continue
            if p.is_symlink() or not p.resolve().is_relative_to((src/"Lib").resolve()):
                raise SystemExit("Unsafe standard library source: "+str(p))
            z.write(p,rel.as_posix())
    # One archive avoids exhausting the v4 inode table, but the interpreter
    # and archive may exceed its disk capacity. Never alter the verified root.
    t.stage_files(build/"native-python-stage",{"usr/bin/python3":out/"python"},
        [(archive,"usr/lib/python312.zip"),
         (src/"Lib/os.py","usr/lib/python3.12/os.py"),
         (ROOT/"userspace/gnu/python-smoke.sh","usr/share/mirage/python-smoke.sh")])
    print("Experimental Python payload staged in",build/"native-python-stage/rootfs")


def main():
    p=argparse.ArgumentParser()
    p.add_argument("mode",choices=["make","stage-make","python","build-python"])
    p.add_argument("sources",type=Path)
    p.add_argument("build",type=Path)
    a=p.parse_args();sources=a.sources.resolve();build=a.build.resolve()
    if a.mode=="make":build_make(sources,build)
    elif a.mode=="stage-make":stage_make(build)
    elif a.mode=="python":python_probe(sources,build)
    else:build_python(sources,build)
if __name__=="__main__":main()
