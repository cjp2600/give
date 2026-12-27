#!/usr/bin/env python3
"""Offline fake rcli. Test processes use a temporary working directory."""
import json
import sys
from pathlib import Path

_, flag, group, action, *args = sys.argv
assert (flag, group) == ("--json", "response")
db = Path("fake-responses.json")
rows = json.loads(db.read_text()) if db.exists() else {}
if action == "context":
    print(json.dumps(dict(project="test-id", scope="abc")))
    sys.exit()
if action == "sync":
    page = Path("delta.json")
    print(page.read_text() if page.exists() else json.dumps(dict(library_id="test", revision=1, reset=not args[args.index("--library-id")+1], has_more=False, upserted=list(rows.values()), deleted=[])))
    sys.exit()
if action == "create":
    key = str(len(rows)+1)
    item = dict(id=int(key), title=args[1], project="test-id", markdown=sys.stdin.read(),
                saved_at="2026-01-01T00:00:00Z", updated_at="2026-01-01T00:00:00Z")
    rows[key] = item
else:
    item = rows[args[0]]
    if action == "rename":
        item["title"] = args[-1]
    elif action == "update":
        item["markdown"] = sys.stdin.read()
    elif action == "delete":
        del rows[args[0]]
db.write_text(json.dumps(rows))
print(json.dumps(item))
