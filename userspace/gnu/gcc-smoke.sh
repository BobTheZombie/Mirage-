#!/bin/sh
# Run explicitly with Bash inside Mirage, not on the Linux build host.
set -eu
[ "$(uname -s)" = Mirage ] || { echo "Run inside Mirage" >&2; exit 1; }
cd /tmp
mkdir gcc-smoke-work
cd gcc-smoke-work
trap 'cd /tmp; rm -rf gcc-smoke-work' EXIT
cat > hello.c <<'EOF'
#include <stdio.h>
#include <stdlib.h>
#ifndef __MIRAGE__
#error wrong compiler target
#endif
int main(void) {
    volatile unsigned long x=21;
    unsigned char *p=malloc(64);
    if(!p)return 2;
    p[0]=(unsigned char)(x*2);
    printf("native GCC: %u\n",(unsigned)p[0]);
    int result=p[0]!=42;
    free(p);
    return result;
}
EOF
gcc -no-canonical-prefixes --version
as --version
ld --version
gcc -no-canonical-prefixes -E hello.c -o hello.i
gcc -no-canonical-prefixes -O2 -S hello.c -o hello.s
gcc -no-canonical-prefixes -O2 -c hello.c -o hello.o
gcc -no-canonical-prefixes -no-pie hello.o -o hello
readelf -h hello
readelf -l hello
./hello
echo "Mirage native GCC compile/assemble/link/execute PASS"
