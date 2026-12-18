#!/usr/bin/env python3
"""Compare an installed WildStar 16042 folder with tests/fingerprint-16042.tsv.
usage: python3 -I tests/compare_fingerprint.py <install folder> tests/fingerprint-16042.tsv
Checks every row (size + sha256), mtime (whole seconds) for every row except *.archive, Patch/Patch.index,
Bootstrap/Bootstrap.index and Wildstar.exe, and that no extra files exist. Prints RESULT PASS / FAIL (exit 0 / 1).
"""
import sys, os, hashlib
root = sys.argv[1]; fp = sys.argv[2]
exempt_suffix = ('.archive',)
exempt = {'Patch/Patch.index','Bootstrap/Bootstrap.index','Wildstar.exe'}
rows=[]
for line in open(fp):
    if line.startswith('#') or not line.strip(): continue
    p,size,mt,sha = line.rstrip('\n').split('\t')
    rows.append((p,int(size),int(mt),sha))
bad=[]; mt_ok=0; mt_checked=0
seen=set()
for p,size,mt,sha in rows:
    f=os.path.join(root,p)
    seen.add(p)
    if not os.path.isfile(f): bad.append(('missing',p)); continue
    st=os.stat(f)
    if st.st_size!=size: bad.append(('size',p,st.st_size,size)); continue
    h=hashlib.sha256()
    with open(f,'rb') as fh:
        while True:
            b=fh.read(8<<20)
            if not b: break
            h.update(b)
    if h.hexdigest()!=sha: bad.append(('sha',p)); continue
    if not (p.endswith(exempt_suffix) or p in exempt):
        mt_checked+=1
        if int(st.st_mtime)==mt: mt_ok+=1
        else: bad.append(('mtime',p,int(st.st_mtime),mt))
extra=[]
for d,_,fs in os.walk(root):
    for x in fs:
        rel=os.path.relpath(os.path.join(d,x),root)
        if rel not in seen: extra.append(rel)
print(f"rows={len(rows)} content-identical={len(rows)-len([b for b in bad if b[0] in('missing','size','sha')])} mtime_checked={mt_checked} mtime_ok={mt_ok} extra_files={extra}")
for b in bad: print("MISMATCH",b)
ok = not bad and not extra
print("RESULT", "PASS" if ok else "FAIL")
sys.exit(0 if ok else 1)
