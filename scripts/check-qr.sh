#!/usr/bin/env bash
# Generates QR codes with frontend/src/qr.ts for many texts and decodes them with OpenCV's ArUco-based
# QR decoder. Needs node 22+ and python3 with opencv and numpy. Run from the repository root.
set -euo pipefail
dir=$(mktemp -d)
python3 - "$dir" <<'PY'
import json, random, string, sys
random.seed(7)
cases = ['x' * n for n in (1, 14, 26, 42, 62, 84, 106, 122, 152, 180, 213)]
cases += [''.join(random.choice(string.printable[:94]) for _ in range(n)) for n in range(1, 214, 5)]
json.dump(cases, open(sys.argv[1] + '/cases.json', 'w'))
PY
cat > "$dir/run.mjs" <<JS
import { qrMatrix } from '$PWD/frontend/src/qr.ts'
import fs from 'fs'
const cases = JSON.parse(fs.readFileSync('$dir/cases.json', 'utf8'))
fs.writeFileSync('$dir/out.json', JSON.stringify(cases.map((t) => ({ text: t, m: qrMatrix(t) }))))
JS
node --experimental-strip-types "$dir/run.mjs" 2>/dev/null
python3 - "$dir" <<'PY'
import json, sys, numpy as np, cv2
d = cv2.QRCodeDetectorAruco(); bad = 0; rows = json.load(open(sys.argv[1] + '/out.json'))
for c in rows:
    m = c['m']; n = len(m); q = 4; s = 8
    img = np.full(((n + 2 * q) * s,) * 2, 255, np.uint8)
    for y in range(n):
        for x in range(n):
            if m[y][x]: img[(y + q) * s:(y + q + 1) * s, (x + q) * s:(x + q + 1) * s] = 0
    if d.detectAndDecode(img)[0] != c['text']: bad += 1; print('FAIL', len(c['text'].encode()))
print(f'{len(rows) - bad} of {len(rows)} decoded')
sys.exit(1 if bad else 0)
PY
