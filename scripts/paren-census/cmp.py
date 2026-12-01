import sys,os,json,glob,collections,re
D=sys.argv[1]
def load(sub):
    m={}
    for w in glob.glob(D+'/dump-'+sub+'/*.where'):
        m[os.path.basename(open(w).read().strip())]=glob.glob(w[:-6]+'.*.json')[0]
    return m
def is_span(x): return isinstance(x,dict) and set(x)=={'start','end'}
def is_point(x): return isinstance(x,dict) and set(x)=={'row','column'}
def strip(x):
    if is_span(x) or is_point(x): return '@'
    if isinstance(x,dict):
        if set(x)=={'Name'} and isinstance(x['Name'],str): return {'Name':x['Name'].replace('(','').replace(')','')}
        return {k:(v.replace('(','').replace(')','') if k=='var_text' and isinstance(v,str) else strip(v)) for k,v in x.items() if k not in('span','selection_span','name_span','in_force','body_span')}
    if isinstance(x,list): return [strip(v) for v in x]
    return x
def proj(j):
    a=j['analysis']; out={}
    sy=a['symbols']['symbols']
    out['symbols']=[json.dumps(strip(s),sort_keys=True) for s in sy]
    rf=a['refs']; rf=rf['refs'] if isinstance(rf,dict) else rf
    out['refs']=[json.dumps(strip(r),sort_keys=True) for r in rf]
    ans={}
    for k,v in j['answers']:
        ks=json.dumps(k,sort_keys=True)
        if '"row"' in ks: continue
        ans[ks]=json.dumps(strip(v),sort_keys=True)
    out['answers']=ans
    for key in ('call_bindings','packages','export','export_ok','imports','key_writes','type_provenance'):
        if key in a: out[key]=json.dumps(strip(a[key]),sort_keys=True)
    return out
A,B=load('orig'),load('wrap'); nd=0; kinds=collections.Counter(); ex=collections.defaultdict(list)
for name in sorted(A):
    if name not in B: continue
    ja=json.load(open(A[name])); pa,pb=proj(ja),proj(json.load(open(B[name]))); diff=False
    syms=ja['analysis']['symbols']['symbols']
    def nm(q):
        m=re.search(r'"(?:Lexical|Symbol|SymbolReturnArm|SymbolEffects)": (\d+)',q)
        if m and int(m.group(1))<len(syms):
            s=syms[int(m.group(1))]; return ' <%s line %d>'%(s['name'],s['span']['start']['row']+1)
        return ''
    for key in pa:
        if pa[key]==pb.get(key): continue
        diff=True
        if key=='answers':
            for q in set(pa[key])|set(pb[key]):
                x,y=pa[key].get(q),pb[key].get(q)
                if x!=y:
                    k='answer:'+re.sub(r'\d+','N',q)[:40]; kinds[k]+=1
                    if len(ex[k])<6: ex[k].append((name,q+nm(q),x,y))
        elif key in('symbols','refs'):
            la,lb=pa[key],pb[key]
            if len(la)!=len(lb):
                k=key+':count'; kinds[k]+=1
                if len(ex[k])<6:
                    ca,cb=collections.Counter(la),collections.Counter(lb)
                    ex[k].append((name,'',list((ca-cb).elements())[:2],list((cb-ca).elements())[:2]))
            else:
                for i,(x,y) in enumerate(zip(la,lb)):
                    if x!=y:
                        jx,jy=json.loads(x),json.loads(y)
                        fields=[f for f in set(jx)|set(jy) if jx.get(f)!=jy.get(f)]
                        k=key+':'+','.join(sorted(fields)); kinds[k]+=1
                        if len(ex[k])<6: ex[k].append((name,'%s %s'%(i,jx.get('name') or jx.get('target_name')),{f:jx.get(f) for f in fields},{f:jy.get(f) for f in fields}))
        else:
            kinds[key]+=1
            if len(ex[key])<4: ex[key].append((name,'',pa[key][:300],pb[key][:300]))
    nd+=diff
print('files',len(A),'differ',nd)
for k,v in kinds.most_common(): 
    print(v,k)
    for e in ex[k][:int(sys.argv[2]) if len(sys.argv)>2 else 2]: print('    ',e[0],e[1],'\n       ',str(e[2])[:260],'\n     -> ',str(e[3])[:260])
