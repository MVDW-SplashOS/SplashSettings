#!/usr/bin/env python3
"""The partition mover in a VM of the whole system, on a disk made here.
   QEMU=.../qemu partitions.py IMAGEDIR WORKDIR live|start|cut|udisks|halfway     (each about a boot or three)"""
import re,sys,os,json,time,subprocess as sp,hashlib,random
from pathlib import Path
sys.path.insert(0,os.path.expanduser('~/SplashOS/SplashShell/tests/e2e')); import vm as V
IMG,W,WHAT=Path(sys.argv[1]),Path(sys.argv[2]),sys.argv[3]; W.mkdir(parents=True,exist_ok=True)
M=1<<20; DISK=W/'disk.img'
def sh(*a,**k): return sp.run(a,check=True,capture_output=True,text=True,**k).stdout
def make():
    if DISK.exists(): DISK.unlink()
    with DISK.open('wb') as f: f.truncate(4096*M)
    layout=[('debian',1,1000,'ext4'),('splashos-data',1001,900,'ext4'),('SplashBootloader',1901,64,'ext4'),('btr',2100,300,'btrfs'),('FATTY',2500,200,'vfat')]
    sp.run(['sfdisk',DISK],input='label: gpt\n'+''.join(f'start={o}MiB, size={s}MiB, name={n}\n' for n,o,s,_ in layout),text=True,check=True,capture_output=True)
    src=W/'src'; src.mkdir(exist_ok=True); r=random.Random(5)
    for i in range(30): (src/f'f{i}').write_bytes(r.randbytes(r.randrange(1,5*M)))
    for n,o,s,fs in layout:
        t=W/'fs.img'; t.unlink(missing_ok=True); t.open('wb').truncate(s*M)
        if fs=='ext4': sh('mkfs.ext4','-q','-L',n,*(['-d',str(src)] if n=='debian' else []),str(t))
        elif fs=='btrfs': sh('mkfs.btrfs','-q','-L',n,'-r',str(src),str(t))
        else: sh('mkfs.vfat','-F','32','-n',n,str(t))
        sh('dd',f'if={t}',f'of={DISK}','bs=1M',f'seek={o}','conv=notrunc,sparse'); t.unlink()
def table():
    t=json.loads(sh('sfdisk','-J',str(DISK)))['partitiontable']['partitions']
    return {int(p['node'].rsplit('img',1)[1]):(p['start']*512//M,p['size']*512//M) for p in t}
B='/org/freedesktop/UDisks2/block_devices/vdb'
def boot(new=True):
    V.Vm.CMDLINE=V.Vm.CMDLINE.replace('fsck.mode=skip','fsck.mode=auto'); v=V.Vm(str(IMG/'root.sqfs'),IMG/'vmlinuz',IMG/'initramfs.img',W,data=DISK,share=(W/'share' if WHAT=='udisks' else None),cpus=5,memory='3072'); v.start(); return v
def pump(v):
    try: v.shell._pump(.05)
    except OSError: time.sleep(.05)
def moved(t=400):
    # it restarts by itself when all is done: that ends this one
    v=boot(); v.qmp.execute('set-action',reboot='shutdown')
    # (a console that nobody reads stops the guest)
    end=time.time()+t
    while v.alive() and time.time()<end: pump(v)
    if not v.alive(): check('it restarted by itself',True)
    else: check('it restarted by itself',False); v.qmp.screenshot().save_png(W/'stuck.png'); v.stop()
    return ready(boot())
def ready(v,t=400):
    v.shell.wait_ready(t); r=v.shell.run
    V.wait_for(lambda: 'mounted' in v.shell.out('systemctl is-active var.mount >/dev/null && echo mounted'),200,2,'/var')
    v.shell.run('systemctl start udisks2; udevadm settle',90); return v
def plan(v,then):
    now=table(); order=sorted(now.items(),key=lambda x:x[1][0])
    p=lambda n,o,s:[f'{B}{n}',o*M,s*M]
    return json.dumps({'disk':B,'size':4096*M,'now':[p(n,*w) for n,w in order],'then':[p(n,*w) for n,w in then.items()]})
def apply(v,then,t=300):
    v.shell.run('sync'); v.shell.write_file('/tmp/plan',plan(v,then)); rc,out=v.shell.run('splash-disks apply "$(cat /tmp/plan)" | grep -v PROGRESS',t); print('  apply:',out.strip()); return out
fails=[]
def check(what,ok,extra=''):
    print(('ok   ' if ok else 'FAIL ')+what,extra,flush=True); ok or fails.append(what)
def sums(v,dev,typ,opts=''):
    v.shell.run(f'mkdir -p /tmp/m; mount -t {typ} {opts} {dev} /tmp/m'); o=v.shell.out('cd /tmp/m && find . -type f | sort | xargs md5sum | md5sum',90); v.shell.run('cd /; umount /tmp/m'); return o
def fsck(n):
    o,s=table()[n]; t=W/'chk.img'; sh('dd',f'if={DISK}',f'of={t}','bs=1M',f'skip={o}',f'count={s}','conv=sparse')
    kind=sh('blkid','-p','-s','TYPE','-o','value',str(t)).strip()
    sp.run(['e2fsck','-p',str(t)],capture_output=True) if kind=='ext4' else 0      # (the journal of one that was in use)
    r=sp.run({'ext4':['e2fsck','-fn'],'btrfs':['btrfs','check'],'vfat':['fsck.vfat','-n']}[kind]+[str(t)],capture_output=True,text=True); size=None
    if kind=='ext4': size=[int(l.split(':')[1])*4 // 1024 for l in sh('dumpe2fs','-h',str(t)).splitlines() if l.startswith('Block count')][0]
    t.unlink(); return r.returncode==0,(r.stdout+r.stderr)[-300:] if r.returncode else '',size
def finish(v):
    v.shell.run('sync'); v.stop(); time.sleep(1)

import functools; print=functools.partial(print,flush=True)
if WHAT=='udisks': SHARE=W/'share'; SHARE.mkdir(exist_ok=True); import shutil; shutil.copy(os.environ['DISKS_LIVE'],SHARE/'disks_live')
make(); t0=time.time(); v=ready(boot()); print(f'booted in {time.time()-t0:.0f} s')
check('the service ran',v.shell.out('systemctl is-active splash-disks.service').strip()=='active',v.shell.out('systemctl show splash-disks var.mount -p Id -p ActiveEnterTimestampMonotonic -p Result').replace('\n',' '))
if WHAT=='udisks':
    # the steps of the page against the real udisks (tests/disks_live.rs), and the page itself for a user who logged in
    v.shell.run('mkdir -p /tmp/s; mount -t 9p -o trans=virtio splashe2e /tmp/s; cp /tmp/s/disks_live /tmp/; modprobe loop')
    T='other_sizes_ext4','other_sizes_ext4_mbr','other_sizes_btrfs','a_disk_from_start_to_end'
    v.shell.run('for t in '+' '.join(T)+'; do timeout 500 /tmp/disks_live --ignored --nocapture --exact $t > /tmp/$t.log 2>&1 & done; wait',520)
    for t in T: o=v.shell.out(f'tail -c 1500 /tmp/{t}.log'); check(t,'1 passed' in o,'' if '1 passed' in o else o)
    print(v.shell.out('pkaction --verbose --action-id com.splashos.disks.usage; pkaction --verbose --action-id com.splashos.disks.apply | head -9'))
    V.wait_for(lambda: v.shell.ok("pgrep -u greeter -f 'splash-shell --greeter'"),200,2,'the login screen'); time.sleep(25)
    v.qmp.type_text('splash\n'); V.wait_for(lambda: v.shell.ok('pgrep -u splash -x wayfire'),120,2,'the desktop'); time.sleep(30)
    v.shell.write_file('/tmp/go',"""P=$(pgrep -n -u splash -f '^(/usr/bin/)?splash-shell$'); E=$(tr '\\0' '\\n' < /proc/$P/environ | grep -E '^(XDG|WAY|DBUS|HOME|PATH|USER|LANG)' | tr '\\n' ' ')
su -s /bin/bash splash -c "env $E systemd-run --user -q splash-settings disks" """)
    print(v.shell.run('bash /tmp/go',60)); time.sleep(40); v.qmp.screenshot().save_png(W/'page.png'); print(v.shell.out('journalctl -b --no-pager | grep -iE "pkexec|splash-disks" | tail -5'))
    finish(v)
elif WHAT=='halfway':
    # the journal cannot be written any more, in the middle of a copy
    v.shell.run('mkdir -p /tmp/m; mount /dev/vdb5 /tmp/m; for i in $(seq 18); do head -c 9000000 /dev/urandom > /tmp/m/f$i; done; umount /tmp/m',60); a=sums(v,'/dev/vdb5','vfat')
    v.shell.run('S=/run/splash-disks/store/splashos; (until [ -e $S/partitions.json ]; do :; done; until mkdir $S/partitions.json.tmp; do :; done) 2>/dev/null &')
    check('it stops',' not done' in apply(v,{5:(2520,200)})); check('nobody can mount half a volume',not v.shell.ok('test -e /dev/vdb5'),v.shell.out('ls /dev/vdb*').replace('\n',' '))
    v.shell.run('mount /dev/vdb3 /tmp/m; rmdir /tmp/m/splashos/partitions.json.tmp; umount /tmp/m'); finish(v); check('the old place in the table',table()[5]==(2500,200))
    v=moved()
    check('files',a==sums(v,'/dev/vdb5','vfat')); finish(v); check('the new place',table()[5]==(2520,200)); check('file system',*fsck(5)[:2])
elif WHAT=='live':
    print(v.shell.out('splash-disks usage'))
    v.shell.run('mkdir -p /tmp/m; mount /dev/vdb5 /tmp/m; for i in 1 2 3 4 5 6 7 8; do head -c 9000000 /dev/urandom > /tmp/m/f$i; done; umount /tmp/m',60)
    a,b,c=sums(v,'/dev/vdb4','btrfs'),sums(v,'/dev/vdb5','vfat'),sums(v,'/dev/vdb1','ext4','-o ro')
    # btrfs over itself to the front and larger, FAT over itself to the back, ext4 smaller
    check('live plan','DONE' in apply(v,{1:(1,500),4:(1970,600),5:(2600,200)}))
    check('the kernel knows',v.shell.out('cat /sys/class/block/vdb4/start').strip()==str(1970*2048))
    check('btrfs files',a==sums(v,'/dev/vdb4','btrfs')); check('FAT files',b==sums(v,'/dev/vdb5','vfat')); check('ext4 files',c==sums(v,'/dev/vdb1','ext4','-o ro'))
    check('back, larger, at once','DONE' in apply(v,{4:(2000,310),1:(1,1000),5:(2400,200)}))
    check('btrfs files again',a==sums(v,'/dev/vdb4','btrfs')); check('FAT files again',b==sums(v,'/dev/vdb5','vfat'))
    v.shell.run('mkdir -p /run/media/splash/x; mount /dev/vdb5 /run/media/splash/x'); check('mounted: refused','in use' in apply(v,{5:(2700,200)})); v.shell.run('umount /run/media/splash/x')
    check('the boot manager: refused','cannot be changed' in apply(v,{3:(1920,64)})); check('over another: refused','no room' in apply(v,{5:(2200,200)}))
    check('no journal left',v.shell.run('mount /dev/vdb3 /tmp/m; ls /tmp/m/splashos; umount /tmp/m')[1].strip()=='')
    print(v.shell.out('systemctl --failed --no-legend; journalctl -b -u splash-disks --no-pager | tail -5'))
    finish(v); check('table',table()=={1:(1,1000),2:(1001,900),3:(1901,64),4:(2000,310),5:(2400,200)},table())
    for n in (1,4,5): check(f'file system {n}',*fsck(n)[:2])
else:
    v.shell.run('mkdir -p /var/keep; for i in $(seq 40); do head -c 9000000 /dev/urandom > /var/keep/f$i; done; cd /var/keep; md5sum f* > sums; cd /; sync',200)
    check('scheduled','SCHEDULED' in apply(v,{1:(1,400),2:(401,1500)}))
    check('the page can see it','Your Files' in v.shell.out('cat /run/splash-disks/scheduled')); check('only one','not done yet' in apply(v,{5:(2700,200)}))
    check('cancelled',v.shell.run('splash-disks cancel; test ! -e /run/splash-disks/scheduled')[0]==0)
    apply(v,{1:(1,400),2:(401,1500)}); finish(v)
    bm=f'{DISK}?offset={1901*M}'
    journal=lambda: sp.run(['debugfs','-c','-R','cat /splashos/partitions.json',bm],capture_output=True,text=True).stdout
    check('the journal is there','"at":0' in journal())
    if WHAT=='cut':
        # the plug is pulled while /var is copied, more than once
        for wait in (1,2,3):
            v=boot(); seen=None; end=time.time()+300
            while time.time()<end:
                # (the raw blocks: the newest journal may only be in the log of the ext4)
                pump(v)
                with DISK.open('rb') as f: f.seek(1901*M); raw=f.read(64*M)
                at=[(int(a),int(d)) for a,d in re.findall(rb'{"at":(\d+),"back":null,"before":[][\d,]+,"disk":"[^"]*","done":(\d+)',raw)]
                best=max(at,default=(0,0))
                if best[1]>=wait*200*M: seen=(best[0],best[1]//M); break
                time.sleep(.03)
            v.proc.kill(); v.proc.wait(); print('  cut at',seen,flush=True); check(f'cut {wait} in the copy',seen is not None)
            if not seen: break
    v=moved()
    check('result ok',v.shell.out('cat /run/splash-disks/result').strip()=='ok',v.shell.out('cat /run/splash-disks/result'))
    check('files in /var',v.shell.run('cd /var/keep && md5sum -c --quiet sums',90)[0]==0); print(v.shell.out('df -h /var; systemctl --failed --no-legend; systemctl show splash-disks -p ExecMainStatus -p ActiveEnterTimestampMonotonic -p InactiveExitTimestampMonotonic'))
    finish(v); check('table',table()[1]==(1,400) and table()[2]==(401,1500),table()); check('journal gone','ops' not in journal())
    for n,s in ((1,400),(2,1500)): r=fsck(n); check(f'file system {n}',r[0] and r[2]==s,r)
print('FAILED: '+', '.join(fails) if fails else 'ALL OK'); sys.exit(bool(fails))
