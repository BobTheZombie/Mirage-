#!/bin/sh
set -eu
cd /tmp
mkdir cxx-smoke-work
cd cxx-smoke-work
trap 'cd /tmp; rm -rf cxx-smoke-work' EXIT
cat > main.cc <<'EOF'
#include <string>
#include <vector>
#include <stdio.h>
static std::string greeting("Mirage");
int main(){
    std::vector<int> v(3,14);
    if(greeting!="Mirage"||v[0]+v[1]+v[2]!=42)return 1;
    puts("native C++: 42");
}
EOF
g++ --version
g++ -specs=/usr/lib/mirage/cxx.specs -fno-exceptions -fno-rtti -O2 -c main.cc -o main.o
g++ -specs=/usr/lib/mirage/cxx.specs -no-pie main.o -o main
readelf -h main
./main
echo "Mirage native C++ static compile/link/execute PASS"
