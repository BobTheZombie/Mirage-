"""Experimental GNU toolchain bring-up; never execute Mirage ELF on the host."""
import argparse
import hashlib
import os
from pathlib import Path
import shlex
import shutil
import subprocess
import sys
from importlib.machinery import SourceFileLoader

ROOT = Path(__file__).resolve().parents[1]
validate = SourceFileLoader("mirage_toolchain_elf", str(ROOT / "tools/check-user-elf.py")).load_module().validate
TRIPLE = "x86_64-unknown-elf"
BINUTILS = "binutils-2.41"
GCC = "gcc-14.2.0"
VERSION = "14.2.0"
BINARIES = {
    "as": "gas/as-new", "ld": "ld/ld-new",
    "ar": "binutils/ar", "ranlib": "binutils/ranlib",
    "nm": "binutils/nm-new", "objcopy": "binutils/objcopy",
    "objdump": "binutils/objdump", "readelf": "binutils/readelf",
    "strip": "binutils/strip-new", "size": "binutils/size",
    "strings": "binutils/strings", "addr2line": "binutils/addr2line",
}
# Generic ELF target for now, not an upstream Mirage config.sub port.
BIN_FLAGS = ["--target="+TRIPLE, "--disable-nls", "--disable-werror",
             "--disable-shared", "--enable-static", "--disable-gold",
             "--disable-plugins", "--disable-gprofng", "--disable-libctf",
             "--without-zstd", "--without-debuginfod", "--disable-gdb",
             "--disable-sim", "--disable-readline"]
GCC_FLAGS = ["--target="+TRIPLE, "--enable-languages=c",
             "--disable-bootstrap", "--disable-multilib", "--disable-nls",
             "--disable-shared", "--disable-threads", "--disable-libssp",
             "--disable-libquadmath", "--disable-libgomp", "--disable-libatomic",
             "--disable-libsanitizer", "--disable-libstdcxx", "--disable-lto",
             "--disable-plugin", "--with-newlib"]

def run(args, **kw):
    print("+", shlex.join(map(str, args)), flush=True)
    subprocess.run(list(map(str, args)), check=True, **kw)

def clean_env():
    env = dict(os.environ, LC_ALL="C", CONFIG_SITE="/dev/null")
    for k in ("MAKEFLAGS", "MFLAGS", "GNUMAKEFLAGS", "MAKELEVEL", "MAKEOVERRIDES",
              "MAKEFILES", "CPATH", "C_INCLUDE_PATH", "CPLUS_INCLUDE_PATH",
              "LIBRARY_PATH", "PKG_CONFIG_PATH", "PKG_CONFIG_LIBDIR",
              "CFLAGS", "CPPFLAGS", "CXXFLAGS", "LDFLAGS", "LIBS"):
        env.pop(k, None)
    return env

def source(sources, name):
    p = sources / name
    if not (p / "configure").is_file() or not (p / ".mirage-source-sha256").is_file():
        raise SystemExit("Missing verified source: " + str(p))
    return p

def configure(src, out, args, env, inputs=()):
    # Reconfigure on SDK/options changes, without touching upstream source.
    h = hashlib.sha256(repr((str(src), args, sorted((k, env.get(k)) for k in
        ("CC", "CXX", "CFLAGS", "CXXFLAGS", "CC_FOR_BUILD", "CXX_FOR_BUILD", "PATH",
         "ac_cv_func_wait4", "ac_cv_func_wait3", "ac_cv_func_getrusage",
         *NATIVE_BUILD_TOOLS, *(v+"_FOR_BUILD" for v in NATIVE_BUILD_TOOLS))))).encode())
    for p in (Path(__file__), src/"configure", *inputs):
        h.update(str(p).encode())
        with p.open("rb") as f:
            for chunk in iter(lambda: f.read(1024*1024), b""):
                h.update(chunk)
    stamp = out / ".mirage-toolchain-config"
    fingerprint = h.hexdigest()
    if out.is_symlink():
        raise SystemExit("Refusing symlinked build directory")
    if out.exists() and (not stamp.is_file() or stamp.read_text().strip() != fingerprint):
        shutil.rmtree(out)
    out.mkdir(parents=True, exist_ok=True)
    if not (out/"Makefile").is_file():
        run([src/"configure", *args], cwd=out, env=env)
        stamp.write_text(fingerprint+"\n")

def make(out, env, *targets):
    jobs = int(os.environ.get("MIRAGE_TOOLCHAIN_JOBS", str(min(6, os.cpu_count() or 1))))
    if jobs < 1:
        raise SystemExit("MIRAGE_TOOLCHAIN_JOBS must be positive")
    run(["make", "-j"+str(jobs), *targets], cwd=out, env=env)

# Native Mirage tools are cross-built on an x86-64 ELF build machine.
# These programs manipulate target object files; they are never staged.
NATIVE_BUILD_TOOLS = ("AR", "RANLIB", "NM", "AS", "LD", "STRIP",
                      "OBJCOPY", "OBJDUMP", "READELF")

def select_native_build_tools(env):
    for var in NATIVE_BUILD_TOOLS:
        path = shutil.which(var.lower(), path=env.get("PATH"))
        if path is None:
            raise SystemExit("Missing build-host GNU tool: " + var.lower()
                             + " (install binutils on the build host)")
        # Absolute paths avoid configure inventing x86_64-unknown-elf-ar
        # before the new toolchain has been installed.
        env[var] = str(Path(path).absolute())
        env[var+"_FOR_BUILD"] = env[var]

def native_make(out, env, *targets):
    # GNU's recursive Makefiles can replace inherited environment values.
    # Command-line assignments propagate into libiberty, BFD, GAS and LD.
    make(out, env, *[var+"="+env[var] for var in NATIVE_BUILD_TOOLS], *targets)

def native_cc(build, env):
    select_native_build_tools(env)
    sdk = build/"sysroot/usr"
    cc = shlex.split(os.environ.get("CC", "gcc"))
    include = subprocess.check_output(cc+["-print-file-name=include"], text=True).strip()
    libgcc = subprocess.check_output(cc+["-m64", "-print-libgcc-file-name"], text=True).strip()
    flags = ["-U__linux__", "-U__linux", "-Ulinux", "-U__gnu_linux__", "-D__MIRAGE__=1",
             "-m64", "-msse2", "-mno-avx", "-mno-red-zone", "-ffreestanding",
             "-fno-builtin", "-fno-pie", "-fno-stack-protector",
             "-fno-asynchronous-unwind-tables", "-nostdinc",
             "-isystem", str(sdk/"include"), "-idirafter", include]
    link = ["-nostdlib", "-static", "-no-pie", "-Wl,--build-id=none",
            "-Wl,-T,"+str(ROOT/"linker/x86_64-user.ld"), str(sdk/"lib/crt0.o")]
    libs = ["-Wl,--start-group", str(sdk/"lib/libc.a"), libgcc, "-Wl,--end-group"]
    wrapper = build/"toolchain/mirage-cc"
    wrapper.parent.mkdir(parents=True, exist_ok=True)
    wrapper.write_text("#!/bin/sh\nset -eu\nfor arg in \"$@\"; do\n"
        "case \"$arg\" in -c|-S|-E|-M|-MM|-fsyntax-only|--version|-dump*|-print*) exec "
        +shlex.join(cc+flags)+" \"$@\";; esac\ndone\nexec "
        +shlex.join(cc+flags+link)+" \"$@\" "+shlex.join(libs)+"\n")
    wrapper.chmod(0o755)
    # Native wait4 links but rejects non-NULL rusage with ENOSYS. GNU
    # libiberty's HAVE_WAIT4 branch requires real resource accounting;
    # select its ordinary waitpid backend instead. Do not advertise
    # unsupported wait3/getrusage or override build-host bootstrap probes.
    env.update(ac_cv_func_wait4="no", ac_cv_func_wait3="no",
               ac_cv_func_getrusage="no")
    env.update(CC=str(wrapper), CC_FOR_BUILD=shlex.join(cc),
               CXX_FOR_BUILD=os.environ.get("CXX_FOR_BUILD", "g++"),
               CFLAGS="-O2", PKG_CONFIG_LIBDIR=str(sdk/"lib/pkgconfig"))
    return [sdk/"lib/libc.a", sdk/"lib/crt0.o", ROOT/"linker/x86_64-user.ld",
            Path(libgcc), *sorted(p for p in (sdk/"include").rglob("*") if p.is_file())]

def check_native(path):
    if not path.is_file():
        raise SystemExit("Missing toolchain executable: "+str(path))
    validate(path.read_bytes())
    if subprocess.check_output(["nm", "-u", str(path)], text=True).strip():
        raise SystemExit("Unresolved symbols: "+str(path))
    symbols = subprocess.check_output(["nm", "--defined-only", str(path)], text=True)
    if not any(line.split()[-1:] == ["__mirage_tls_startup"] for line in symbols.splitlines()):
        raise SystemExit("Executable lacks Mirage CRT/libc identity: "+str(path))

def stage_files(build, files, data=()):
    # Validate every executable before changing the root filesystem.
    for src in files.values():
        check_native(src)
    for src, _ in data:
        if not src.is_file():
            raise SystemExit("Missing SDK file: "+str(src))
    for name, src in files.items():
        dest = build/"rootfs"/name
        dest.parent.mkdir(parents=True, exist_ok=True)
        temp = dest.with_name(dest.name+".mirage-new")
        temp.unlink(missing_ok=True)
        # Keep native CRT identity checking on the unstripped build outputs.
        run(["strip", "--strip-debug", "-o", temp, src])
        validate(temp.read_bytes())
        temp.chmod(0o755)
        temp.replace(dest)
    for src, name in data:
        dest = build/"rootfs"/name
        dest.parent.mkdir(parents=True, exist_ok=True)
        dest.unlink(missing_ok=True)
        shutil.copyfile(src, dest)
        dest.chmod(0o644)
    print("Staged native toolchain:", ", ".join(files), flush=True)

def host_triplet(src):
    return subprocess.check_output(["sh", str(src/"config.guess")], text=True).strip()

def binutils(sources, build, stage):
    src = source(sources, BINUTILS)
    env = clean_env()
    inputs = native_cc(build, env)
    env["CXX"] = "false"  # C-only BFD/GAS/ld; do not link host C++.
    out = build/"toolchain/native-binutils"
    configure(src, out, ["--build="+host_triplet(src), "--host="+TRIPLE,
                         "--prefix=/usr", *BIN_FLAGS], env, inputs)
    native_make(out, env, "all-binutils", "all-gas", "all-ld")
    files = {"usr/bin/"+name:out/rel for name, rel in BINARIES.items()}
    if stage:
        stage_files(build, files)
    else:
        for p in files.values():
            check_native(p)

def bootstrap(sources, build):
    # These programs run on the Linux build machine, NEVER in the guest.
    env = clean_env()
    prefix = build/"toolchain/cross"
    src = source(sources, BINUTILS)
    out = build/"toolchain/cross-binutils"
    configure(src, out, ["--prefix="+str(prefix), *BIN_FLAGS], env)
    make(out, env, "all-binutils", "all-gas", "all-ld")
    make(out, env, "install-binutils", "install-gas", "install-ld")
    env["PATH"] = str(prefix/"bin")+os.pathsep+env["PATH"]
    src = source(sources, GCC)
    out = build/"toolchain/cross-gcc"
    # Build both front ends on the host to bootstrap a future native C++
    # runtime, but only libgcc here (not a claimed working libstdc++ port).
    cross_flags = ["--enable-languages=c,c++" if flag == "--enable-languages=c" else flag
                   for flag in GCC_FLAGS]
    configure(src, out, ["--prefix="+str(prefix), "--without-headers",
                         "--with-sysroot="+str(build/"sysroot"), *cross_flags], env)
    make(out, env, "all-gcc", "all-target-libgcc")
    make(out, env, "install-gcc", "install-target-libgcc")
    print("Build-host cross compiler:", prefix/"bin"/(TRIPLE+"-gcc"))

def native_gcc(sources, build, stage):
    # Modern GCC itself requires a real Mirage C++ runtime, even for C only.
    # Do not silently substitute the Linux host compiler/runtime.
    cxx = os.environ.get("MIRAGE_GCC_CXX")
    deps_value = os.environ.get("MIRAGE_GCC_DEPS")
    if not cxx or not deps_value:
        raise SystemExit("Native GCC needs MIRAGE_GCC_CXX (Mirage-targeting C++ compiler wrapper) "
                         "and MIRAGE_GCC_DEPS (native static GMP, MPFR, MPC prefix). "
                         "Build-host cross GCC is a separate target.")
    deps = Path(deps_value).resolve()
    libs = [deps/"lib"/("lib"+name+".a") for name in ("gmp", "mpfr", "mpc")]
    headers = [deps/"include"/name for name in ("gmp.h", "mpfr.h", "mpc.h")]
    for p in libs+headers:
        if not p.is_file():
            raise SystemExit("Missing native GCC prerequisite: "+str(p))
    src = source(sources, GCC)
    env = clean_env()
    inputs = native_cc(build, env)
    env.update(CXX=cxx, CXXFLAGS="-O2")
    prefix = build/"toolchain/cross"
    cross = prefix/"bin"/(TRIPLE+"-gcc")
    if not cross.is_file():
        raise SystemExit("Run make gnu-cross-toolchain first")
    env["PATH"] = str(prefix/"bin")+os.pathsep+env["PATH"]
    probe = build/"toolchain/cxx-probe.cc"
    elf = build/"toolchain/cxx-probe"
    probe.write_text('#include <string>\nint main(int argc,char **argv){std::string s(argv[0]); return s.size()==(unsigned)argc;}\n')
    run([*shlex.split(cxx), "-O2", probe, "-o", elf], env=env)
    check_native(elf)
    out = build/"toolchain/native-gcc"
    configure(src, out, ["--build="+host_triplet(src), "--host="+TRIPLE,
                         "--prefix=/usr", "--libexecdir=/usr/libexec",
                         "--with-local-prefix=/usr", "--with-build-time-tools="+str(prefix/TRIPLE/"bin"),
                         "--with-gmp="+str(deps), "--with-mpfr="+str(deps),
                         "--with-mpc="+str(deps), *GCC_FLAGS], env, inputs+libs+headers)
    native_make(out, env, "all-gcc")
    internal = "usr/libexec/gcc/"+TRIPLE+"/"+VERSION+"/"
    files = {"usr/bin/gcc":out/"gcc/xgcc", internal+"cc1":out/"gcc/cc1",
             internal+"collect2":out/"gcc/collect2"}
    if not stage:
        for p in files.values():
            check_native(p)
        return
    # The build-host cross compiler supplies target libgcc and GCC-owned
    # headers. The guest uses only the native compiler executables.
    runtime = Path(subprocess.check_output([str(cross), "-print-libgcc-file-name"], text=True).strip())
    include = Path(subprocess.check_output([str(cross), "-print-file-name=include"], text=True).strip())
    sdk = build/"sysroot/usr"
    gcc_lib = "usr/lib/gcc/"+TRIPLE+"/"+VERSION+"/"
    data = [(runtime, gcc_lib+"libgcc.a"),
            (sdk/"lib/libc.a", "usr/lib/mirage/libc.a"),
            (sdk/"lib/crt0.o", "usr/lib/mirage/crt0.o"),
            (ROOT/"linker/x86_64-user.ld", "usr/lib/mirage/x86_64-user.ld")]
    data += [(p, "usr/include/"+str(p.relative_to(sdk/"include")))
             for p in (sdk/"include").rglob("*") if p.is_file()]
    data += [(p, gcc_lib+"include/"+str(p.relative_to(include)))
             for p in include.rglob("*") if p.is_file()]
    stage_files(build, files, data)

def main():
    p = argparse.ArgumentParser()
    p.add_argument("mode", choices=("binutils", "bootstrap", "gcc"))
    p.add_argument("sources", type=Path)
    p.add_argument("build", type=Path)
    p.add_argument("--stage", action="store_true")
    a = p.parse_args()
    sources, build = a.sources.resolve(), a.build.resolve()
    if a.mode == "bootstrap":
        if a.stage:
            p.error("host bootstrap must not be staged")
        bootstrap(sources, build)
    else:
        (binutils if a.mode == "binutils" else native_gcc)(sources, build, a.stage)

if __name__ == "__main__":
    main()
