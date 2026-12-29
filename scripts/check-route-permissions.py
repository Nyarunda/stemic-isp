#!/usr/bin/env python3
"""Every signed-in page in frontend/src/router.ts must name the permission it needs
(`meta: { permission }` for an ISP page, `meta: { platform }` for a platform page),
unless it is on the short list below. The API still decides; this keeps a page from
loading and then failing for someone who cannot use it."""
import re, sys

ALLOWED = {"''", "'dashboard'", "'profile'"}
src = open(sys.argv[1] if len(sys.argv) > 1 else "frontend/src/router.ts", encoding="utf-8").read()
# Only the children of the signed-in shell: after the AppShell layout line.
start = src.index("AppShell.vue")
bad = []
for line in src[start:].splitlines():
    m = re.match(r"\s*\{ path: ('[^']*'),", line)
    if not m or "redirect:" in line:
        continue
    if m.group(1) in ALLOWED:
        continue
    if "permission:" not in line and "platform:" not in line:
        bad.append(m.group(1))
if bad:
    print("Routes with no permission (add meta, or list them in ALLOWED with a reason):", *bad, sep="\n  ")
    sys.exit(1)
print("route permissions ok")
