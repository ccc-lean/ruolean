#!/bin/bash
# 反組譯 RUOLEAN_DISASM 寫出的機器碼：scripts/jitdis.sh /tmp/ruolean-disasm-<pid>.bin
# （把位元組組成 arm64 目的檔再用 objdump，位移從 0 開始，與 scripts/prof.py --fn 的位移相同）
set -e
b=$1; t=$(mktemp -d)
python3 -c "import sys; d=open(sys.argv[1],'rb').read(); print('.text'); [print('.byte '+','.join(str(x) for x in d[i:i+16])) for i in range(0,len(d),16)]" "$b" > $t/a.s
cc -c -arch arm64 $t/a.s -o $t/a.o
objdump -d --no-show-raw-insn $t/a.o | tail -n +7
rm -rf $t
