import gzip, io, os, re, subprocess, sys, urllib.request
base='http://archive.ubuntu.com/ubuntu/'
stanzas=[]
for pocket in ('noble','noble-updates'):
    for comp in ('main','universe'):
        url=f'{base}dists/{pocket}/{comp}/binary-amd64/Packages.gz'
        try:
            data=gzip.decompress(urllib.request.urlopen(url,timeout=60).read()).decode('utf-8','replace')
        except Exception as e:
            print('skip',url,e); continue
        for st in data.split('\n\n'):
            if not st.strip(): continue
            d={}
            for line in st.splitlines():
                if line[:1] in (' ','\t'): continue
                if ':' in line:
                    k,v=line.split(':',1); d[k.strip()]=v.strip()
            if 'Package' in d: stanzas.append(d)
pkgs={}
for d in stanzas:
    p=d['Package']
    if p not in pkgs: pkgs[p]=d
names='''libglib2.0-0t64 libnspr4 libnss3 libdbus-1-3 libatk1.0-0t64 libatk-bridge2.0-0t64 libatspi2.0-0t64 libgbm1 libdrm2 libx11-6 libxcb1 libxcomposite1 libxdamage1 libxext6 libxfixes3 libxrandr2 libxkbcommon0 libasound2t64 libcups2t64 libcairo2 libpango-1.0-0 libx11-xcb1 libxcb-dri3-0 libxshmfence1 libwayland-client0 libwayland-server0 libpcre2-8-0 libffi8 libselinux1 libmount1 libblkid1 libuuid1 libsystemd0 libcap2 libgcrypt20 libgpg-error0 liblzma5 libzstd1 liblz4-1 libbsd0 libmd0 libxau6 libxdmcp6 libexpat1 libpng16-16t64 libfontconfig1 libfreetype6 libbrotli1 libgraphite2-3 libharfbuzz0b libpixman-1-0 libxrender1 libxcb-render0 libxcb-shm0 libfribidi0 libthai0 libdatrie1 libpixman-1-0 libxcb-glx0 libxcb-present0 libxcb-sync1 libxcb-xfixes0 libxi6 libxcb-randr0'''.split()
root='artifacts/sysroot'; os.makedirs(root,exist_ok=True); cache='artifacts/debs'; os.makedirs(cache,exist_ok=True)
missing=[]; got=0
for n in dict.fromkeys(names):
    d=pkgs.get(n)
    if not d: missing.append(n); continue
    fn=d.get('Filename'); 
    if not fn: continue
    out=os.path.join(cache,os.path.basename(fn))
    if not os.path.exists(out):
        try: urllib.request.urlretrieve(base+fn,out)
        except Exception as e: print('dlfail',n,e); continue
    r=subprocess.run(['dpkg-deb','-x',out,root],capture_output=True,text=True)
    if r.returncode: print('xfail',n,r.stderr.strip()[:100])
    else: got+=1
print('extracted',got,'missing-names',missing)
