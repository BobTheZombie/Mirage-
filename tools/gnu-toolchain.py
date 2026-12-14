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
MATH_SOURCES = (("gmp","gmp-6.2.1"), ("mpfr","mpfr-4.1.0"), ("mpc","mpc-1.2.1"))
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
             "--disable-plugin", "--disable-default-pie", "--disable-default-ssp",
             "--enable-initfini-array", "--with-newlib"]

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
        ("CC", "CXX", "CFLAGS", "CXXFLAGS", "CPPFLAGS", "LDFLAGS", "LIBS",
         "CFLAGS_FOR_TARGET", "CXXFLAGS_FOR_TARGET", "LDFLAGS_FOR_TARGET",
         "CC_FOR_BUILD", "CXX_FOR_BUILD", "PATH", "ac_cv_c_bigendian",
         *NATIVE_BUILD_TOOLS, *(v+"_FOR_BUILD" for v in NATIVE_BUILD_TOOLS))))).encode())
    for p in (Path(__file__), src/"configure", src/".mirage-source-sha256", *inputs):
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
    for rel in ("config.guess","build-aux/config.guess","config/config.guess"):
        guess=src/rel
        if guess.is_file():
            return subprocess.check_output(["sh",str(guess)],text=True).strip()
    raise SystemExit("No config.guess in "+str(src))

def binutils(sources, build, stage):
    src = source(sources, BINUTILS)
    # The June 2023 libiberty sync imported the same missing fallback
    # as GCC. Apply the guarded source fix before building native tools.
    run([sys.executable, ROOT/"tools/patch-gcc-lrealpath.py", src])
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

def sync_runtime_headers(sdk_include, prefix):
    """Refresh GCC's private target header copies, preserving compiler files."""
    for name in ("include", "sys-include"):
        target = prefix/TRIPLE/name
        for source_header in sorted(sdk_include.rglob("*")):
            if not source_header.is_file():
                continue
            dest = target/source_header.relative_to(sdk_include)
            if dest.resolve() == source_header.resolve():
                continue
            if dest.is_file() and dest.read_bytes() == source_header.read_bytes():
                continue
            dest.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(source_header, dest)
    print("Refreshed GCC target SDK header copies:", prefix/TRIPLE, flush=True)

def check_runtime_headers(out, prefix, sdk_include, env):
    # Match the target header search order used by libstdc++'s build.
    # The trace shows the actual selected files, including include-fixed.
    probe = out/"mirage-runtime-header-probe.cc"
    probe.write_text(
        "#include <math.h>\n#include <ctype.h>\n#include <time.h>\n"
        "#include <stdio.h>\n"
        "double (*math_probe[])(double) = {acos, asin, atan, cos, cosh, exp, "
        "log, log10, sin, sinh, tan, tanh};\n"
        "double (*binary_probe[])(double,double) = {atan2,pow};\n"
        "double (*time_probe)(time_t,time_t) = difftime;\n"
        "int masks[] = {_U,_L,_N,_S,_P,_C,_X,_B};\n"
        "const char *table_probe = _ctype_;\n"
        "FILE *stream_probe = 0;\n")
    gcc = out/"gcc"
    run([gcc/"xgcc", "-B"+str(gcc)+"/",
         "-B"+str(prefix/TRIPLE/"bin")+"/",
         "-isystem", prefix/TRIPLE/"include",
         "-isystem", prefix/TRIPLE/"sys-include",
         "-isystem", sdk_include, "-D__MIRAGE__=1", "-std=gnu++98",
         "-x", "c++", "-fsyntax-only", "-H", probe], env=env)
    print("Mirage C++ SDK header preflight PASS", flush=True)

def bootstrap(sources, build, runtime=False):
    # These programs run on the Linux build machine, NEVER in the guest.
    env = clean_env()
    prefix = build/"toolchain"/("cross-runtime" if runtime else "cross")
    src = source(sources, BINUTILS)
    out = build/"toolchain"/("cross-runtime-binutils" if runtime else "cross-binutils")
    configure(src, out, ["--prefix="+str(prefix), *BIN_FLAGS], env)
    make(out, env, "all-binutils", "all-gas", "all-ld")
    make(out, env, "install-binutils", "install-gas", "install-ld")
    env["PATH"] = str(prefix/"bin")+os.pathsep+env["PATH"]
    src = source(sources, GCC)
    out = build/"toolchain"/("cross-runtime-gcc" if runtime else "cross-gcc")
    # Build both front ends on the host to bootstrap a future native C++
    # runtime, but only libgcc here (not a claimed working libstdc++ port).
    cross_flags = ["--enable-languages=c,c++" if flag == "--enable-languages=c" else flag
                   for flag in GCC_FLAGS]
    sdk=build/"sysroot/usr"
    args=["--prefix="+str(prefix), "--with-sysroot="+str(build/"sysroot"),
          "--without-isl"]
    inputs=[]
    if runtime:
        cross_flags=[flag for flag in cross_flags if flag!="--disable-libstdcxx"]
        args += ["--with-headers="+str(sdk/"include"),
                 "--enable-libstdcxx", "--enable-hosted-libstdcxx",
                 "--with-native-system-header-dir=/usr/include",
                 "--disable-libstdcxx-pch", "--disable-libstdcxx-verbose",
                 "--disable-libstdcxx-filesystem-ts", "--disable-libstdcxx-backtrace",
                 "--enable-clocale=generic", "--enable-cstdio=stdio"]
        target_flags=shlex.join(["-O2","-mno-red-zone","-mno-avx","-fno-pie",
                                "-D__MIRAGE__=1","-isystem",str(sdk/"include")])
        env.update(CFLAGS_FOR_TARGET=target_flags,CXXFLAGS_FOR_TARGET=target_flags)
        inputs=[sdk/"lib/libc.a",sdk/"lib/crt0.o",
                *sorted(p for p in (sdk/"include").rglob("*") if p.is_file())]
        # Target configure probes must use Mirage libc, not a Linux sysroot.
        # Generic ELF/newlib compatibility is a configure hypothesis, not
        # a claim that the full hosted libstdc++ port already works.
        target_lib=prefix/TRIPLE/"lib"
        target_lib.mkdir(parents=True,exist_ok=True)
        shutil.copyfile(sdk/"lib/libc.a",target_lib/"libc.a")
        shutil.copyfile(sdk/"lib/crt0.o",target_lib/"crt0.o")
        shutil.copyfile(sdk/"lib/libc.a",target_lib/"libm.a")
        # The generic ELF driver can request -lgloss; never provide a fake
        # archive. Any such reference is a real porting blocker.
        env["LDFLAGS_FOR_TARGET"]=shlex.join(["-static","-no-pie",
            "-Wl,-T,"+str(ROOT/"linker/x86_64-user.ld"),
            "-L"+str(target_lib)])
    else:
        args += ["--without-headers"]
    if runtime:
        # The configured SDK and the source tree must agree before the
        # expensive cross build; a stale local checkout needs a git pull.
        for name in ("math.h", "ctype.h", "time.h", "stdio.h"):
            original=ROOT/"userspace/libmirage/include"/name
            installed=sdk/"include"/name
            if not installed.is_file() or original.read_bytes()!=installed.read_bytes():
                raise SystemExit("Stale installed SDK header: "+str(installed)+
                                 "; run make gnu-sysroot-check")
        sync_runtime_headers(sdk/"include",prefix)
    configure(src, out, [*args,*cross_flags], env, inputs)
    make(out, env, "all-gcc", "all-target-libgcc")
    make(out, env, "install-gcc", "install-target-libgcc")
    if runtime:
        # GCC configure/install may retain or recreate private header trees.
        sync_runtime_headers(sdk/"include",prefix)
        check_runtime_headers(out,prefix,sdk/"include",env)
        make(out, env, "all-target-libstdc++-v3")
        make(out, env, "install-target-libstdc++-v3")
    print("Build-host cross compiler:", prefix/"bin"/(TRIPLE+"-gcc"))

def install_cxx_wrapper(build):
    """Use the cross compiler's own target libstdc++, never Linux libstdc++."""
    prefix=build/"toolchain/cross-runtime"
    cxx=prefix/"bin"/(TRIPLE+"-g++")
    sdk=build/"sysroot/usr"
    env=clean_env()
    args=[str(cxx),"-mno-red-zone","-mno-avx","-fno-pie","-fno-stack-protector",
          "-D__MIRAGE__=1","-isystem",str(sdk/"include")]
    def runtime_file(name):
        p=Path(subprocess.check_output([str(cxx),"-print-file-name="+name],text=True).strip())
        if not p.is_file() or not p.resolve().is_relative_to(prefix.resolve()):
            raise SystemExit("Missing target C++ runtime component: "+name)
        return p
    libstd=runtime_file("libstdc++.a")
    libgcc=runtime_file("libgcc.a")
    crtbegin=runtime_file("crtbegin.o")
    crtend=runtime_file("crtend.o")
    libs=[str(libstd),str(sdk/"lib/libc.a"),str(libgcc)]
    eh=Path(subprocess.check_output([str(cxx),"-print-file-name=libgcc_eh.a"],text=True).strip())
    if eh.is_file() and eh.resolve().is_relative_to(prefix.resolve()):
        libs.append(str(eh))
    wrapper=build/"toolchain/mirage-cxx"
    link=["-nostdlib","-static","-no-pie","-Wl,--build-id=none",
          "-Wl,-T,"+str(ROOT/"linker/x86_64-cxx.ld"),
          str(sdk/"lib/crt0-cxx.o"),str(crtbegin)]
    wrapper.write_text("#!/bin/sh\nset -eu\nfor arg in \"$@\"; do\n"
        "case \"$arg\" in -c|-S|-E|-M|-MM|-fsyntax-only|--version|-dump*|-print*) exec "
        +shlex.join(args)+" \"$@\";; esac\ndone\nexec "
        +shlex.join(args+link)+" \"$@\" "
        +shlex.join(["-Wl,--start-group",*libs,"-Wl,--end-group",str(crtend)])+"\n")
    wrapper.chmod(0o755)
    probe=build/"toolchain/cxx-runtime-probe.cc"
    probe.write_text('#include <string>\n#include <vector>\n#include <stdio.h>\n'
                     'static std::string value("Mirage");\n'
                     'int main(){std::vector<int> v(3,7);'
                     'if(value!="Mirage"||v[2]!=7)return 1;puts(value.c_str());return 0;}\n')
    run([wrapper,"-O2",probe,"-o",probe.with_suffix("")],env=env)
    check_native(probe.with_suffix(""))
    # No guest execution here. The ELF and link probe are required to
    # pass before allowing GCC itself to be built with this wrapper.

def native_math(sources, build):
    """Cross-build actual static target libraries; no host library substitution."""
    deps=build/"toolchain/native-deps"
    env=clean_env()
    inputs=native_cc(build,env)
    env["CXX"]="false"
    for name, release in MATH_SOURCES:
        src=source(sources,release)
        out=build/"toolchain"/("native-"+name)
        args=["--build="+host_triplet(src), "--host="+TRIPLE,
              "--prefix="+str(deps),"--disable-shared","--enable-static"]
        previous=[]
        if name=="gmp":
            args += ["--disable-assembly","--disable-cxx","ABI=64"]
        else:
            args += ["--with-gmp="+str(deps)]
            previous += [deps/"include/gmp.h",deps/"lib/libgmp.a"]
            if name=="mpfr":
                args += ["--disable-thread-safe"]
            else:
                args += ["--with-mpfr="+str(deps)]
                previous += [deps/"include/mpfr.h",deps/"lib/libmpfr.a"]
        configure(src,out,args,env,inputs+previous)
        native_make(out,env,"all")
        native_make(out,env,"install")
        if not (deps/"lib"/("lib"+name+".a")).is_file():
            raise SystemExit("Native prerequisite did not install: "+name)
    # The actual link is the acceptance gate; an archive's ELF machine
    # alone cannot distinguish Linux objects from Mirage objects.
    probe=build/"toolchain/math-probe.c"
    probe.write_text('#include <gmp.h>\n#include <mpfr.h>\n#include <mpc.h>\n'
                     'int main(void){mpz_t z;mpfr_t f;mpc_t c;mpz_init(z);'
                     'mpfr_init2(f,64);mpc_init2(c,64);mpc_clear(c);'
                     'mpfr_clear(f);mpz_clear(z);return 0;}\n')
    elf=probe.with_suffix("")
    run([env["CC"],"-I"+str(deps/"include"),probe,
         "-L"+str(deps/"lib"),"-lmpc","-lmpfr","-lgmp","-o",elf],env=env)
    check_native(elf)
    print("Native arithmetic prerequisite link probe passed (not guest execution)")

def verify_native_byte_order(build, env):
    # Autoconf's cross-endian probe cannot execute Mirage binaries.
    # Independently establish the ABI with compiler macros and object
    # metadata, for both native GCC host compilers, before seeding cache.
    for lang, compiler in (("c",env["CC"]), ("cc",env["CXX"])):
        src=build/"toolchain"/("native-endian-probe."+lang)
        obj=src.with_suffix("."+lang+".o")
        src.write_text("#if !defined(__x86_64__) || !defined(__BYTE_ORDER__) || "
                       "!defined(__ORDER_LITTLE_ENDIAN__) || "
                       "__BYTE_ORDER__ != __ORDER_LITTLE_ENDIAN__\n"
                       "#error Mirage requires little-endian x86-64\n"
                       "#endif\nint mirage_endian_probe = 1;\n")
        run([*shlex.split(compiler),"-c",src,"-o",obj],env=env)
        with obj.open("rb") as f:
            header=f.read(20)
        if (len(header)!=20 or header[:6]!=b"\x7fELF\x02\x01"
                or int.from_bytes(header[18:20],"little")!=62):
            raise SystemExit("Unexpected native x86-64 little-endian object: "+str(obj))
    env["ac_cv_c_bigendian"]="no"
    print("Native GCC host byte order verified: x86-64 little-endian",flush=True)

def native_gcc(sources, build, stage, cxx_frontend=False):
    # Modern GCC itself requires a real Mirage C++ runtime, even for C only.
    # Do not silently substitute the Linux host compiler/runtime.
    cxx = os.environ.get("MIRAGE_GCC_CXX")
    if cxx_frontend and cxx:
        raise SystemExit("Native C++ staging requires the internal cross-runtime SDK")
    deps_value = os.environ.get("MIRAGE_GCC_DEPS",str(build/"toolchain/native-deps"))
    if not cxx:
        cxx=str(build/"toolchain/mirage-cxx")
    if not shutil.which(shlex.split(cxx)[0]):
        raise SystemExit("Run make gnu-cxx-runtime first (or supply MIRAGE_GCC_CXX)")
    deps = Path(deps_value).resolve()
    libs = [deps/"lib"/("lib"+name+".a") for name in ("gmp", "mpfr", "mpc")]
    headers = [deps/"include"/name for name in ("gmp.h", "mpfr.h", "mpc.h")]
    for p in libs+headers:
        if not p.is_file():
            raise SystemExit("Missing native GCC prerequisite: "+str(p))
    src = source(sources, GCC)
    # GCC 14.2.0 libiberty lost its fallback return in a 2023 Windows
    # canonicalization change. Restore it before compiling native tools.
    run([sys.executable, ROOT/"tools/patch-gcc-lrealpath.py", src])
    env = clean_env()
    inputs = native_cc(build, env)
    inputs += [ROOT/"linker/x86_64-cxx.ld",build/"sysroot/usr/lib/crt0-cxx.o"]
    if not os.environ.get("MIRAGE_GCC_CXX"):
        runtime_cxx=build/"toolchain/cross-runtime/bin"/(TRIPLE+"-g++")
        for name in ("libstdc++.a","libgcc.a","crtbegin.o","crtend.o"):
            inputs.append(Path(subprocess.check_output([str(runtime_cxx),"-print-file-name="+name],text=True).strip()))
        inputs.append(Path(cxx))
    env.update(CXX=cxx, CXXFLAGS="-O2 -fno-exceptions -fno-rtti")
    prefix = build/"toolchain"/("cross-runtime" if not os.environ.get("MIRAGE_GCC_CXX") else "cross")
    cross = prefix/"bin"/(TRIPLE+"-gcc")
    if not cross.is_file():
        raise SystemExit("Run make gnu-cross-toolchain first")
    env["PATH"] = str(prefix/"bin")+os.pathsep+env["PATH"]
    if not os.environ.get("MIRAGE_GCC_CXX"):
        sdk_include=build/"sysroot/usr/include"
        sync_runtime_headers(sdk_include,prefix)
    probe = build/"toolchain/cxx-probe.cc"
    elf = build/"toolchain/cxx-probe"
    probe.write_text('#include <string>\n#include <stdlib.h>\n'
                     'int main(int argc,char **argv){std::string s(argv[0]);'
                     'static char entry[]="MIRAGE_GCC_PROBE=1";'
                     'if(putenv(entry))return 2;return s.size()==(unsigned)argc;}\n')
    run([*shlex.split(cxx), "-O2", probe, "-o", elf], env=env)
    check_native(elf)
    verify_native_byte_order(build,env)
    out = build/"toolchain"/("native-gcc-cxx" if cxx_frontend else "native-gcc")
    native_flags = ["--enable-languages=c,c++" if cxx_frontend and f=="--enable-languages=c" else f
                    for f in GCC_FLAGS]
    configure(src, out, ["--build="+host_triplet(src), "--host="+TRIPLE,
                         "--prefix=/usr", "--libexecdir=/usr/libexec",
                         "--without-isl", "--with-as=/usr/bin/as", "--with-ld=/usr/bin/ld",
                         "--with-local-prefix=/usr", "--with-build-time-tools="+str(prefix/TRIPLE/"bin"),
                         "--with-gmp="+str(deps), "--with-mpfr="+str(deps),
                         "--with-mpc="+str(deps), *native_flags], env, inputs+libs+headers)
    native_make(out, env, "all-gcc")
    stage_native_gcc(build,out,prefix,stage,cxx_frontend)

def stage_native_gcc(build,out,prefix,stage,cxx_frontend=False):
    # Staging is independent of configure/build. For an already completed
    # build, validate the existing target ELFs without resetting its tree.
    cross=prefix/"bin"/(TRIPLE+"-gcc")
    internal = "usr/libexec/gcc/"+TRIPLE+"/"+VERSION+"/"
    files = {"usr/bin/gcc":out/"gcc/xgcc", internal+"cc1":out/"gcc/cc1",
             internal+"collect2":out/"gcc/collect2"}
    if cxx_frontend:
        files.update({"usr/bin/g++":out/"gcc/xg++",internal+"cc1plus":out/"gcc/cc1plus"})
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
    # Avoid importing hundreds of vector intrinsic headers into the
    # bounded QFS v4 inode table. Standard C headers come from libmirage.
    for name in ("float.h","stdatomic.h","iso646.h"):
        data.append((include/name,gcc_lib+"include/"+name))
    specs=ROOT/"userspace/gnu/mirage-gcc.specs"
    data.append((specs,gcc_lib+"specs"))
    data.append((ROOT/"userspace/gnu/gcc-smoke.sh","usr/share/mirage/gcc-smoke.sh"))
    if cxx_frontend:
        cxx=prefix/"bin"/(TRIPLE+"-g++")
        def runtime_file(name):
            p=Path(subprocess.check_output([str(cxx),"-print-file-name="+name],text=True).strip())
            if not p.is_file() or not p.resolve().is_relative_to(prefix.resolve()):
                raise SystemExit("Missing target C++ runtime component: "+name)
            return p
        libstd=runtime_file("libstdc++.a")
        for name in ("crtbegin.o","crtend.o"):
            data.append((runtime_file(name),"usr/lib/mirage/"+name))
        # Static bare-metal GCC may incorporate unwinding into libgcc.a
        # instead of installing a separate libgcc_eh.a. Match the actual
        # cross-runtime wrapper; never invent an empty archive.
        eh=Path(subprocess.check_output([str(cxx),"-print-file-name=libgcc_eh.a"],text=True).strip())
        have_eh=eh.is_file() and eh.resolve().is_relative_to(prefix.resolve())
        if eh.is_file() and not have_eh:
            raise SystemExit("Non-target libgcc_eh.a: "+str(eh))
        template=(ROOT/"userspace/gnu/mirage-cxx.specs").read_text()
        token="@MIRAGE_LIBGCC_EH@"
        if template.count(token)!=1:
            raise SystemExit("Unexpected native C++ specs template")
        cxx_specs=out/"mirage-cxx-stage.specs"
        cxx_specs.write_text(template.replace(token," /usr/lib/mirage/libgcc_eh.a" if have_eh else ""))
        if have_eh:
            data.append((eh,"usr/lib/mirage/libgcc_eh.a"))
        print("Separate libgcc_eh.a:", "present" if have_eh else "not provided by target",flush=True)
        data += [(libstd,"usr/lib/mirage/libstdc++.a"),
                 (sdk/"lib/libc.a","usr/lib/mirage/libm.a"),
                 (sdk/"lib/crt0-cxx.o","usr/lib/mirage/crt0-cxx.o"),
                 (ROOT/"linker/x86_64-cxx.ld","usr/lib/mirage/x86_64-cxx.ld"),
                 (cxx_specs,"usr/lib/mirage/cxx.specs"),
                 (ROOT/"userspace/gnu/cxx-smoke.sh","usr/share/mirage/cxx-smoke.sh")]
        candidates=[prefix/TRIPLE/"include/c++"/VERSION,prefix/"include/c++"/VERSION]
        cpp=next((p for p in candidates if (p/"vector").is_file()),None)
        if cpp is None:
            raise SystemExit("Missing target libstdc++ header tree")
        for p in sorted(cpp.rglob("*")):
            if p.is_file():
                if not p.resolve().is_relative_to(prefix.resolve()):
                    raise SystemExit("C++ header escapes target SDK: "+str(p))
                data.append((p,"usr/include/c++/"+VERSION+"/"+str(p.relative_to(cpp))))
        # The v4 root has only 256 records and cannot hold this complete SDK.
        # Do not touch the known-good C root or claim boot readiness.
        stage_files(build/"native-cxx-stage",files,data)
        if not have_eh:
            (build/"native-cxx-stage/rootfs/usr/lib/mirage/libgcc_eh.a").unlink(missing_ok=True)
        print("C++ payload staged separately in",build/"native-cxx-stage/rootfs")
    else:
        stage_files(build, files, data)

def main():
    p = argparse.ArgumentParser()
    p.add_argument("mode", choices=("binutils", "bootstrap", "math", "runtime", "gcc", "gcc-cxx", "stage-gcc-cxx"))
    p.add_argument("sources", type=Path)
    p.add_argument("build", type=Path)
    p.add_argument("--stage", action="store_true")
    a = p.parse_args()
    sources, build = a.sources.resolve(), a.build.resolve()
    if a.mode in ("bootstrap","math","runtime"):
        if a.stage:
            p.error("build-host tools and prerequisite archives must not be staged")
        if a.mode=="math":
            native_math(sources,build)
        else:
            bootstrap(sources,build,runtime=a.mode=="runtime")
            if a.mode=="runtime":
                install_cxx_wrapper(build)
    elif a.mode=="stage-gcc-cxx":
        if not a.stage:
            p.error("stage-gcc-cxx requires --stage")
        # Caller must supply an existing, successfully compiled C++ build
        # and the corresponding cross-runtime SDK. No configure or make.
        stage_native_gcc(build,build/"toolchain/native-gcc-cxx",
                         build/"toolchain/cross-runtime",True,cxx_frontend=True)
    elif a.mode=="gcc-cxx":
        native_gcc(sources,build,a.stage,cxx_frontend=True)
    else:
        (binutils if a.mode == "binutils" else native_gcc)(sources, build, a.stage)

if __name__ == "__main__":
    main()
