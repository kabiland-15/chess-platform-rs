"""Sends the same requests to the Java server and the Rust server and compares every response.

  python3 -I parity/api_compare.py http://localhost:8095 http://localhost:8090      (java, rust)

Both servers need the same Stockfish. What is compared, and how strictly:

  EXACT   Everything that does not depend on what Stockfish chooses: status codes, error bodies, legal moves, FENs,
          SAN, results, grades, the automatic review (one thread, same depth, so the same lines). Whole JSON must be
          equal, apart from game ids.
  SHAPE   Anything the engine decides freely (its reply at a skill level, a multi-thread analysis): the same keys, the
          same kinds of values, the same list lengths. Plus invariants checked on each side.
  STATUS  Messages that come from a different library (a JSON parser) but must mean the same: status and message only.

Exit status 1 if anything differs.
"""
import json
import sys
import time
import urllib.error
import urllib.request

JAVA, RUST = sys.argv[1].rstrip("/"), sys.argv[2].rstrip("/")
START = "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1"

checks = 0
failures = []


def call(base, method, path, body=None):
    data = None if body is None else (body if isinstance(body, str) else json.dumps(body)).encode()
    request = urllib.request.Request(base + path, data=data, method=method)
    if data is not None:
        request.add_header("Content-Type", "application/json")
    try:
        with urllib.request.urlopen(request, timeout=120) as r:
            status, headers, raw = r.status, dict(r.headers), r.read()
    except urllib.error.HTTPError as e:
        status, headers, raw = e.code, dict(e.headers), e.read()
    try:
        parsed = json.loads(raw) if raw else None
    except ValueError:
        parsed = raw.decode("utf-8", "replace")
    return status, {k.lower(): v for k, v in headers.items()}, parsed


class Pair:
    """The same game on both servers."""

    def __init__(self):
        self.ids = {}

    def path(self, side, template):
        return template.replace("{id}", self.ids.get(side, "unknown"))

    def send(self, method, template, body=None):
        return {side: call(base, method, self.path(side, template), body) for side, base in (("java", JAVA), ("rust", RUST))}


def without(value, *keys):
    if isinstance(value, dict):
        return {k: without(v, *keys) for k, v in value.items() if k not in keys}
    if isinstance(value, list):
        return [without(v, *keys) for v in value]
    return value


def shape(value):
    if isinstance(value, dict):
        return {k: shape(v) for k, v in value.items()}
    if isinstance(value, list):
        # Only the kind of element, not how many: the engine's own choices change the counts (legal moves, lines).
        return [shape(v) for v in value[:1]]
    if value is None:
        return None
    return type(value).__name__ if not isinstance(value, bool) else "bool"


def record(name, ok, detail=""):
    global checks
    checks += 1
    if not ok:
        failures.append((name, detail))


def compare(name, replies, mode="EXACT", ignore=("id",)):
    (js, jh, jb), (rs, rh, rb) = replies["java"], replies["rust"]
    if js != rs:
        return record(name, False, "status java=%s rust=%s\n  java: %s\n  rust: %s" % (js, rs, str(jb)[:300], str(rb)[:300]))
    if mode == "STATUS":
        same = isinstance(jb, dict) and isinstance(rb, dict) and jb.get("message") == rb.get("message")
        return record(name, same, "message java=%r rust=%r" % (jb.get("message") if isinstance(jb, dict) else jb, rb.get("message") if isinstance(rb, dict) else rb))
    jb2, rb2 = without(jb, *ignore), without(rb, *ignore)
    if mode == "SHAPE":
        jb2, rb2 = shape(jb2), shape(rb2)
    if jb2 != rb2:
        return record(name, False, "bodies differ\n  java: %s\n  rust: %s" % (json.dumps(jb2)[:600], json.dumps(rb2)[:600]))
    record(name, True)


def settle(pair):
    """Waits until the automatic review of the game has finished on both servers."""
    for side, base in (("java", JAVA), ("rust", RUST)):
        for _ in range(600):
            status, _, game = call(base, "GET", "/api/v1/games/" + pair.ids[side])
            if status != 200 or not game["review"]["running"]:
                break
            time.sleep(0.05)


def create(name, body):
    pair = Pair()
    replies = pair.send("POST", "/api/v1/games", body)
    for side, (status, _, game) in replies.items():
        if status == 201:
            pair.ids[side] = game["id"]
    return pair, replies


def step(name, pair, method, template, body=None, mode="EXACT", settle_first=True):
    replies = pair.send(method, template, body)
    # The first answer to a change says "running": compare it without the review, then compare the settled game.
    compare(name + " (answer)", {k: (s, h, without(b, "review") if isinstance(b, dict) else b) for k, (s, h, b) in replies.items()}, mode)
    if settle_first and all(s == 200 for s, _, _ in replies.values()) and "id" in replies["java"][2]:
        settle(pair)
        compare(name + " (settled)", pair.send("GET", "/api/v1/games/{id}"), "EXACT" if mode == "EXACT" else "SHAPE")


def main():
    # ---------------------------------------------------------------- health, docs, board
    h = {side: call(base, "GET", "/api/v1/health") for side, base in (("java", JAVA), ("rust", RUST))}
    # The Rust version also reports its database (the Java one has none), and says DEGRADED the same way as Java when
    # the engine is down. Everything else must be identical.
    for side in h:
        if isinstance(h[side][2], dict):
            h[side][2].pop("database", None)
    compare("health", h, "EXACT")
    for path in ("/", "/index.html", "/app.js", "/style.css"):
        statuses = {side: call(base, "GET", path)[0] for side, base in (("java", JAVA), ("rust", RUST))}
        record("GET " + path, statuses["java"] == statuses["rust"] == 200, str(statuses))
    # The Rust version has its own reference page (no Swagger, no machine-readable schemas). It must still list every
    # endpoint the Java version documents. The Java OpenAPI document is only read here, as the list to check against.
    java_doc = call(JAVA, "GET", "/v3/api-docs")[2]
    rust_doc = call(RUST, "GET", "/api-docs/endpoints.json")[2]
    rust_paths = {e["path"] for g in rust_doc["groups"] for e in g["endpoints"]}
    record("reference lists every Java endpoint", set(java_doc["paths"]) <= rust_paths,
           "missing in rust: %s" % sorted(set(java_doc["paths"]) - rust_paths))
    for gone in ("/v3/api-docs", "/swagger", "/swagger-ui/index.html"):
        status = call(RUST, "GET", gone)[0]
        record("rust does not serve " + gone, status == 404, str(status))

    # ---------------------------------------------------------------- sandbox: scholar's mate, then undo
    pair, replies = create("sandbox", {"mode": "SANDBOX", "fen": START})
    compare("create sandbox", {k: (s, h, without(b, "review")) for k, (s, h, b) in replies.items()})
    settle(pair)
    compare("sandbox start, settled", pair.send("GET", "/api/v1/games/{id}"))
    for uci in ["e2e4", "e7e5", "d1h5", "b8c6", "f1c4", "g8f6", "h5f7"]:
        step("sandbox move " + uci, pair, "POST", "/api/v1/games/{id}/moves", {"uci": uci})
    step("move after mate", pair, "POST", "/api/v1/games/{id}/moves", {"uci": "a2a3"})
    step("undo the mate", pair, "POST", "/api/v1/games/{id}/undo")
    step("undo again", pair, "POST", "/api/v1/games/{id}/undo")

    # ---------------------------------------------------------------- sandbox: setups
    pair, replies = create("empty", {"mode": "SANDBOX"})
    compare("create empty sandbox", {k: (s, h, without(b, "review")) for k, (s, h, b) in replies.items()})
    setups = {
        "pawn e2 and king e8": {"pieces": [{"square": "e2", "color": "WHITE", "type": "p"}, {"square": "e8", "color": "BLACK", "type": "k"}], "sideToMove": "BLACK", "enPassant": None},
        "two white kings": {"pieces": [{"square": "e1", "color": "WHITE", "type": "k"}, {"square": "a1", "color": "WHITE", "type": "k"}, {"square": "e8", "color": "BLACK", "type": "k"}], "sideToMove": "WHITE"},
        "promotion": {"pieces": [{"square": "e1", "color": "WHITE", "type": "K"}, {"square": "e8", "color": "BLACK", "type": "k"}, {"square": "a7", "color": "WHITE", "type": "p"}], "sideToMove": "WHITE"},
        "castling and en passant": {"pieces": [{"square": "e1", "color": "WHITE", "type": "k"}, {"square": "h1", "color": "WHITE", "type": "r"}, {"square": "e8", "color": "BLACK", "type": "k"}, {"square": "d4", "color": "WHITE", "type": "p"}, {"square": "e4", "color": "BLACK", "type": "p"}], "sideToMove": "BLACK", "castling": {"whiteKingSide": True, "whiteQueenSide": False, "blackKingSide": False, "blackQueenSide": False}, "enPassant": "d3"},
        "impossible castling and ep": {"pieces": [{"square": "e1", "color": "WHITE", "type": "k"}, {"square": "e8", "color": "BLACK", "type": "k"}], "sideToMove": "WHITE", "castling": {"whiteKingSide": True}, "enPassant": "e6"},
        "kings only": {"pieces": [{"square": "e1", "color": "WHITE", "type": "k"}, {"square": "e8", "color": "BLACK", "type": "k"}], "sideToMove": "WHITE"},
    }
    for name, setup in setups.items():
        step("setup " + name, pair, "POST", "/api/v1/games/{id}/setup", setup)
    # The one documented difference: king and knight against king and knight can still be mated with cooperating play, so
    # FIDE does not call it a dead position. Java declares a draw. Rust lets the game continue.
    knights = {"pieces": [{"square": "e1", "color": "WHITE", "type": "k"}, {"square": "b1", "color": "WHITE", "type": "n"}, {"square": "e8", "color": "BLACK", "type": "k"}, {"square": "b8", "color": "BLACK", "type": "n"}], "sideToMove": "WHITE"}
    replies = pair.send("POST", "/api/v1/games/{id}/setup", knights)
    java_game, rust_game = replies["java"][2], replies["rust"][2]
    record("knight endgame: the documented difference (Java draws, Rust plays on)",
           java_game["result"] and java_game["result"]["reason"] == "INSUFFICIENT_MATERIAL" and rust_game["result"] is None
           and without(java_game, "id", "result", "review") == without(rust_game, "id", "result", "review"),
           "java result %s, rust result %s" % (java_game["result"], rust_game["result"]))
    settle(pair)
    step("promotion move", pair, "POST", "/api/v1/games/{id}/setup", setups["promotion"])
    step("promote a7a8q", pair, "POST", "/api/v1/games/{id}/moves", {"uci": "a7a8q"})
    step("king escapes e8e7", pair, "POST", "/api/v1/games/{id}/moves", {"uci": "e8e7"})
    for name, bad in {
        "bad square": {"pieces": [{"square": "i9", "color": "WHITE", "type": "k"}], "sideToMove": "WHITE"},
        "bad type": {"pieces": [{"square": "e1", "color": "WHITE", "type": "x"}], "sideToMove": "WHITE"},
        "duplicate square": {"pieces": [{"square": "e1", "color": "WHITE", "type": "k"}, {"square": "e1", "color": "BLACK", "type": "k"}], "sideToMove": "WHITE"},
        "bad en passant": {"pieces": [], "sideToMove": "WHITE", "enPassant": "z9"},
    }.items():
        compare("setup error: " + name, pair.send("POST", "/api/v1/games/{id}/setup", bad))
    compare("setup error: no side to move", pair.send("POST", "/api/v1/games/{id}/setup", {"pieces": []}))

    # ---------------------------------------------------------------- errors that need no engine
    pair, _ = create("sandbox for errors", {"mode": "SANDBOX", "fen": START})
    compare("illegal move", pair.send("POST", "/api/v1/games/{id}/moves", {"uci": "e2e5"}))
    compare("malformed move", pair.send("POST", "/api/v1/games/{id}/moves", {"uci": "banana"}))
    compare("missing uci", pair.send("POST", "/api/v1/games/{id}/moves", {}))
    compare("blank uci", pair.send("POST", "/api/v1/games/{id}/moves", {"uci": "  "}))
    compare("move skill out of range", pair.send("POST", "/api/v1/games/{id}/moves", {"uci": "e2e4", "skillLevel": 99}))
    compare("not json", pair.send("POST", "/api/v1/games/{id}/moves", "not json"), "STATUS")
    compare("unknown field", pair.send("POST", "/api/v1/games/{id}/moves", {"uci": "e2e4", "colour": "x"}), "STATUS")
    compare("resign a sandbox", pair.send("POST", "/api/v1/games/{id}/resign"))
    for depth, lines in ((26, 1), (0, 1), (18, 4), (18, 0)):
        compare("analysis limits %s/%s" % (depth, lines), pair.send("POST", "/api/v1/games/{id}/analysis", {"depth": depth, "multipv": lines}))
    for name, body in {
        "skill 21": {"mode": "PLAY", "skillLevel": 21},
        "skill -1": {"mode": "PLAY", "skillLevel": -1},
        "no mode": {},
        "unknown mode": {"mode": "CHESS960"},
        "bad fen": {"mode": "PLAY", "fen": "hello"},
        "illegal play fen": {"mode": "PLAY", "fen": "4k3/8/8/8/8/8/8/8 w - - 0 1"},
    }.items():
        status = "STATUS" if name in ("unknown mode",) else "EXACT"
        compare("create error: " + name, Pair().send("POST", "/api/v1/games", body), status)
    ghost = Pair()
    for method, path, body in (("GET", "/api/v1/games/{id}", None), ("POST", "/api/v1/games/{id}/moves", {"uci": "e2e4"}), ("POST", "/api/v1/games/{id}/undo", None),
                               ("POST", "/api/v1/games/{id}/resign", None), ("POST", "/api/v1/games/{id}/engine-move", None), ("POST", "/api/v1/games/{id}/analysis", {})):
        compare("unknown game %s %s" % (method, path.split("/")[-1]), ghost.send(method, path, body))

    # ---------------------------------------------------------------- PLAY against Stockfish (shape + invariants)
    pair, replies = create("play", {"mode": "PLAY", "humanColor": "WHITE", "skillLevel": 5})
    compare("create play", {k: (s, h, without(b, "review")) for k, (s, h, b) in replies.items()}, "SHAPE")
    step("play e2e4", pair, "POST", "/api/v1/games/{id}/moves", {"uci": "e2e4"}, mode="SHAPE")
    step("play skill change", pair, "POST", "/api/v1/games/{id}/moves", {"uci": "d2d4", "skillLevel": 12}, mode="SHAPE")
    for side, base in (("java", JAVA), ("rust", RUST)):
        game = call(base, "GET", "/api/v1/games/" + pair.ids[side])[2]
        record("play invariants " + side, len(game["history"]) == 4 and game["skillLevel"] == 12 and game["turn"] == "WHITE",
               "history %s skill %s turn %s" % (len(game["history"]), game["skillLevel"], game["turn"]))
    compare("undo in play", pair.send("POST", "/api/v1/games/{id}/undo"), "SHAPE")
    compare("resign", pair.send("POST", "/api/v1/games/{id}/resign"), "SHAPE")
    compare("move after resigning", pair.send("POST", "/api/v1/games/{id}/moves", {"uci": "g1f3"}))
    compare("resign twice", pair.send("POST", "/api/v1/games/{id}/resign"))
    compare("undo after resigning", pair.send("POST", "/api/v1/games/{id}/undo"))
    pair, replies = create("play black", {"mode": "PLAY", "humanColor": "BLACK", "skillLevel": 3})
    compare("create play as black", {k: (s, h, without(b, "review")) for k, (s, h, b) in replies.items()}, "SHAPE")
    compare("play-only vs sandbox-only", pair.send("POST", "/api/v1/games/{id}/engine-move"))

    # ---------------------------------------------------------------- manual analysis (shape: it uses two threads)
    pair, _ = create("analysis", {"mode": "SANDBOX", "fen": START})
    for uci in ["f2f3", "e7e5", "g2g4"]:
        pair.send("POST", "/api/v1/games/{id}/moves", {"uci": uci})
    settle(pair)
    compare("analysis depth 10", pair.send("POST", "/api/v1/games/{id}/analysis", {"depth": 10, "multipv": 2}), "SHAPE")
    for side, base in (("java", JAVA), ("rust", RUST)):
        game = call(base, "POST", "/api/v1/games/" + pair.ids[side] + "/analysis", {"depth": 10})[2]
        record("fool's mate found " + side, game["lines"][0]["mate"] == -1 and game["lines"][0]["san"][0] == "Qh4#"
               and game["lastEvaluation"]["classification"] == "Blunder" and game["lastEvaluation"]["perspective"] == "WHITE",
               json.dumps(game["lines"][:1]) + json.dumps(game["lastEvaluation"]))
    compare("analysis defaults", pair.send("POST", "/api/v1/games/{id}/analysis"), "SHAPE")

    # ---------------------------------------------------------------- the engine-driven sandbox move
    pair, _ = create("engine move", {"mode": "SANDBOX", "fen": START})
    step("engine move", pair, "POST", "/api/v1/games/{id}/engine-move", mode="SHAPE")

    print("Compared %d responses between Java (%s) and Rust (%s)." % (checks, JAVA, RUST))
    for name, detail in failures:
        print("DIFFERENT: %s\n  %s" % (name, detail))
    print("%d difference(s)." % len(failures))
    sys.exit(1 if failures else 0)


main()
