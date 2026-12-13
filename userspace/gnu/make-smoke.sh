#!/bin/sh
set -eu
cd /tmp
mkdir make-smoke-work
cd make-smoke-work
trap 'cd /tmp; rm -rf make-smoke-work' EXIT
cat > main.c <<'EOF'
#include <stdio.h>
int main(void){puts("native Make: 42");return 0;}
EOF
cat > Makefile <<'EOF'
CC = gcc
CFLAGS = -O2
ifneq ($(filter output-sync,$(.FEATURES)),)
$(error Native record locking has not been validated)
endif
all: hello
hello: main.o
	$(CC) -no-pie main.o -o hello
main.o: main.c
	$(CC) $(CFLAGS) -c main.c -o main.o
EOF
make --version
make -j1
./hello
make -q
echo "Mirage native Make dependency/compile/link PASS"
