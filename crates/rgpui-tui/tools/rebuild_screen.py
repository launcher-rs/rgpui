"""把捕获到的终端 ANSI 输出重建为纯文本屏幕，用于无 TTY 环境下验收画面。

用法：python rebuild_screen.py <raw-file> [rows] [cols]
"""
import re
import sys

path = sys.argv[1]
rows = int(sys.argv[2]) if len(sys.argv) > 2 else 32
cols = int(sys.argv[3]) if len(sys.argv) > 3 else 120

raw = open(path, "rb").read().decode("utf-8", "replace")
buf = [[" "] * cols for _ in range(rows)]
r = c = 0
i = 0
pat = re.compile(r"\x1b\[([0-9;?]*)([a-zA-Z])")


def put(ch):
    global r, c
    if ch == "\n":
        r += 1
        c = 0
    elif ch == "\r":
        c = 0
    elif ch not in "\x00":
        if r < rows and c < cols:
            buf[r][c] = ch
        c += 1


while i < len(raw):
    m = pat.search(raw, i)
    if not m:
        put(raw[i])
        i += 1
        continue
    for ch in raw[i:m.start()]:
        put(ch)
    params, cmd = m.group(1), m.group(2)
    if cmd in ("H", "f"):
        v = [int(x or 0) for x in params.split(";")]
        r = (v[0] if v else 1) - 1
        c = (v[1] if len(v) > 1 else 1) - 1
    elif cmd == "J" and params in ("2", "3"):
        buf = [[" "] * cols for _ in range(rows)]
    i = m.end()

for ri, row in enumerate(buf):
    line = "".join(row).rstrip()
    if line:
        print(f"{ri:02}|{line}")
