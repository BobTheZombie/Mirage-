"""Stage native liblzma and build native bzip2 without executing target programs."""
import argparse
from importlib.machinery import SourceFileLoader
from pathlib import Path
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
t = SourceFileLoader("mirage_compression_toolchain", str(ROOT/"tools/gnu-toolchain.py")).load_module()

LZMA_SMOKE = r"""
#include <lzma.h>
#include <stdio.h>
#include <string.h>
#include <stdint.h>
int main(void) {
    const uint8_t crc_input[] = "123456789";
    puts("liblzma: CRC32");
    fflush(stdout);
    if (lzma_crc32(crc_input,9,0)!=UINT32_C(0xcbf43926)) return 3;
    puts("liblzma: CRC64");
    fflush(stdout);
    if (lzma_crc64(crc_input,9,0)!=UINT64_C(0x995dc9bbdf1939fa)) return 4;
    puts("liblzma: encode/decode");
    fflush(stdout);
    const uint8_t input[] = "Mirage liblzma native round trip";
    uint8_t compressed[512], decoded[512];
    size_t clen=0, inpos=0, outpos=0;
    uint64_t limit=32ULL*1024*1024;
    if (lzma_easy_buffer_encode(0,LZMA_CHECK_CRC64,NULL,input,sizeof input,
                                compressed,&clen,sizeof compressed)!=LZMA_OK)
        return 1;
    if (lzma_stream_buffer_decode(&limit,0,NULL,compressed,&inpos,clen,
                                  decoded,&outpos,sizeof decoded)!=LZMA_OK ||
        inpos!=clen || outpos!=sizeof input || memcmp(input,decoded,sizeof input))
        return 2;
    puts("native liblzma smoke PASS");
    return 0;
}
"""
BZ_SMOKE = r"""
#include <bzlib.h>
#include <stdio.h>
#include <string.h>
int main(void) {
    char input[]="Mirage native bzip2 round trip";
    char compressed[1024], decoded[1024];
    unsigned int clen=sizeof compressed, dlen=sizeof decoded;
    if (BZ2_bzBuffToBuffCompress(compressed,&clen,input,sizeof input,1,0,30)!=BZ_OK)
        return 1;
    if (BZ2_bzBuffToBuffDecompress(decoded,&dlen,compressed,clen,0,0)!=BZ_OK ||
        dlen!=sizeof input || memcmp(input,decoded,sizeof input))
        return 2;
    puts("native libbz2 smoke PASS");
    return 0;
}
"""

def checked_source(sources, name):
    src = sources/name
    if not (src/".mirage-source-sha256").is_file():
        raise SystemExit("Missing verified source tree: "+str(src))
    return src

def install(src, dest):
    dest.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(dir=dest.parent, delete=False) as f:
        tmp = Path(f.name)
    try:
        shutil.copyfile(src,tmp)
        tmp.chmod(0o644)
        tmp.replace(dest)
    finally:
        tmp.unlink(missing_ok=True)

def publish(build, programs, data):
    t.stage_files(build, programs, data)
    for src, dest in data:
        install(src, build/"sysroot"/dest)

def smoke(env, out, name, code, lib, includes):
    source = out/(name+".c")
    source.write_text(code)
    binary = out/name
    subprocess.run([env["CC"],"-O2", *["-I"+str(p) for p in includes],
                    str(source),str(lib),"-o",str(binary)], env=env, check=True)
    t.check_native(binary)
    return binary

def pkgconfig(out, name, description, version, lib):
    pc=out/(name+".pc")
    pc.write_text("prefix=/usr\nlibdir=\x24{prefix}/lib\nincludedir=\x24{prefix}/include\n"
                  f"Name: {name}\nDescription: {description}\nVersion: {version}\n"
                  "Libs: -L\x24{libdir} -l"+lib+"\nCflags: -I\x24{includedir}\n")
    return pc

def stage_xz(sources, build):
    src=checked_source(sources,"xz-5.8.5")
    port=build/"ports/xz"
    # Libtool static archive is normally in .libs. Reject absent build outputs.
    candidates=[port/"src/liblzma/.libs/liblzma.a",port/"src/liblzma/liblzma.a"]
    lib=next((p for p in candidates if p.is_file()),None)
    if lib is None:
        raise SystemExit("Missing native liblzma.a; build gnu-xz first")
    api=src/"src/liblzma/api"
    headers=[api/"lzma.h",*sorted((api/"lzma").glob("*.h"))]
    if len(headers)<2:
        raise SystemExit("Missing liblzma API headers")
    env=t.clean_env()
    t.native_cc(build,env)
    with tempfile.TemporaryDirectory(prefix="native-lzma-",dir=build/"toolchain") as work:
        out=Path(work)
        binary=smoke(env,out,"lzma-smoke",LZMA_SMOKE,lib,[api])
        pc=pkgconfig(out,"liblzma","XZ compression library","5.8.5","lzma")
        xz=port/"src/xz/xz"
        programs={"usr/bin/"+name:xz for name in ("xz","unxz","xzcat","lzma","unlzma","lzcat")}
        programs.update({"usr/bin/xzdec":port/"src/xzdec/xzdec",
                         "usr/bin/lzmadec":port/"src/xzdec/lzmadec",
                         "usr/bin/lzmainfo":port/"src/lzmainfo/lzmainfo",
                         "usr/bin/lzma-smoke":binary})
        data=[(lib,"usr/lib/liblzma.a"),(pc,"usr/lib/pkgconfig/liblzma.pc")]
        data.extend((h,"usr/include/"+str(h.relative_to(api))) for h in headers)
        publish(build,programs,data)

def build_bzip2(sources, build):
    src=checked_source(sources,"bzip2-1.0.8")
    env=t.clean_env()
    t.native_cc(build,env)
    with tempfile.TemporaryDirectory(prefix="native-bzip2-",dir=build/"toolchain") as work:
        out=Path(work)
        objects=[]
        for name in ("blocksort","huffman","crctable","randtable","compress","decompress","bzlib"):
            obj=out/(name+".o")
            subprocess.run([env["CC"],"-O2","-I"+str(src),"-c",str(src/(name+".c")),
                            "-o",str(obj)],env=env,check=True)
            objects.append(obj)
        lib=out/"libbz2.a"
        subprocess.run([env["AR"],"rcs",str(lib),*map(str,objects)],env=env,check=True)
        subprocess.run([env["RANLIB"],str(lib)],env=env,check=True)
        for name in ("bzip2","bzip2recover"):
            subprocess.run([env["CC"],"-O2","-I"+str(src),str(src/(name+".c")),
                            str(lib),"-o",str(out/name)],env=env,check=True)
        binary=smoke(env,out,"bz2-smoke",BZ_SMOKE,lib,[src])
        pc=pkgconfig(out,"bzip2","bzip2 compression library","1.0.8","bz2")
        programs={"usr/bin/"+name:out/"bzip2" for name in ("bzip2","bunzip2","bzcat")}
        programs.update({"usr/bin/bzip2recover":out/"bzip2recover","usr/bin/bz2-smoke":binary})
        publish(build,programs,[(lib,"usr/lib/libbz2.a"),(src/"bzlib.h","usr/include/bzlib.h"),
                                (pc,"usr/lib/pkgconfig/bzip2.pc")])

def main():
    p=argparse.ArgumentParser()
    p.add_argument("package",choices=("xz","bzip2"))
    p.add_argument("sources",type=Path)
    p.add_argument("build",type=Path)
    a=p.parse_args()
    (stage_xz if a.package=="xz" else build_bzip2)(a.sources.resolve(),a.build.resolve())

if __name__=="__main__":
    main()
