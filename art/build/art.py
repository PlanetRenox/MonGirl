from math import *
lerp=lambda a,b,t:(a[0]+(b[0]-a[0])*t,a[1]+(b[1]-a[1])*t)
dist=lambda a,b:hypot(a[0]-b[0],a[1]-b[1])
# head frame: u along the eye line, v down the face, origin between the eyes
H=lambda u,v:(356+.9285*u+.3714*v,100-.3714*u+.9285*v)
Hs=lambda *p:[H(*q) for q in p]

def segs(p,closed=False):
    "centripetal Catmull-Rom through p as cubic beziers"
    n=len(p)
    if n==2: return [(p[0],lerp(p[0],p[1],1/3),lerp(p[0],p[1],2/3),p[1])]
    out=[]
    for i in range(n if closed else n-1):
        g=lambda j:p[j%n] if closed else (p[j] if 0<=j<n else None)
        a,b,c,d=g(i-1),g(i),g(i+1),g(i+2)
        e=max(dist(b,c),1e-6)
        def ctl(o,m,q):  # control next to m, heading to q, o on the other side
            f=max(dist(o,m),1e-6);r,s=sqrt(f),sqrt(e)
            return tuple((f*q[k]-e*o[k]+(2*f+3*r*s+e)*m[k])/(3*r*(r+s)) for k in(0,1))
        B=ctl(a,b,c) if a else None;C=ctl(d,c,b) if d else None
        if not B: q=lerp(c,C,1.5);B=lerp(b,q,2/3)
        if not C: q=lerp(b,B,1.5);C=lerp(c,q,2/3)
        out.append((b,B,C,c))
    return out
def bz(s,t):
    u=1-t
    return tuple(u*u*u*s[0][k]+3*u*u*t*s[1][k]+3*u*t*t*s[2][k]+t*t*t*s[3][k] for k in(0,1))
def samp(p,n=40):
    "n+1 points evenly spaced along the spline through p"
    q=[bz(s,i/12) for s in segs(p) for i in range(12)]+[p[-1]]
    a=[0]
    for i in range(1,len(q)): a.append(a[-1]+dist(q[i],q[i-1]))
    out=[];j=0
    for i in range(n+1):
        t=a[-1]*i/n
        while j<len(a)-2 and a[j+1]<t: j+=1
        out.append(lerp(q[j],q[j+1],(t-a[j])/max(a[j+1]-a[j],1e-9)))
    return out
length=lambda p:sum(dist(a,b) for a,b in zip(*(lambda s:(s,s[1:]))(samp(p,24))))

def num(v):
    s=('%.1f'%(v/10)).rstrip('0').rstrip('.')
    s={'-0':'0','':'0'}.get(s,s)
    return s.replace('0.','.',1) if s.startswith(('0.','-0.')) else s
def dstr(S,z=True):
    q=lambda p:(round(p[0]*10),round(p[1]*10))
    c=q(S[0][0]);o='M'+num(c[0])+' '+num(c[1])
    for s in S:
        e=[]
        for p in map(q,s[1:]): e+=[p[0]-c[0],p[1]-c[1]]
        if s[1]==s[0] and s[2]==s[3]: o+='l';e=e[-2:]
        else: o+='c'
        t=''
        for v in e: w=num(v);t+=(' ' if t and w[0]!='-' else '')+w
        o+=t;c=q(s[3])
    return o+('z' if z else '')
line=lambda a,b:(a,a,b,b)
def D(*runs,z=True):
    "closed outline from smooth runs; corners where runs meet"
    S=[];e=None
    for r in runs:
        if e and dist(e,r[0])>.05: S.append(line(e,r[0]))
        S+=[line(*r)] if len(r)==2 else segs(r)
        e=r[-1]
    if z and dist(e,runs[0][0])>.05: S.append(line(e,runs[0][0]))
    return dstr(S,z)
blob=lambda p:dstr(segs(p,True))
def prof(w,t):
    if not isinstance(w,(tuple,list)): return w*sin(pi*min(max(t,.04),.96))**.6
    x=t*(len(w)-1);i=min(int(x),len(w)-2);f=x-i
    return w[i]+(w[i+1]-w[i])*(f*f*(3-2*f))
def brush(p,w=1,n=0):
    "tapered ink stroke along the spline through p, as a filled outline"
    n=n or max(4,min(14,int(length(p)/14)+3));s=samp(p,n);A=[];B=[]
    for i in range(n+1):
        a,b=s[max(i-1,0)],s[min(i+1,n)];l=dist(a,b) or 1;h=prof(w,i/n)/2
        x,y=(a[1]-b[1])/l*h,(b[0]-a[0])/l*h
        A.append((s[i][0]+x,s[i][1]+y));B.append((s[i][0]-x,s[i][1]-y))
    return D(A,B[::-1])
def el(d,fill=None,f=None,o=None,**k):
    a=''.join(f' {n.replace("_","-")}="{v}"' for n,v in k.items())
    return '<path'+(f' fill="{fill}"' if fill else '')+(f' filter="url(#{f})"' if f else '')+(f' opacity="{o}"' if o else '')+a+f' d="{d}"/>\n'
class Lock:
    "hair lock: left and right edges from root to a shared tip"
    def __init__(s,L,R): s.L,s.R=L,R;s.l,s.r=samp(L),samp(R)
    def at(s,a,t):
        x=min(max(t,0),1)*40;i=min(int(x),39)
        return lerp(lerp(s.l[i],s.l[i+1],x-i),lerp(s.r[i],s.r[i+1],x-i),a)
    def run(s,a,t0,t1,n=6,b=None): return [s.at(a+((b if b is not None else a)-a)*i/n,t0+(t1-t0)*i/n) for i in range(n+1)]
    def d(s): return D(s.L,s.R[::-1])
    def fill(s,c): return el(s.d(),c)
    def ink(s,c=None,w=1.3,l=0,r=0,wt=.5):
        return ''.join(el(brush(s.run(a,t,1,8),(w*.45,w,w,w*wt)),c) for a,t in((0,l),(1,r)) if t is not None)
    def streak(s,a,t0,t1,w,c,f=None,o=None,b=None): return el(brush(s.run(a,t0,t1,6,b),w),c,f,o)
    def side(s,a,b,t0,c,f=None,o=None):
        "shade between a and b across the lock; it opens from a point, never a square edge"
        T=[t0+(1-t0)*i/8 for i in range(9)];g=[min(1,i/8*2.4)**.8 for i in range(9)];l=a<.5
        m=[s.at(a if l else b+(a-b)*k,t) for k,t in zip(g,T)];n=[s.at(a+(b-a)*k if l else b,t) for k,t in zip(g,T)]
        return el(D(m,n[::-1]),c,f,o)
import re as _re
def pack(s):
    "merge neighbouring blurred paths into one filtered group, so a renderer blurs once"
    out=[];cur=None;buf=[]
    def flush():
        nonlocal cur,buf
        if not buf: return
        if len(buf)==1: out.append(buf[0][0])
        else: out.append(f'<g filter="url(#{cur[0]})">\n'+''.join(b[1] for b in buf)+'</g>\n')
        cur,buf=None,[]
    for l in s.splitlines(True):
        m=_re.match(r'<path[^>]* filter="url\(#(b[0-4])\)"[^>]*/>\n$',l)
        if m:
            if cur!=(m[1],): flush();cur=(m[1],)
            buf.append((l,l.replace(f' filter="url(#{m[1]})"','')))
        else: flush();out.append(l)
    flush();return ''.join(out)
