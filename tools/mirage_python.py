"""Adapt the pinned CPython release in a private copy, never the source cache."""
from pathlib import Path
import shutil
import subprocess
import zipfile

def prepare_python(source, target):
    source, target = Path(source), Path(target)
    if not target.exists():
        shutil.copytree(source, target)
    configure = target / "configure"
    original = (source / "configure").read_text()
    # The generic none triplet is canonical in config.sub, but CPython
    # explicitly lists the OSes it recognizes for cross compilation.
    # Identify the target honestly; never impersonate a Linux ABI.
    old1 = '\t*-*-wasi)\n\t    ac_sys_system=WASI\n\t    ;;'
    new1 = old1 + '\n\t*-*-none)\n\t    ac_sys_system=Mirage\n\t    ;;'
    old2 = '\twasm32-*-* | wasm64-*-*)\n\t\t_host_cpu=$host_cpu\n\t\t;;'
    new2 = old2 + ('\n\t*-*-none)\n\t\t_host_cpu=$host_cpu\n'
                   '\t\tac_cv_file__dev_ptmx=no\n\t\tac_cv_file__dev_ptc=no\n'
                   '\t\tac_cv_posix_semaphores_enabled=no\n'
                   '\t\tMODULE_BUILDTYPE=static\n\t\tDYNLOADFILE=dynload_stub.o\n\t\t;;')
    for old, new in ((old1,new1),(old2,new2)):
        if original.count(old)!=1:
            raise ValueError("unexpected CPython configure cross-target case")
        original = original.replace(old,new)
    # GCC itself is Linux-hosted; the wrapped compiler produces Mirage
    # binaries. Prevent its host multiarch tuple from leaking into sysconfig.
    old_multi = '    MULTIARCH=$($CC --print-multiarch 2>/dev/null)'
    if original.count(old_multi)!=1:
        raise ValueError("unexpected CPython MULTIARCH detection")
    original = original.replace(old_multi,
        '    if test "$ac_sys_system" = Mirage; then MULTIARCH=x86_64-mirage; '
        'else MULTIARCH=$($CC --print-multiarch 2>/dev/null); fi')
    if configure.read_text()!=original:
        configure.write_text(original)
    # CPython assumes SA_RESTART with sigaction for an optional user signal
    # handler. Mirage handlers interrupt rather than auto-restart syscalls.
    alarm = target / "Modules/faulthandler.c"
    old = "    action.sa_flags = SA_RESTART;"
    upstream = (source / "Modules/faulthandler.c").read_text()
    if upstream.count(old)!=1:
        raise ValueError("unexpected CPython faulthandler source")
    alarm.write_text(upstream.replace(old,
        "#ifdef SA_RESTART\n"+old+"\n#else\n    action.sa_flags = 0;\n#endif"))
    # Descriptor flags and ioctl work, but Mirage has no advisory locking.
    # Keep fcntl's ordinary operations for subprocess; report unsupported
    # locking explicitly, never simulate success.
    path = target / "Modules/fcntlmodule.c"
    upstream = (source / "Modules/fcntlmodule.c").read_text()
    for start, end in (
        ("fcntl_flock_impl(PyObject *module, int fd, int code)", "/*[clinic input]\nfcntl.lockf"),
        ("fcntl_lockf_impl(PyObject *module, int fd, int code, PyObject *lenobj,", "/* List of functions */"),
    ):
        i = upstream.index(start)
        body = upstream.index("{", i)
        j = upstream.rindex("}", body, upstream.index(end, body))
        upstream = (upstream[:body+1] + "\n#if defined(__MIRAGE__)\n"
                    "    PyErr_SetString(PyExc_NotImplementedError, \"QFS advisory locks are not implemented\");\n"
                    "    return NULL;\n#else" + upstream[body+1:j] +
                    "#endif\n" + upstream[j:])
    # The upstream fallback defines these inside its locking functions;
    # preserve their interface values even though methods reject the call.
    path.write_text("#define LOCK_SH 1\n#define LOCK_EX 2\n#define LOCK_NB 4\n#define LOCK_UN 8\n"+upstream)
    return target

def setup_python(build):
    modules = Path(build) / "Modules"
    modules.mkdir(exist_ok=True)
    # Setup.local takes precedence over autodetected Setup.stdlib.
    (modules / "Setup.local").write_text(
        "# Mirage static profile: native kernel has no socket, file-backed mmap or full termios.\n"
        "*disabled*\n_socket mmap termios\n")


PYTHON_DATA = frozenset({
    "usr/lib/python312.zip", "usr/lib/python3.12/lib-dynload/.mirage-static",
    "usr/share/licenses/python/LICENSE",
})
REQUIRED_MODULES = frozenset({"posix", "_io", "_codecs", "_thread", "_signal",
                              "time", "math", "_json", "_struct", "_random",
                              "_sha2", "_sha3", "_blake2", "binascii", "fcntl"})
DISABLED_MODULES = frozenset({"_socket", "mmap", "termios"})
EXCLUDED_DIRS = frozenset({"__pycache__", "test", "tests", "ensurepip", "idlelib", "tkinter", "turtledemo"})

def module_profile(port):
    assignments = {}
    for line in (port / "Makefile").read_text().splitlines():
        name, sep, value = line.partition("=")
        if sep and name in {"MODBUILT_NAMES","MODSHARED_NAMES","MODDISABLED_NAMES","MACHDEP","DYNLOADFILE"}:
            assignments[name] = value.split()
    built = set(assignments.get("MODBUILT_NAMES", []))
    if not REQUIRED_MODULES <= built:
        raise ValueError("missing built-in Python modules: "+str(sorted(REQUIRED_MODULES-built)))
    if assignments.get("MODSHARED_NAMES", ["missing"]):
        raise ValueError("shared Python modules are not supported")
    if not DISABLED_MODULES <= set(assignments.get("MODDISABLED_NAMES", [])) or DISABLED_MODULES & built:
        raise ValueError("invalid Python static profile")
    if assignments.get("MACHDEP") != ["mirage"] or assignments.get("DYNLOADFILE") != ["dynload_stub.o"]:
        raise ValueError("Python target platform/loader mismatch")
    return built

def make_stdlib_zip(lib, destination, sysconfig_data):
    # ZIP_STORED is essential at first boot: encodings imports happen before
    # optional zlib support. Archive members are CPython source/data only.
    with zipfile.ZipFile(destination, "w", compression=zipfile.ZIP_STORED) as archive:
        members = []
        for file in sorted(lib.rglob("*")):
            rel = file.relative_to(lib)
            if not file.is_file() or file.is_symlink() or EXCLUDED_DIRS.intersection(rel.parts):
                continue
            if file.suffix not in (".py", ".txt", ".pickle", ".dat", ".json", ".rst", ".cfg"):
                continue
            archive.write(file, rel.as_posix())
            members.append(rel.as_posix())
        archive.write(sysconfig_data, sysconfig_data.name)
        members.append(sysconfig_data.name)
        for required in ("encodings/__init__.py","encodings/utf_8.py","json/__init__.py",
                         "os.py","site.py","hashlib.py","struct.py"):
            if required not in members:
                raise ValueError("stdlib archive missing "+required)
    with zipfile.ZipFile(destination) as archive:
        if archive.testzip() is not None:
            raise ValueError("stdlib archive checksum failed")
    return len(members)

def stage_python(build, validate_elf, root):
    port = build / "ports/python"
    profile = module_profile(port)
    executable = port / "python"
    validate_elf(executable.read_bytes())
    if subprocess.check_output(["nm","-u",str(executable)],text=True).strip():
        raise ValueError("Python has unresolved symbols")
    symbols = {line.split()[-1] for line in subprocess.check_output(
        ["nm","--defined-only",str(executable)],text=True).splitlines() if line.split()}
    if not {"__mirage_tls_startup","Py_BytesMain"} <= symbols:
        raise ValueError("not a native Mirage CPython/CRT executable")
    if not {"PyInit_"+module for module in REQUIRED_MODULES} <= symbols:
        raise ValueError("required built-in Python module symbol missing")
    src = port / ".mirage-source"
    # The host interpreter generates target sysconfig from the cross Makefile.
    relative = Path((port/"pybuilddir.txt").read_text().strip())
    if relative.is_absolute() or ".." in relative.parts:
        raise ValueError("invalid CPython build directory path")
    config = list((port/relative).glob("_sysconfigdata_*mirage*x86_64*mirage*.py"))
    if len(config)!=1:
        raise ValueError("expected exactly one target Mirage sysconfig module")
    output = port / "python312.zip"
    count = make_stdlib_zip(src/"Lib", output, config[0])
    marker = port / ".mirage-static"
    marker.write_text("CPython native static modules; dynamic loading is disabled.\n")
    files = {
        "usr/bin/python3": executable,
        "usr/bin/python-smoke.py": root/"userspace/libmirage/tests/python-smoke.py",
        "usr/lib/python312.zip": output,
        "usr/lib/python3.12/lib-dynload/.mirage-static": marker,
        "usr/share/licenses/python/LICENSE": src/"LICENSE",
    }
    # Validate all inputs before touching rootfs. Do not copy a Linux binary.
    for name, source in files.items():
        if not source.is_file() or source.is_symlink():
            raise ValueError("missing CPython package input: "+str(source))
    for name, source in files.items():
        dest = build/"rootfs"/name
        dest.parent.mkdir(parents=True,exist_ok=True)
        temp = dest.with_name(dest.name+".mirage-new")
        temp.unlink(missing_ok=True)
        shutil.copyfile(source,temp)
        temp.chmod(0o755 if name=="usr/bin/python3" else 0o644)
        temp.replace(dest)
    print(f"Staged CPython 3.12.10: {len(profile)} built-in modules, {count} stdlib archive members (ELF/link/ZIP validation only)")
    return sorted(files)
