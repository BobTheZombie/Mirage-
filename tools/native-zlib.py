"""Native static zlib port. Target executables are linked but never run on Linux."""
import argparse
from importlib.machinery import SourceFileLoader
from pathlib import Path
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
t = SourceFileLoader("mirage_archive_toolchain", str(ROOT/"tools/gnu-toolchain.py")).load_module()
OBJECTS = ("adler32", "crc32", "deflate", "infback", "inffast", "inflate",
           "inftrees", "trees", "zutil", "compress", "uncompr", "gzclose",
           "gzlib", "gzread", "gzwrite")

SMOKE = r"""
#include <zlib.h>
#include <stdio.h>
#include <string.h>
int main(void) {
    const unsigned char input[] = "Mirage native zlib round trip";
    unsigned char compressed[256], decoded[256];
    uLongf clen = sizeof compressed, dlen = sizeof decoded;
    if (compress2(compressed, &clen, input, sizeof input, Z_BEST_COMPRESSION) != Z_OK)
        return 1;
    if (uncompress(decoded, &dlen, compressed, clen) != Z_OK ||
        dlen != sizeof input || memcmp(decoded, input, sizeof input))
        return 2;
    const char *path = "/tmp/mirage-zlib-smoke.gz";
    gzFile f = gzopen(path, "wb");
    if (!f) return 3;
    if (gzwrite(f, input, sizeof input) != (int)sizeof input) {
        gzclose(f); return 4;
    }
    if (gzclose(f) != Z_OK) return 5;
    f = gzopen(path, "rb");
    if (!f) return 6;
    int count = gzread(f, decoded, sizeof decoded);
    if (gzclose(f) != Z_OK || count != (int)sizeof input ||
        memcmp(decoded, input, sizeof input)) return 7;
    if (remove(path)) return 8;
    printf("zlib %s: memory and gzip file round trips PASS\n", zlibVersion());
    return 0;
}
"""

def install(src, dest):
    dest.parent.mkdir(parents=True, exist_ok=True)
    # Replace atomically instead of following an existing destination symlink.
    with tempfile.NamedTemporaryFile(dir=dest.parent, delete=False) as f:
        tmp = Path(f.name)
    try:
        shutil.copyfile(src, tmp)
        tmp.chmod(0o644)
        tmp.replace(dest)
    finally:
        tmp.unlink(missing_ok=True)

def build_zlib(sources, build):
    pristine = t.source(sources, "zlib-1.3.2")
    env = t.clean_env()
    t.native_cc(build, env)
    parent = build/"toolchain"
    # The release configure script is not Autoconf. Build its complete static
    # object inventory directly, without any configure-time target execution.
    with tempfile.TemporaryDirectory(prefix="native-zlib-", dir=parent) as work:
        out = Path(work)
        for p in pristine.iterdir():
            if p.is_file() and p.suffix in (".c", ".h"):
                shutil.copyfile(p, out/p.name)
        zconf = out/"zconf.h"
        config = zconf.read_text()
        for macro in ("HAVE_UNISTD_H", "HAVE_STDARG_H"):
            marker = "#if " + macro + "-0"
            if config.count(marker) != 1:
                raise SystemExit("Unexpected zlib configuration header: " + macro)
            config = config.replace(marker, "#if 1")
        zconf.write_text(config)
        objects = []
        for name in OBJECTS:
            obj = out/(name+".o")
            subprocess.run([env["CC"], "-O2", "-DHAVE_UNISTD_H=1",
                            "-DHAVE_STDARG_H=1", "-DHAVE_VSNPRINTF=1",
                            "-I"+str(out), "-c", str(out/(name+".c")),
                            "-o", str(obj)], env=env, check=True)
            objects.append(obj)
        lib = out/"libz.a"
        subprocess.run([env["AR"], "rcs", str(lib), *map(str, objects)], env=env, check=True)
        subprocess.run([env["RANLIB"], str(lib)], env=env, check=True)
        smoke = out/"zlib-smoke.c"
        smoke.write_text(SMOKE)
        binary = out/"zlib-smoke"
        subprocess.run([env["CC"], "-O2", "-I"+str(out), str(smoke),
                        str(lib), "-o", str(binary)], env=env, check=True)
        t.check_native(binary)
        sdk = build/"sysroot/usr"
        for name in ("zlib.h", "zconf.h"):
            install(out/name, sdk/"include"/name)
        install(lib, sdk/"lib/libz.a")
        pc = out/"zlib.pc"
        pc.write_text("prefix=/usr\nlibdir=${prefix}/lib\nincludedir=${prefix}/include\n"
                      "Name: zlib\nDescription: zlib compression library\nVersion: 1.3.2\n"
                      "Libs: -L${libdir} -lz\nCflags: -I${includedir}\n".replace("\\$", "$"))
        install(pc, sdk/"lib/pkgconfig/zlib.pc")
        t.stage_files(build, {"usr/bin/zlib-smoke":binary}, [
            (lib, "usr/lib/libz.a"), (out/"zlib.h", "usr/include/zlib.h"),
            (zconf, "usr/include/zconf.h"), (pc, "usr/lib/pkgconfig/zlib.pc")])
    print("Native zlib static link validated; run zlib-smoke in Mirage.")

def main():
    p = argparse.ArgumentParser()
    p.add_argument("sources", type=Path)
    p.add_argument("build", type=Path)
    a = p.parse_args()
    build_zlib(a.sources.resolve(), a.build.resolve())

if __name__ == "__main__":
    main()
