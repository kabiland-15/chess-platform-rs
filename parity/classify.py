"""Compares the Rust and Java fact files line by line and sorts the differences into the one known class and the rest.

Known class: the Rust rules say play continues and the Java rules say DRAW:INSUFFICIENT_MATERIAL, in a position whose
only material (besides the kings) is one knight against one knight, or one bishop against one knight. FIDE only calls a
position dead when NO series of legal moves can ever checkmate, and these can still be mated with cooperating play
(a helpmate), so the game must go on. chesslib declares the draw too early. The Rust version is the correct one.

Everything else is unexpected. Exit status 1 if there is anything unexpected.
"""
import sys

rust_path, java_path = sys.argv[1], sys.argv[2]
RESULT = 6  # tab separated column of the result


def is_known(rust, java):
    r, j = rust.split("\t"), java.split("\t")
    if len(r) <= RESULT or len(j) <= RESULT or r[:RESULT] != j[:RESULT]:
        return False
    if not (r[RESULT] == "-" and j[RESULT] == "DRAW:INSUFFICIENT_MATERIAL"):
        return False
    board = r[0].split()[0].replace("/", "")
    white = sorted(c for c in board if c.isupper() and c != "K")
    black = sorted(c.upper() for c in board if c.islower() and c != "k")
    one_each = len(white) == 1 and len(black) == 1
    return one_each and white[0] in "NB" and black[0] in "NB" and "N" in (white[0], black[0])


total = known = 0
unexpected = []
with open(rust_path) as rf, open(java_path) as jf:
    for rust, java in zip(rf, jf):
        rust, java = rust.rstrip("\n"), java.rstrip("\n")
        total += 1
        if rust == java:
            continue
        if is_known(rust, java):
            known += 1
        else:
            unexpected.append(rust.split("\t")[0])

print(f"Compared {total} positions. Known difference (knight endings): {known}. Unexpected differences: {len(unexpected)}.")
for fen in unexpected[:10]:
    print("  ", fen)
sys.exit(1 if unexpected else 0)
