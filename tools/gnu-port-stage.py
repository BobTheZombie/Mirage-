"""Stage all configured upstream commands, rejecting incompatible target ELFs."""
import json
import os
import pathlib
import shutil
import subprocess
import sys
from importlib.machinery import SourceFileLoader

ROOT = pathlib.Path(__file__).resolve().parents[1]
check = SourceFileLoader("mirage_elf", str(ROOT / "tools/check-user-elf.py")).load_module()
BOOTSTRAP = {"hello","true","false","echo","printenv","basename","dirname"}
PACKAGES = ("gawk","m4","coreutils","grep","sed","bash","tar","gzip","diffutils","patch")

def manifest(build, package):
    return build / "ports" / (package + ".installed.json")

def safe_relative(name):
    p = pathlib.PurePosixPath(name)
    # Accept exactly bin/<command> or usr/bin/<command>. Comparing a
    # two-component slice with ("bin",) rejects every bin/<command>.
    parts = p.parts
    valid_bin = len(parts) == 2 and parts[0] == "bin"
    valid_usr_bin = len(parts) == 3 and parts[:2] == ("usr", "bin")
    if p.is_absolute() or ".." in parts or not (valid_bin or valid_usr_bin):
        raise ValueError("invalid staged destination: " + name)
    return p

def clean(build, preserve_bootstrap=False):
    # Only remove files this installer previously owned; leave kernel/spider,
    # firmware and other user files untouched.
    for package in PACKAGES:
        stamp = manifest(build,package)
        if stamp.exists():
            for name in json.loads(stamp.read_text())["files"]:
                p = safe_relative(name)
                if preserve_bootstrap and p.parts[:2] == ("usr","bin") and p.name in BOOTSTRAP:
                    continue
                (build / "rootfs" / p).unlink(missing_ok=True)
            stamp.unlink()

def coreutils_paths(port):
    # Query the generated Automake program list, not src/* (which also contains
    # host generators and internal helpers). Keep actual configured commands.
    rule = 'mirage-print-programs: ; @printf "%s\\n" $(bin_PROGRAMS)'
    # This metadata-only make is not a recursive build. Inherited MAKEFLAGS
    # can re-enable directory announcements and refer to closed jobserver
    # descriptors; inherited overrides can also change bin_PROGRAMS.
    env = os.environ.copy()
    for key in ("MAKEFLAGS", "MFLAGS", "GNUMAKEFLAGS", "MAKELEVEL",
                "MAKEOVERRIDES", "MAKEFILES", "MAKE_TERMOUT", "MAKE_TERMERR"):
        env.pop(key, None)
    result = subprocess.check_output(
        ["make", "--no-print-directory", "-s", "-j1",
         "--eval="+rule, "mirage-print-programs"],
        cwd=port, env=env, text=True)
    paths = {}
    for name in result.splitlines():
        name = name.strip()
        if not name:
            continue
        p = pathlib.PurePosixPath(name)
        if p.is_absolute() or ".." in p.parts or p.parts[:1] != ("src",):
            raise ValueError("unexpected configured program: " + name)
        command = "install" if p.name == "ginstall" else p.name
        if command in paths:
            raise ValueError("duplicate command: " + command)
        paths[command] = port / p
    required = {"[","cat","chmod","cp","cut","date","dd","df","du","echo","env",
                "false","head","id","install","ln","ls","mkdir","mv","pwd","rm",
                "rmdir","sort","stat","tail","test","touch","tr","true","uname",
                "uniq","wc","whoami","yes","arch","hostname","kill","uptime"}
    missing = required - paths.keys()
    if missing:
        raise ValueError("configured Coreutils command inventory incomplete: " + ", ".join(sorted(missing)))
    if "stdbuf" in paths:
        raise ValueError("stdbuf requires unsupported dynamic preload")
    return paths

def stage(package,build):
    port = build / "ports" / package
    if package == "coreutils":
        paths = coreutils_paths(port)
    else:
        paths = {"gawk":{"gawk":port/"gawk", "awk":port/"gawk"},
                 "m4":{"m4":port/"src/m4"},
                 "grep":{"grep":port/"src/grep"},
                 "sed":{"sed":port/"sed/sed"},
                 "bash":{"bash":port/"bash"},
                 "tar":{"tar":port/"src/tar"},
                 "gzip":{"gzip":port/"gzip", "gunzip":port/"gzip", "zcat":port/"gzip"},
                 "diffutils":{name:port/"src"/name for name in ("cmp","diff","diff3","sdiff")},
                 "patch":{"patch":port/"src/patch"}}[package]
    files = {"usr/bin/"+name:path for name,path in paths.items()}
    if package == "bash":
        # Copies, not symlinks, while guest symlink traversal remains under test.
        files.update({"bin/bash":paths["bash"],"bin/sh":paths["bash"],"usr/bin/sh":paths["bash"]})
    # Validate every binary before touching rootfs. Never install a host tool
    # or accept a missing configured utility as a successful complete package.
    for path in set(files.values()):
        if not path.is_file() or path.is_symlink():
            raise ValueError("missing built upstream executable: " + str(path))
        check.validate(path.read_bytes())
        if subprocess.check_output(["nm","-u",str(path)],text=True).strip():
            raise ValueError("unresolved symbols: " + str(path))
    stamp = manifest(build,package)
    if stamp.exists():
        for old in json.loads(stamp.read_text())["files"]:
            if old not in files:
                (build/"rootfs"/safe_relative(old)).unlink(missing_ok=True)
    for name,path in files.items():
        dest = build/"rootfs"/safe_relative(name)
        dest.parent.mkdir(parents=True,exist_ok=True)
        # Replace, rather than follow, existing symlinks.
        dest.unlink(missing_ok=True)
        shutil.copyfile(path,dest)
        dest.chmod(0o755)
    stamp.write_text(json.dumps({"package":package,"files":sorted(files)},indent=2)+"\n")
    print("Staged",package,len(paths),"configured commands:", " ".join(sorted(paths)),
          "(static ELF/link validation only)")

def main():
    package, build_arg = sys.argv[1:]
    build = pathlib.Path(build_arg).resolve()
    if package == "--clean":
        clean(build)
    elif package in PACKAGES:
        stage(package,build)
    else:
        raise SystemExit("unsupported port: "+package)

if __name__ == "__main__":
    main()
