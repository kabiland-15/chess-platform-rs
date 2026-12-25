#!/bin/bash
# Compares the Rust rules with the Java rules on the same positions.
#
#   1. Rust plays random games and writes, for every position, the legal moves, the SAN of each, the FEN after each,
#      the checked king, the result, and (for illegal positions) every reason.
#   2. Java recomputes the same facts from the same FENs.
#   3. The two files are compared line by line (classify.py). One documented class of difference is allowed.
#
# Needs the Java project built once (mvn package) and Java 21. Usage: parity/compare.sh [games] [seed]
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
root=$(dirname "$here")
java_project=${JAVA_PROJECT:-$root/../chess-platform}
games=${1:-150}
seed=${2:-42}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

classes="$java_project/chess-core/target/classes"
chesslib=$(find "$HOME/.m2" -name 'chesslib-*.jar' ! -name '*sources*' | head -1)
lang3=$(find "$HOME/.m2" -name 'commons-lang3-*.jar' ! -name '*sources*' | head -1)
[ -d "$classes" ] && [ -n "$chesslib" ] && [ -n "$lang3" ] || { echo "Build the Java project first: (cd $java_project && mvn -q package -DskipTests)"; exit 2; }
cp="$classes:$chesslib:$lang3"

cd "$root"
cargo run -q --release --example dump_facts -p chess-core -- "$games" "$seed" > "$work/rust-random.txt"
cargo run -q --release --example dump_facts -p chess-core -- --fens "$here/special-positions.txt" > "$work/rust-special.txt"
cat "$work/rust-random.txt" "$work/rust-special.txt" > "$work/rust.txt"
java -cp "$cp" "$here/DiffDump.java" "$work/rust.txt" "$work/java.txt"

python3 -I "$here/classify.py" "$work/rust.txt" "$work/java.txt"
