#!/usr/bin/env python3
"""彙總 `RUOLEAN_PROF=1` 的取樣（v1.45）。

用法：scripts/prof.py <prof 檔> [perf map] [--fn 名稱子字串] [--top N]
- 沒有 --fn：依函式彙總（JIT 函式從 perf map、ruolean 執行檔的函式從 nm 對應）。
- 有 --fn：列出符合的函式中最熱的指令位址（執行檔的函式附上 objdump 的反組譯）。
"""
import sys, bisect, subprocess, collections, os, re

args = sys.argv[1:]
fn = None; top = 40
if '--fn' in args:
    i = args.index('--fn'); fn = args[i + 1]; del args[i:i + 2]
if '--top' in args:
    i = args.index('--top'); top = int(args[i + 1]); del args[i:i + 2]
prof = args[0]; pmap = args[1] if len(args) > 1 else None
binary = os.environ.get('RUOLEAN_BIN', os.path.join(os.path.dirname(__file__), '..', 'target', 'release', 'ruolean'))

lines = open(prof).read().split('\n')
start_rt = int(lines[0].split()[0], 16)
samples = []; dsym = {}
for l in lines[1:]:
    p = l.split()
    if not p: continue
    samples.append((int(p[0], 16), int(p[1])))
    if len(p) > 2: dsym[int(p[0], 16)] = p[2]
total = sum(c for _, c in samples)

syms = []
for l in subprocess.run(['nm', '-n', binary], capture_output=True, text=True).stdout.split('\n'):
    p = l.split()
    if len(p) == 3 and p[1] in 'tT':
        syms.append((int(p[0], 16), p[2]))
start_nm = next(a for a, n in syms if n.endswith('7ruolean4prof5start') or 'prof5start' in n)
slide = start_rt - start_nm
sstarts = [a + slide for a, _ in syms]

jit = []
if pmap:
    for l in open(pmap):
        a, n, name = l.rstrip('\n').split(' ', 2)
        jit.append((int(a, 16), int(n, 16), name))
    jit.sort()
jstarts = [e[0] for e in jit]

def where(pc):
    if pc in dsym:
        return dsym[pc], 0, None
    j = bisect.bisect_right(jstarts, pc) - 1
    if j >= 0 and pc < jit[j][0] + jit[j][1]:
        return 'JIT ' + jit[j][2], pc - jit[j][0], None
    k = bisect.bisect_right(sstarts, pc) - 1
    if k >= 0 and k + 1 < len(sstarts) and pc < sstarts[k + 1]:
        return syms[k][1], pc - sstarts[k], syms[k][0] + (pc - sstarts[k])
    return '?', 0, None

agg = collections.Counter(); per = collections.Counter(); file_addr = {}
for pc, c in samples:
    name, off, fa = where(pc)
    agg[name] += c
    if fn and fn in name:
        per[(name, off)] += c
        if fa is not None:
            file_addr[(name, off)] = fa
print(f'total {total}')
if not fn:
    for k, v in agg.most_common(top):
        print(f'{v:7} {100 * v / total:5.1f}% {k[:120]}')
    sys.exit()
sub = sum(per.values())
print(f'{fn}: {sub} 個樣本（{100 * sub / max(total, 1):.1f}%）')
for (name, off), v in per.most_common(top):
    extra = ''
    fa = file_addr.get((name, off))
    if fa is not None:
        d = subprocess.run(['objdump', '-d', '--no-show-raw-insn', f'--start-address={fa}', f'--stop-address={fa + 4}', binary], capture_output=True, text=True).stdout.strip().split('\n')[-1]
        extra = re.sub(r'^\s*[0-9a-f]+:\s*', '', d)
    print(f'{v:7} {100 * v / sub:5.1f}%  +{off:<6} {extra:50} {name[:60]}')
