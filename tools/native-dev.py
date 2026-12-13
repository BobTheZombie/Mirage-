"""Opt-in native development ports. Never execute target ELF on Linux."""
import argparse
from importlib.machinery import SourceFileLoader
from pathlib import Path
import os
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
t = SourceFileLoader("mirage_native_toolchain", str(ROOT/"tools/gnu-toolchain.py")).load_module()

def build_make(sources, build):
    src=t.source(sources,"make-4.4.1")
    env=t.clean_env()
    inputs=t.native_cc(build,env)
    out=build/"toolchain/native-make"
    env["CXX"]="false"
    # GNU Make uses fork/exec, pipes, wait and signals. Do not claim
    # POSIX spawn, dlopen, Guile, or jobserver FIFO on this target.
    t.configure(src,out,["--build="+t.host_triplet(src),"--host="+t.TRIPLE,
                         "--prefix=/usr","--disable-nls","--without-guile",
                         "--disable-load"],env,inputs+[Path(__file__)])
    t.native_make(out,env,"all")
    t.check_native(out/"make")
    print("Native GNU Make link validation passed; guest test required.")

def stage_make(build):
    t.stage_files(build,{"usr/bin/make":build/"toolchain/native-make/make"},
                  [(ROOT/"userspace/gnu/make-smoke.sh","usr/share/mirage/make-smoke.sh")])

def python_probe(sources,build):
    src=t.source(sources,"Python-3.12.10")
    host=os.environ.get("MIRAGE_BUILD_PYTHON", "python3.12")
    # CPython cross-build generators must use a matching build interpreter.
    version=subprocess.check_output([host,"-c","import sys; print('.'.join(map(str,sys.version_info[:2])))"],text=True).strip()
    if version!="3.12":raise SystemExit("MIRAGE_BUILD_PYTHON must be CPython 3.12")
    env=t.clean_env()
    inputs=t.native_cc(build,env)
    env["CXX"]="false"
    out=build/"toolchain/native-python"
    # An unsupported host triplet or missing ABI is an actual port blocker.
    # Never impersonate Linux or seed unverified configure answers.
    t.configure(src,out,["--build="+t.host_triplet(src),"--host="+t.TRIPLE,
        "--prefix=/usr","--disable-shared","--without-ensurepip",
        "--disable-test-modules","--with-build-python="+host],
        env,inputs+[Path(__file__)])
    print("CPython configure completed; no interpreter has been built or staged.")

def main():
    p=argparse.ArgumentParser()
    p.add_argument("mode",choices=["make","stage-make","python"])
    p.add_argument("sources",type=Path)
    p.add_argument("build",type=Path)
    a=p.parse_args();sources=a.sources.resolve();build=a.build.resolve()
    if a.mode=="make":build_make(sources,build)
    elif a.mode=="stage-make":stage_make(build)
    else:python_probe(sources,build)
if __name__=="__main__":main()
