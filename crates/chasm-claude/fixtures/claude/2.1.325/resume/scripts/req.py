import json,sys
# print the messages of the Nth-from-last api-request, resolving blob hashes
blobs={}; reqs=[]
for l in open(sys.argv[1]):
    try: o=json.loads(l)
    except Exception: continue
    if o.get("type")=="api-request-blob": blobs[o["hash"]]=o["message"]
    if o.get("type")=="api-request": reqs.append(o)
r=reqs[int(sys.argv[2]) if len(sys.argv)>2 else -1]
print("keys:", list(r.keys()))
for h in r.get("tail",[]):
    m=blobs.get(h)
    if m is None: print("MISSING",h); continue
    c=m["content"]
    if isinstance(c,str): c=[{"type":"text","text":c}]
    for b in c:
        print(m["role"], b.get("type"), json.dumps(b.get("text") or b.get("input") or b.get("content") or "")[:300], b.get("is_error",""))
