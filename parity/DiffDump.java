import io.chess.core.GameResult;
import io.chess.core.Position;

import java.io.BufferedReader;
import java.io.PrintWriter;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;

/** Reads the FEN column of the Rust dump and prints the same facts computed by the Java implementation. */
public class DiffDump {
    public static void main(String[] args) throws Exception {
        try (BufferedReader in = Files.newBufferedReader(Path.of(args[0]));
             PrintWriter out = new PrintWriter(Files.newBufferedWriter(Path.of(args[1])))) {
            String line;
            while ((line = in.readLine()) != null) {
                out.println(facts(line.split("\t")[0]));
            }
        }
    }

    static String facts(String fen) {
        Position p = Position.fromFen(fen);
        if (!p.isLegal()) {
            return fen + "\tILLEGAL\t" + String.join(" | ", p.legalityProblems());
        }
        List<String> moves = p.legalMoves();
        List<String> sans = new ArrayList<>();
        List<String> afters = new ArrayList<>();
        for (String m : moves) {
            var o = p.play(m);
            sans.add(o.san());
            afters.add(o.after().fen());
        }
        String check = p.checkSquare() == null ? "-" : p.checkSquare();
        GameResult r = p.result().orElse(null);
        String result = r == null ? "-" : r.outcome().name() + ":" + r.reason().name();
        return fen + "\tLEGAL\t" + String.join(",", moves) + "\t" + String.join(",", sans) + "\t"
                + String.join(";", afters) + "\t" + check + "\t" + result;
    }
}
