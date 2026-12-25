import json, sys, collections
root=sys.argv[1]
T=json.load(open(root+'/data.json',encoding='utf-8'))
R={e:json.load(open(f'{root}/report-{e}.json',encoding='utf-8')) for e in ('servo','webview2')}
for e in R: print(e, R[e]['ua'][:90], sum(R[e]['res']), '/', len(R[e]['res']))
s,w=R['servo']['res'],R['webview2']['res']
by=collections.OrderedDict()
for t,a,b in zip(T,s,w):
    d=by.setdefault(t['spec'],dict(title=t['title'],status=t['status'],n=0,s=0,w=0,miss=collections.OrderedDict()))
    d['n']+=1; d['s']+=a; d['w']+=b
    if b and not a: d['miss'].setdefault((t['kind'],t['name']),[]).append(t['value'])
gap=sum(1 for a,b in zip(s,w) if b and not a); only=sum(1 for a,b in zip(s,w) if a and not b)
print('chromium-yes servo-no:',gap,' servo-yes chromium-no:',only)
kinds=collections.Counter(t['kind'] for t,a,b in zip(T,s,w) if b and not a); print(dict(kinds))
rows=sorted(by.items(), key=lambda kv:-(kv[1]['w']-kv[1]['s']))
json.dump([[k,v['title'],v['status'],v['n'],v['s'],v['w'],[[a,b,len(c)] for (a,b),c in v['miss'].items()]] for k,v in rows], open(root+'/summary.json','w'))
for k,v in rows[:45]:
    feats=sorted(v['miss'].items(), key=lambda kv:-len(kv[1]))
    print(f"{v['w']-v['s']:4d}  {k:28s} servo {v['s']}/{v['n']} chromium {v['w']}/{v['n']} | "+', '.join(f"{n}({len(c)})" for (kd,n),c in feats[:7]))
