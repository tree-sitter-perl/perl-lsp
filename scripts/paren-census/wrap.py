"""Wrap value operands in parens. usage: wrap.py <perl-lsp> <list> <outdir> ; writes outdir/orig/NNNN.pm and outdir/wrap/NNNN.pm"""
import sys,re,subprocess,os
BIN,LIST,OUT=sys.argv[1:4]
MODE=sys.argv[4] if len(sys.argv)>4 else 'all'
LINE=re.compile(r'^( *)(?:(\w+): )?\((\w+) \[(\d+), (\d+)\] - \[(\d+), (\d+)\]')
SKIP={'autoquoted_bareword','bareword','parenthesized_expression','list_expression','variable_declaration','indirect_object','filehandle','block','ERROR','comment','pod','fat_comma','glob'}
LISTY={'array','hash','parenthesized_expression','list_expression','slice_expression','keyval_expression','array_deref_expression','hash_deref_expression'}
CALLS={'function_call_expression','method_call_expression'}
def parse(path):
    r=subprocess.run([BIN,'--parse',path],capture_output=True)
    nodes=[];stack=[]
    for l in r.stdout.decode('utf8','replace').split('\n'):
        m=LINE.match(l)
        if not m: continue
        d=len(m.group(1))//2
        n={'field':m.group(2),'kind':m.group(3),'s':(int(m.group(4)),int(m.group(5))),'e':(int(m.group(6)),int(m.group(7))),'parent':None}
        while stack and stack[-1][0]>=d: stack.pop()
        if stack: n['parent']=stack[-1][1]
        stack.append((d,n)); nodes.append(n)
    return nodes,r.stdout.count(b'(ERROR')+r.stdout.count(b'(MISSING')
def targets(nodes):
    out=[]
    for n in nodes:
        p=n['parent']
        # A list-context assignment's paren is the list it stores, not a
        # grouping, so its right side is left as written.
        if p and n['field']=='left' and p['kind']=='assignment_expression':
            if n['kind'] in LISTY: p['list']=True
            if n['kind'] in ('variable_declaration','localization_expression'): n['decl_of']=p
        if p and p.get('decl_of') and (n['field']=='variables' or n['kind'] in LISTY): p['decl_of']['list']=True
        if not p or n['kind'] in SKIP or 'heredoc' in n['kind']: continue
        ok=False
        if n['field']=='arguments' and p['kind'] in CALLS: ok=True
        elif p['kind']=='list_expression' and p['field']=='arguments' and p['parent'] and p['parent']['kind'] in CALLS and n['field'] is None: ok=True
        elif n['field']=='right' and p['kind']=='assignment_expression' and not p.get('list'): ok=True
        elif p['kind']=='return_expression' and n['field'] is None: ok=True
        elif n['field'] in('consequent','alternative') and p['kind']=='conditional_expression': ok=True
        if ok and MODE!='all':
            kind=('args' if (n['field']=='arguments' or p['kind']=='list_expression') else 'rhs' if n['field']=='right' else 'ret' if p['kind']=='return_expression' else 'tern')
            ok = kind==MODE
        if ok: out.append(n)
    return out
os.makedirs(OUT+'/orig',exist_ok=True); os.makedirs(OUT+'/wrap',exist_ok=True)
seen=set(); kept=0; wrapped=0; dropped=0
for i,path in enumerate(open(LIST).read().split()):
    rp=os.path.realpath(path)
    if rp in seen: continue
    seen.add(rp)
    try: src=open(path,'rb').read()
    except Exception: continue
    if len(src)>400_000: continue
    nodes,err=parse(path)
    lines=src.split(b'\n'); off=[0]
    for l in lines: off.append(off[-1]+len(l)+1)
    ins=[]
    for n in targets(nodes):
        a=off[n['s'][0]]+n['s'][1]; b=off[n['e'][0]]+n['e'][1]
        t=src[a:b]
        if b'<<' in t or not t.strip() or t.startswith(b'('): continue
        ins.append((a,0,b'(')); ins.append((b,1,b')'))
    # at one offset, closers come before openers; nested openers/closers keep order by construction
    ins.sort(key=lambda x:(x[0],-x[1]))
    out=bytearray(); last=0
    for pos,_,tok in ins:
        out+=src[last:pos]; out+=tok; last=pos
    out+=src[last:]
    name='%05d.pm'%i
    wp=OUT+'/wrap/'+name; open(wp,'wb').write(bytes(out))
    _,err2=parse(wp)
    if err2>err:
        os.remove(wp); dropped+=1; continue
    open(OUT+'/orig/'+name,'wb').write(src); kept+=1; wrapped+=len(ins)//2
    open(OUT+'/'+name+'.where','w').write(path)
print('kept',kept,'dropped (new parse errors)',dropped,'operands wrapped',wrapped)
