import json,sys
start=int(sys.argv[2]) if len(sys.argv)>2 else 0
for i,l in enumerate(open(sys.argv[1])):
    if i<start: continue
    try: o=json.loads(l)
    except Exception as e: print(i,"BADJSON",l[:80]); continue
    m=o.get("message",{})
    c=m.get("content") if isinstance(m,dict) else None
    if isinstance(c,list): c=[(b.get("type"), b.get("id") or b.get("tool_use_id"), b.get("is_error"), (b.get("text") or str(b.get("input") or b.get("content") or ""))[:120]) for b in c]
    elif isinstance(c,str): c=c[:160]
    extra = {k:o[k] for k in ("subtype","isMeta","toolUseResult","sourceToolAssistantUUID","isSynthetic","level","content") if k in o}
    print(i,o.get("type"), (o.get("uuid") or "")[:8], "parent=",(o.get("parentUuid") or "")[:8], "sid=",(o.get("sessionId") or "")[:8], c if c is not None else "", str(extra)[:200] if extra else "")
