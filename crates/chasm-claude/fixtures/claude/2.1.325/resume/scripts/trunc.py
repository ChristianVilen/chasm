import sys
src, dst, idx = sys.argv[1], sys.argv[2], int(sys.argv[3])  # keep lines < idx, then half of line idx (no newline)
lines = open(src, "rb").read().split(b"\n")
out = b"".join(l + b"\n" for l in lines[:idx]) + lines[idx][: len(lines[idx]) // 2]
open(dst, "wb").write(out)
print("wrote", dst, "half-line:", lines[idx][: len(lines[idx]) // 2][-80:])
