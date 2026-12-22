#!/usr/bin/env python3
"""Big text files: 8 processes each read, wait, change their own line, save by rename.
big.py <watched dir> <MB>"""
import os,sys,time
d,mb=sys.argv[1],int(sys.argv[2]); f=f"{d}/big{mb}.txt"
n=mb*(1<<20)//64; open(f+"~","w").write("".join(f"{i:08d} "+"x"*54+"\n" for i in range(n-2))); os.rename(f+"~",f); time.sleep(3)
t=time.time(); kids=[]
for w in range(8):
    if (p:=os.fork())==0:
        L=open(f).read().split("\n"); time.sleep(.5+.05*w); L[(w*2+1)*n//17]+=f" EDIT-{w}-"
        open(f"{f}.{w}","w").write("\n".join(L)); os.rename(f"{f}.{w}",f); os._exit(0)
    kids.append(p)
for p in kids: os.waitpid(p,0)
a=time.time()
while time.time()-a<20:
    s=open(f).read(); lost=[w for w in range(8) if f"EDIT-{w}-" not in s]
    if not lost: break
    time.sleep(.05)
print(f"{mb} MB: LOST {len(lost)} of 8, settled {(time.time()-a)*1e3:.0f} ms after the last save")
