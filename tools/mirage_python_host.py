"""Find or bootstrap a CPython 3.12 build interpreter (Linux host only)."""

import argparse
import fcntl
import hashlib
import os
from pathlib import Path
import shlex
import shutil
import subprocess
import sys

VERSION = "3.12.10"
COMPATIBLE = (3, 12)
# Host generators and the port probe must have actual working host modules.
CHECK = (
    "import sys, sysconfig, hashlib, json, math, struct, subprocess, zipfile; "
    "sys.exit(0 if sys.version_info[:2] == (3, 12) "
    "and sys.implementation.name == 'cpython' and sys.platform.startswith('linux') else 1)"
)
CONFIGURE = ("--disable-shared", "--disable-test-modules",
             "--without-ensurepip", "--without-readline")


def usable(executable):
    if not executable:
        return False
    try:
        return subprocess.run(
            [str(executable), "-I", "-c", CHECK],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
            timeout=15,
        ).returncode == 0
    except (OSError, subprocess.TimeoutExpired):
        return False


def find_host(request):
    """Explicit overrides fail visibly; auto may return None for bootstrap."""
    if request == "bootstrap":
        return None
    candidates = ("python3.12", sys.executable, "python3") if request == "auto" else (request,)
    for candidate in candidates:
        path = shutil.which(candidate)
        if path and usable(path):
            return Path(path).absolute()
    if request != "auto":
        raise SystemExit(f"PYTHON_PORT_HOST={request!r} is not a usable Linux CPython 3.12; "
                         "set PYTHON_PORT_HOST=auto to bootstrap it")
    return None


def native_environment(host_cc):
    env = dict(os.environ)
    # Keep the GNU make jobserver, but not command-line assignments (e.g.
    # CROSS_COMPILE or CC from a target build). Host and target SDKs must
    # not bleed into each other.
    env["MAKEFLAGS"] = env.get("MAKEFLAGS", "").split(" -- ", 1)[0]
    for key in ("MAKEOVERRIDES", "MFLAGS", "CXX", "CFLAGS", "CPPFLAGS",
                "CXXFLAGS", "LDFLAGS", "LIBS", "AR", "RANLIB", "LD", "NM",
                "CROSS_COMPILE", "CPATH", "C_INCLUDE_PATH", "CPLUS_INCLUDE_PATH",
                "LIBRARY_PATH", "PKG_CONFIG_PATH", "PKG_CONFIG_LIBDIR",
                "PKG_CONFIG_SYSROOT_DIR", "PYTHONHOME", "PYTHONPATH",
                "_PYTHON_PROJECT_BASE", "_PYTHON_HOST_PLATFORM",
                "_PYTHON_SYSCONFIGDATA_NAME", "PYTHON_FOR_BUILD"):
        env.pop(key, None)
    # This interpreter is a development-time generator, not a shipped
    # binary. O1/no debug saves time and disk space on older hosts.
    env.update(CC=host_cc, CFLAGS="-O1 -g0", CONFIG_SITE="/dev/null", LC_ALL="C")
    return env


def bootstrap_host(sources, build, make, host_cc):
    source = sources / ("Python-" + VERSION)
    source_stamp = source / ".mirage-source-sha256"
    if not (source / "configure").is_file() or not source_stamp.is_file():
        raise SystemExit("Run make gnu-port-source GNU_PORT=python first (verified source required)")
    build.mkdir(parents=True, exist_ok=True)
    host = build / ("host-python-" + VERSION)
    executable = host / "python"
    marker = host / ".mirage-host-ready"
    env = native_environment(host_cc)
    compiler = subprocess.check_output(shlex.split(host_cc) + ["--version"], env=env)
    fingerprint = hashlib.sha256(
        source_stamp.read_bytes() + Path(__file__).read_bytes() +
        compiler + host_cc.encode() + repr(CONFIGURE).encode()
    ).hexdigest()
    with (build / ".mirage-python-host.lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        if host.is_symlink():
            raise SystemExit(f"Refusing to use symlinked host build directory: {host}")
        if marker.is_file() and marker.read_text().strip() == fingerprint and usable(executable):
            print(f"Reusing host CPython {VERSION}: {executable}", flush=True)
            return executable
        # A partial or stale cache is generated data only. The shared,
        # verified source tree remains untouched.
        if host.exists():
            shutil.rmtree(host)
        host.mkdir()
        private = host / ".mirage-source"
        shutil.copytree(source, private)
        print(f"No compatible installed host Python; bootstrapping CPython {VERSION} in {host}", flush=True)
        subprocess.run([str(private / "configure"), *CONFIGURE], cwd=host, env=env, check=True)
        # Build the runnable host interpreter and its extension modules.
        # Do not install it anywhere and never execute a Mirage ELF here.
        subprocess.run([make, "-C", str(host), "python", "platform", "sharedmods"],
                       env=env, close_fds=False, check=True)
        if not usable(executable):
            raise SystemExit("Host CPython bootstrap failed module/version validation")
        marker.write_text(fingerprint + "\n")
        return executable


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--host", default="auto")
    parser.add_argument("--sources", required=True, type=Path)
    parser.add_argument("--build", required=True, type=Path)
    parser.add_argument("--make", default="make")
    parser.add_argument("--host-cc", default="cc")
    parser.add_argument("--probe", action="store_true", help="run the Mirage target configure probe")
    args = parser.parse_args()
    sources, build = args.sources.resolve(), args.build.resolve()
    host = find_host(args.host)
    if not host:
        host = bootstrap_host(sources, build, args.make, args.host_cc)
    print(f"Using host CPython build interpreter: {host}", flush=True)
    if args.probe:
        probe = Path(__file__).resolve().with_name("gnu-port-probe.py")
        # Avoid ambient Python module overrides. Target configuration uses
        # the original environment (not the host compiler's environment).
        subprocess.run([str(host), "-E", str(probe), "python", str(sources), str(build)],
                       check=True)


if __name__ == "__main__":
    main()
