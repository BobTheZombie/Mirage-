"""Install explicit upstream port binaries only after static Mirage ELF validation."""
import pathlib
import shutil
import subprocess
import sys
from importlib.machinery import SourceFileLoader

package, build_arg = sys.argv[1:]
build = pathlib.Path(build_arg).resolve()
port = build / "ports" / package
root = pathlib.Path(__file__).resolve().parents[1]
check = SourceFileLoader("mirage_elf", str(root / "tools/check-user-elf.py")).load_module()
# Coreutils source build may provide many more tools; explicitly select actual
# programs, not build helpers or scripts using the build machine's shell.
names = {
    "coreutils": ("cat","chmod","cp","cut","date","df","dirname","du","echo","env","false","head","id","ln","ls","mkdir","mktemp","mv","od","paste","printf","pwd","readlink","realpath","rm","rmdir","seq","sleep","sort","stat","tail","tee","touch","tr","true","uname","uniq","wc","whoami","basename","printenv"),
    "grep": ("grep",), "sed": ("sed",), "bash": ("bash",),
}
if package not in names:
    raise SystemExit("No install manifest for " + package)
paths = {}
for name in names[package]:
    path = port / ({"grep":"src","sed":"sed","coreutils":"src","bash":"."}[package]) / name
    if not path.is_file() or path.is_symlink():
        raise SystemExit("Missing built upstream executable: " + str(path))
    check.validate(path.read_bytes())
    undefined = subprocess.check_output(["nm","-u",str(path)],text=True)
    if undefined.strip():
        raise SystemExit("Unresolved symbols: " + str(path))
    paths[name] = path
dest = build / "rootfs/usr/bin"
dest.mkdir(parents=True,exist_ok=True)
for name,path in paths.items():
    shutil.copyfile(path,dest/name)
    (dest/name).chmod(0o755)
print("Staged",package,":", " ".join(paths), "(ELF/link validation only)")
