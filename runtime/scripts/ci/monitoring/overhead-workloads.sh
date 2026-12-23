# shellcheck shell=bash
# The workloads of sensor-overhead.sh, shared with ksensor-profile.sh
# (sourced, not run). Each is a /bin/sh script run in a python:3.12-alpine
# guest as root.
# Untimed setup: the compiler, and the C project's sources.
SETUP='apk add --no-cache -q build-base >/dev/null && mkdir -p /root/cproj && cd /root/cproj &&
i=0; while [ $i -lt 240 ]; do
  printf "#include <stdio.h>\n#include <string.h>\nint f%d(const char *s) { char b[64]; int n = 0; snprintf(b, sizeof b, \"%%s-%d\", s); for (size_t k = 0; k < strlen(b); k++) n += b[k] * (int)k; return n; }\n" $i $i > f$i.c
  i=$((i+1)); done &&
{ echo "#include <stdio.h>"; i=0; while [ $i -lt 240 ]; do echo "int f$i(const char *);"; i=$((i+1)); done;
  echo "int main(void) { long t = 0;"; i=0; while [ $i -lt 240 ]; do echo "t += f$i(\"x\");"; i=$((i+1)); done;
  echo "printf(\"%ld\\n\", t); return 0; }"; } > main.c &&
printf "int main(void) { return 0; }\n" > /root/true.c && gcc -O2 -static -o /root/true /root/true.c &&
printf "SRC := \$(wildcard *.c)\nOBJ := \$(SRC:.c=.o)\nprog: \$(OBJ)\n\t\$(CC) -o \$@ \$(OBJ)\n%%.o: %%.c\n\t\$(CC) -O1 -c \$< -o \$@\n" > Makefile && echo setup-ok'
STORM='i=0; while [ $i -lt 2000 ]; do /root/true; i=$((i+1)); done'
REAL='rm -rf /tmp/pyc && python3 -m compileall -q -j 1 -o 0 -d /tmp/pyc /usr/local/lib/python3.12 -f -x "test|idlelib|tkinter|lib2to3" >/dev/null; python3 -c "import subprocess; [subprocess.run([\"true\"]) for _ in range(300)]"'
BUILD='rm -rf /home/cb && cp -r /root/cproj /home/cb && make -s -C /home/cb -j2 >/dev/null && /home/cb/prog >/dev/null'
BUILDTMP='rm -rf /tmp/cb && cp -r /root/cproj /tmp/cb && make -s -C /tmp/cb -j2 >/dev/null && /tmp/cb/prog >/dev/null'
