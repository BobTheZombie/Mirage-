"""Configure upstream source trees against the Mirage SDK; fail visibly at missing ABI."""
import hashlib
from mirage_coreutils import prepare_coreutils
from mirage_bash import prepare_bash
import os
import pathlib
import shlex
import shutil
import subprocess
import sys
package, sources, build = sys.argv[1:]
sources, build = pathlib.Path(sources).resolve(), pathlib.Path(build).resolve()
# Pinned source trees prepared by gnu-port-source; never execute host-built target binaries.
allowed = {"gawk":"gawk-5.3.1", "m4":"m4-1.4.19", "coreutils":"coreutils-8.32", "grep":"grep-3.11", "sed":"sed-4.9", "bash":"bash-5.2", "python":"Python-3.12.10", "tar":"tar-1.35", "gzip":"gzip-1.14", "xz":"xz-5.8.5", "diffutils":"diffutils-3.12", "patch":"patch-2.8.1"}
if package not in allowed:
    raise SystemExit("choose a configured GNU port: coreutils, grep, sed, bash, tar, gzip, xz, diffutils, patch, gawk, m4 or python")
src = sources / allowed[package]
if not (src / "configure").is_file():
    raise SystemExit(f"Run make gnu-port-source GNU_PORT={package} first")
out = build / "ports" / package
root = pathlib.Path(__file__).resolve().parents[1]
sdk = build / "sysroot/usr"
wrapper = out / "mirage-cc"
cc = shlex.split(os.environ.get("CC","gcc"))
# The validated MTSS FXSAVE backend preserves x87/SSE2. GNU packages
# contain floating-point expressions; general-regs-only cannot compile them.
# Keep AVX off until the separate AVX bring-up passes.
compiler_include = subprocess.check_output(cc+["-print-file-name=include"],text=True).strip()
compiler_runtime = subprocess.check_output(cc+["-m64","-print-libgcc-file-name"],text=True).strip()
if not pathlib.Path(compiler_include).is_dir() or not pathlib.Path(compiler_runtime).is_file():
    raise SystemExit("GNU port compiler must supply its own internal headers and libgcc")
# Package-generated Gnulib wrappers must precede the native system headers.
# -isystem places the SDK after package -I directories, even when the
# wrapper supplies its flags first. #include_next can then reach libmirage.
# -nostdinc continues to exclude host libc headers.
# A Linux-hosted GCC still predefines Linux OS macros, even with
# -ffreestanding and -nostdinc. Do not select Linux-specific code paths
# or Linux syscall numbers when compiling native Mirage programs.
target_identity = ["-U__linux__", "-U__linux", "-Ulinux", "-U__gnu_linux__", "-D__MIRAGE__=1"]
if package == "bash":
    # Bash's posixwait.h uses this selector to choose int rather than union wait.
    # Scoped to this port: not a general SDK POSIX conformance claim.
    target_identity += ["-D_POSIX_VERSION=199009L"]
flags = target_identity + ["-m64","-msse2","-mno-avx","-mno-red-zone","-ffreestanding","-fno-builtin","-fno-pie","-fno-stack-protector","-fno-asynchronous-unwind-tables","-nostdinc", "-isystem",str(sdk/"include"),"-idirafter",compiler_include]
# Check the actual target preprocessor identity rather than trusting
# the host triplet. Host-side build generators retain the host compiler.
defines = subprocess.check_output(cc+flags+["-dM","-E","-x","c","-"], input="", text=True)
macros = {line.split()[1] for line in defines.splitlines()
          if line.startswith("#define ")}
if macros.intersection({"__linux__", "__linux", "linux", "__gnu_linux__"}) or "__MIRAGE__" not in macros:
    raise SystemExit("Mirage target compiler exposes an incorrect OS identity")
link = ["-nostdlib","-static","-no-pie","-Wl,--build-id=none","-Wl,-T,"+str(root/"linker/x86_64-user.ld"),str(sdk/"lib/crt0.o")]
# A Gnulib replacement header may stop being generated when the SDK
# acquires the real header. Reconfiguring in place does not necessarily
# delete the old replacement (e.g. lib/netinet/in.h). Invalidate the
# dedicated out-of-tree build on SDK/configuration changes, including
# migration from builds that predate the fingerprint. Never touch src.
digest = hashlib.sha256()
def hash_file(p, name):
    digest.update(name.encode("utf-8") + b"\0")
    with p.open("rb") as f:
        for chunk in iter(lambda: f.read(1024 * 1024), b""):
            digest.update(chunk)
    digest.update(b"\0")
for p in sorted((sdk / "include").rglob("*")):
    if p.is_file():
        hash_file(p, str(p.relative_to(sdk)))
for p in (sdk / "lib/libc.a", sdk / "lib/crt0.o",
          root / "linker/x86_64-user.ld", pathlib.Path(__file__).resolve(),
          src / "configure", pathlib.Path(compiler_runtime)):
    hash_file(p, str(p))
if package == "m4":
    hash_file(src / "lib/spawni.c", "upstream-m4-spawni.c")
if package == "coreutils":
    hash_file(root / "tools/mirage_coreutils.py", "coreutils-port-adapter")
    hash_file(src / "src/uptime.c", "upstream-uptime.c")
if package == "bash":
    hash_file(root / "tools/mirage_bash.py", "bash-port-adapter")
    for name in ("parse.y", "y.tab.c", "nojobs.c", "jobs.h",
                 "lib/sh/input_avail.c", "lib/sh/netopen.c", "lib/sh/tmpfile.c",
                 "lib/sh/Makefile.in", "lib/sh/strtoimax.c"):
        hash_file(src / name, "upstream-bash-" + name)
parallel_gnu = os.environ.get("MIRAGE_GNU_THREADS", "0")
if parallel_gnu not in ("0", "1"):
    raise SystemExit("MIRAGE_GNU_THREADS must be 0 or 1")
digest.update(("gnu-threads=" + parallel_gnu).encode("utf-8"))
bash_utf8 = os.environ.get("MIRAGE_BASH_UTF8", "0")
if bash_utf8 not in ("0", "1"):
    raise SystemExit("MIRAGE_BASH_UTF8 must be 0 or 1")
digest.update(("bash-utf8=" + bash_utf8).encode("utf-8"))
digest.update(shlex.join(cc + flags + link).encode("utf-8"))
digest.update(subprocess.check_output(cc + ["--version"]))
fingerprint = digest.hexdigest()
stamp = out / ".mirage-sdk-fingerprint"
if out.is_symlink():
    raise SystemExit("refusing to reset a symlinked GNU port build directory")
if out.exists() and (not stamp.is_file() or stamp.read_text().strip() != fingerprint):
    print("Mirage SDK/configure inputs changed; resetting generated port build:", out, flush=True)
    shutil.rmtree(out)
out.mkdir(parents=True, exist_ok=True)
if package == "coreutils":
    # Adapt a private source copy, never mutate the verified extraction.
    src = prepare_coreutils(src, out / ".mirage-source")
if package == "bash":
    pristine_bash = src
    src = prepare_bash(src, out / ".mirage-source")
if package == "m4":
    # Gnulib's historical <= NSIG loop visits the invalid sentinel
    # on systems where NSIG is one past the last real signal.
    # Keep the verified upstream extraction untouched.
    original = src
    src = out / ".mirage-source"
    if not src.exists():
        shutil.copytree(original, src, symlinks=True)
    spawni = src / "lib/spawni.c"
    if spawni.is_symlink():
        raise ValueError("refusing symlinked M4 spawni.c")
    text = (original / "lib/spawni.c").read_text()
    old = "sig <= NSIG"
    if text.count(old) != 1:
        raise ValueError("M4 signal-loop patch no longer matches pinned source")
    patched = text.replace(old, "sig < NSIG")
    if spawni.read_text() != patched:
        spawni.write_text(patched)
wrapper.write_text("#!/bin/sh\nset -eu\nfor arg in \"$@\"; do\ncase \"$arg\" in -c|-S|-E|-M|-MM|-fsyntax-only|--version|-dump*|-print*) exec "+shlex.join(cc+flags)+" \"$@\";; esac\ndone\nexec "+shlex.join(cc+flags+link)+" \"$@\" "+shlex.join(["-Wl,--start-group",str(sdk/"lib/libc.a"),compiler_runtime,"-Wl,--end-group"])+"\n")
wrapper.chmod(0o755)
env = dict(os.environ, CC=str(wrapper), CFLAGS="-O2", CPPFLAGS="", LDFLAGS="", LIBS="", CONFIG_SITE="/dev/null",
           CC_FOR_BUILD=shlex.join(cc), BUILD_CC=shlex.join(cc), LC_ALL="C")
for key in ("CPATH","C_INCLUDE_PATH","CPLUS_INCLUDE_PATH","LIBRARY_PATH","PKG_CONFIG_PATH","PKG_CONFIG_LIBDIR"):
    env.pop(key,None)
env["PKG_CONFIG_LIBDIR"]=str(sdk/"lib/pkgconfig")
# Gnulib locale discovery can execute native conftests even when
# cross_compiling=yes. Cache target availability, not host locale facts.
# Match only the language/country availability cache namespace, never
# functional locale probes (e.g. gt_cv_func_uselocale_works).
import re
locale_caches = {
    "gt_cv_locale_fr", "gt_cv_locale_fr_utf8",
    "gt_cv_locale_ja", "gt_cv_locale_zh_CN",
    "gt_cv_locale_tr_utf8", "gt_cv_locale_en_utf8",
}
locale_caches.update(re.findall(
    r"\bgt_cv_locale_[a-z]{2,3}(?:_[A-Z]{2})?(?:_utf8)?\b",
    (src / "configure").read_text(errors="replace")))
for locale_cache in sorted(locale_caches):
    env[locale_cache] = ("en_US.UTF-8" if locale_cache == "gt_cv_locale_en_utf8"
                         else "none")
print("Mirage target locale availability:", ", ".join(
    f"{key}={env[key]}" for key in sorted(locale_caches)), flush=True)
# Gnulib 2020's fflush probe assumes read-ahead buffering and cannot
# distinguish an unbuffered implementation. Native fflush now restores
# the seekable input offset and discards pushback; fseeko also accounts for
# pushback. Use the native implementations, not foreign FILE internals.
# This is a source-based cross-build assertion, pending guest smoke tests.
env["gl_cv_func_fflush_stdin"] = "guessing yes"

# Diffutils 3.12 bundles Gnulib strcasecmp.m4 serial 2, whose
# AC_RUN_IFELSE has an empty cross-compilation branch (upstream fixed
# 2025-04-10). Seed only this behavioral cache, not the existence check.
# Native strcasecmp delegates to strncasecmp with unsigned-byte ASCII
# case folding. The supported locales are C and UTF-8, not Latin-1.
# Check the SDK symbols link before using the source-based cross guess.
if re.search(r"\bgl_cv_func_strcasecmp_works\b", (src / "configure").read_text(errors="replace")):
    probe = out / ".mirage-strcasecmp.c"
    binary = out / ".mirage-strcasecmp"
    probe.write_text(
        '#include <strings.h>\n'
        'int main(int argc, char **argv) {\n'
        '  return strcasecmp(argv[0], "a") || strncasecmp(argv[0], "A", argc);\n'
        '}\n')
    try:
        subprocess.run([str(wrapper), str(probe), "-o", str(binary)], env=env, check=True)
    finally:
        probe.unlink(missing_ok=True)
        binary.unlink(missing_ok=True)
    env["gl_cv_func_strcasecmp_works"] = "guessing yes"
    print("Mirage strcasecmp: native link probe passed; using cross-build cache", flush=True)

guess = next(src.rglob("config.guess"),None)
if guess is None: raise SystemExit("no config.guess")
host_build = subprocess.check_output(["sh",str(guess)],text=True).strip()
# Generic freestanding canonical host until Mirage upstream config.sub support.
args = [str(src/"configure"),"--build="+host_build,"--host=x86_64-unknown-none","--prefix=/usr"]
if package in ("coreutils","grep","sed","bash","tar","gzip","xz","diffutils","patch","gawk","m4"): args += ["--disable-nls"]
if package in ("tar", "gzip", "diffutils", "patch"):
    args += ["--disable-threads"]
    # Do not run linked target programs to discover build-host locale or ABI.
    # Optional ACL/xattr support is detected by the target SDK, not forced.
if package == "gawk":
    args += ["--disable-extensions","--disable-mpfr","--disable-pma","--without-readline"]
if package == "m4":
    args += ["--disable-threads","--without-libsigsegv-prefix"]
if package == "xz":
    # Static-only, single-threaded baseline; no host-specific sandbox,
    # IFUNC resolver, or shell-script dependencies.
    args += ["--disable-shared", "--enable-static", "--disable-threads",
             "--disable-sandbox", "--disable-ifunc", "--disable-scripts",
             "--disable-doc"]
if package == "coreutils":
    # Opt-in Gnulib POSIX threading while the native lifecycle/TLS
    # implementation is under guest acceptance. Default remains serial.
    args += ["--enable-threads=posix" if parallel_gnu == "1" else "--disable-threads"]
    # The pinned upstream probe recognizes utmp/sysctl but not the native
    # boot-relative monotonic clock used by our explicitly adapted uptime.
    env["gnulib_cv_have_boot_time"] = "yes"
    # stdbuf depends on LD_PRELOAD and a shared object; Mirage has no dynamic loader.
    # Request the other optional upstream utilities rather than silently omit them.
    args += ["--enable-install-program=arch,hostname,kill,uptime",
             "--enable-no-install-program=stdbuf"]
if package == "bash":
    # Native wait status encodes normal exit in bits 8..15. Cross configure
    # otherwise guesses zero without executing the target ELF.
    env["bash_cv_wexitstatus_offset"] = "8"
    # Native getcwd(NULL, 0) is implemented and covered by posix-process.
    # The cross-run probe otherwise adds a duplicate replacement object.
    env["bash_cv_getcwd_malloc"] = "yes"
    # Confirm the real target functions link before seeding cache answers.
    # No target executable is run on the Linux build host.
    abi_probe = out / ".mirage-bash-abi.c"
    abi_elf = out / ".mirage-bash-abi"
    abi_probe.write_text(
        '#include <unistd.h>\n#include <inttypes.h>\n'
        'int main(int argc, char **argv) { char *end; '
        'return getcwd(0, 0) == 0 || strtoimax(argv[0], &end, argc) == 0; }\n')
    try:
        subprocess.run([str(wrapper), str(abi_probe), "-o", str(abi_elf)], check=True)
    finally:
        abi_probe.unlink(missing_ok=True)
        abi_elf.unlink(missing_ok=True)
    env["ac_cv_func_getcwd"] = "yes"
    env["ac_cv_func_strtoimax"] = "yes"
    env["bash_cv_decl_strtoimax"] = "yes"
    # The generated LIBOBJS filter is not enough if an upstream make
    # invocation overrides it or otherwise selects this replacement.
    # Only after the native ABI link probe succeeds, suppress the fallback
    # definition in the private source copy for Mirage target compilation.
    # Keep the upstream extraction unchanged and all other replacements intact.
    replacement = src / "lib/sh/strtoimax.c"
    if replacement.is_symlink():
        raise ValueError("refusing symlinked Bash strtoimax source")
    upstream = (pristine_bash / "lib/sh/strtoimax.c").read_text()
    guarded = ("/* Mirage: native strtoimax verified by SDK link probe. */\n"
               "#if !defined(__MIRAGE__)\n" + upstream +
               "\n#endif /* !defined(__MIRAGE__) */\n")
    if replacement.read_text() != guarded:
        replacement.write_text(guarded)
    # Bash supplies strong getenv/setenv/unsetenv definitions backed by
    # shell variables; libmirage provides intentionally weak defaults.
    env["bash_cv_getenv_redef"] = "yes"
    # The native sigsetjmp/siglongjmp implementation saves and restores
    # masks and unwinds kernel signal frames. The run probe cannot execute
    # a Mirage ELF on the build host. Leave signal-vintage link detection
    # enabled so missing signal functions remain actual build failures.
    env["bash_cv_func_sigsetjmp"] = "present"
    # Initial native shell: isolate parsing, fork/exec, pipelines and redirection
    # from termcap/Readline and unvalidated interactive job control.
    args += ["--without-bash-malloc","--disable-readline","--disable-job-control",
             "--disable-nls","--disable-progcomp",
             "--enable-multibyte" if bash_utf8 == "1" else "--disable-multibyte",
             "--disable-process-substitution","--disable-net-redirections"]
if package == "python":
    args += ["--disable-shared","--without-ensurepip","--with-build-python="+sys.executable]
print("EXPERIMENTAL configure probe:", shlex.join(args),flush=True)
# Invalidate the marker until configure successfully finishes. A partial
# configure must not be reused as a valid configuration.
stamp.unlink(missing_ok=True)
subprocess.run(args,cwd=out,env=env,check=True)
if package == "bash":
    # The release configure can add strtoimax through another portability
    # path even when the function probe is cached. The native link probe
    # above established the symbol; exclude the redundant archive member.
    makefile = out / "lib/sh/Makefile"
    original = makefile.read_text()
    import re
    updated, count = re.subn(r"(?m)^(LIBOBJS[ \t]*=[^\n]*)$", lambda m:
        re.sub(r"(?<!\S)(?:\$\{LIBOBJDIR\}|\$\(LIBOBJDIR\))?strtoimax\.(?:o|\$\{ac_objext\})(?=\s|$)", "", m.group(0)), original)
    if count != 1:
        raise RuntimeError("Bash LIBOBJS assignment missing or ambiguous")
    if updated != original:
        makefile.write_text(updated)

stamp.write_text(fingerprint + "\n")
print("Configuration completed; not a runtime or full compilation result. See",out)
