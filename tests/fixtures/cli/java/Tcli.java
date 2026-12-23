import java.io.FileDescriptor;
import java.io.FileOutputStream;
import java.io.PrintStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Arrays;
import java.util.Locale;

public class Tcli {
    static final PrintStream OUT =
        new PrintStream(new FileOutputStream(FileDescriptor.out), true, StandardCharsets.UTF_8);
    static final PrintStream ERR =
        new PrintStream(new FileOutputStream(FileDescriptor.err), true, StandardCharsets.UTF_8);

    static int usage() {
        ERR.print(("usage: tcli upper|len|div|words|copy|now") + "\n");
        return 1;
    }

    static int run(String[] argv) throws Exception {
        if (argv.length == 0) return usage();
        String cmd = argv[0];
        String[] args = Arrays.copyOfRange(argv, 1, argv.length);
        if (cmd.equals("upper")) {
            OUT.print((String.join(" ", args).toUpperCase(Locale.ROOT)) + "\n");
        } else if (cmd.equals("len") && args.length == 1) {
            OUT.print((args[0].length()) + "\n");
        } else if (cmd.equals("div") && args.length == 2) {
            long a, b;
            try {
                a = Long.parseLong(args[0]);
                b = Long.parseLong(args[1]);
            } catch (NumberFormatException e) {
                ERR.print(("error: not a number") + "\n");
                return 2;
            }
            if (b == 0) {
                ERR.print(("error: division by zero") + "\n");
                return 2;
            }
            OUT.print((a + " / " + b + " = " + (a / b) + " remainder " + (a % b)) + "\n");
        } else if (cmd.equals("words")) {
            String text = new String(System.in.readAllBytes(), StandardCharsets.UTF_8).trim();
            OUT.print((text.isEmpty() ? 0 : text.split("\\s+").length) + "\n");
        } else if (cmd.equals("copy") && args.length == 2) {
            String text;
            try {
                text = Files.readString(Path.of(args[0]));
            } catch (Exception e) {
                ERR.print(("error: cannot read " + args[0]) + "\n");
                return 1;
            }
            try {
                Files.writeString(Path.of(args[1]), text.toUpperCase(Locale.ROOT));
            } catch (Exception e) {
                ERR.print(("error: cannot write " + args[1]) + "\n");
                return 1;
            }
            OUT.print(("copied " + text.length() + " characters") + "\n");
        } else if (cmd.equals("now")) {
            OUT.print(("now: " + System.nanoTime()) + "\n");
        } else {
            return usage();
        }
        return 0;
    }

    public static void main(String[] argv) throws Exception {
        System.exit(run(argv));
    }
}
