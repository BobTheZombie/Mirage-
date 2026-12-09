"""Configure upstream source trees against the Mirage SDK; fail visibly at missing ABI."""
import os
import pathlib
import shlex
import subprocess
import sys
package, sources, build = sys.argv[1:]
sources, build = pathlib.Path(sources).resolve(), pathlib.Path(build).resolve()
# Pinned source trees prepared by gnu-port-source; never execute host-built target binaries.
allowed = {"coreutils":"coreutils-8.32", "grep":"grep-3.11", "sed":"sed-4.9", "bash":"bash-5.2", "python":"Python-3.12.10"}
if package not in allowed:
    raise SystemExit("choose coreutils, grep, sed, bash or python")
src = sources / allowed[package]
if not (src / "configure").is_file():
    raise SystemExit(f"Run make gnu-port-source GNU_PORT={package} first")
out = build / "ports" / package
out.mkdir(parents=True, exist_ok=True)
root = pathlib.Path(__file__).resolve().parents[1]
sdk = build / "sysroot/usr"
wrapper = out / "mirage-cc"
cc = shlex.split(os.environ.get("CC","gcc"))
flags = ["-m64","-mgeneral-regs-only","-mno-red-zone","-ffreestanding","-fno-builtin","-fno-pie","-fno-stack-protector","-fno-asynchronous-unwind-tables","-nostdinc", "-I"+str(sdk/"include")]
link = ["-nostdlib","-static","-no-pie","-Wl,--build-id=none","-Wl,-T,"+str(root/"linker/x86_64-user.ld"),str(sdk/"lib/crt0.o")]
wrapper.write_text("#!/bin/sh\nset -eu\nfor arg in \"$@\"; do\ncase \"$arg\" in -c|-S|-E|-M|-MM|-fsyntax-only|--version|-dump*|-print*) exec "+shlex.join(cc+flags)+" \"$@\";; esac\ndone\nexec "+shlex.join(cc+flags+link)+" \"$@\" "+shlex.quote(str(sdk/"lib/libc.a"))+"\n")
wrapper.chmod(0o755)
env = dict(os.environ, CC=str(wrapper), CFLAGS="-O2", CPPFLAGS="", LDFLAGS="", LIBS="", CONFIG_SITE="/dev/null")
for key in ("CPATH","C_INCLUDE_PATH","CPLUS_INCLUDE_PATH","LIBRARY_PATH","PKG_CONFIG_PATH","PKG_CONFIG_LIBDIR"):
    env.pop(key,None)
env["PKG_CONFIG_LIBDIR"]=str(sdk/"lib/pkgconfig")
guess = next(src.rglob("config.guess"),None)
if guess is None: raise SystemExit("no config.guess")
host_build = subprocess.check_output(["sh",str(guess)],text=True).strip()
# Generic freestanding canonical host until Mirage upstream config.sub support.
args = [str(src/"configure"),"--build="+host_build,"--host=x86_64-unknown-none","--prefix=/usr"]
if package in ("coreutils","grep","sed","bash"): args += ["--disable-nls"]
if package == "python":
    args += ["--disable-shared","--without-ensurepip","--with-build-python="+sys.executable]
print("EXPERIMENTAL configure probe:", shlex.join(args),flush=True)
subprocess.run(args,cwd=out,env=env,check=True)
print("Configuration completed; not a runtime or full compilation result. See",out)
