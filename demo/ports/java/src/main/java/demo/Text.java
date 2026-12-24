package demo;

public final class Text {
    private Text() {}

    public static String slug(String text) {
        StringBuilder out = new StringBuilder();
        boolean dash = false;
        for (char ch : text.toCharArray()) {
            char c = ch >= 'A' && ch <= 'Z' ? (char) (ch + 32) : ch;
            if ((c >= 'a' && c <= 'z') || (c >= '0' && c <= '9')) {
                if (dash) {
                    out.append('-');
                }
                out.append(c);
                dash = false;
            } else if (out.length() > 0) {
                dash = true;
            }
        }
        return out.toString();
    }

    public static int gcd(int a, int b) {
        while (b != 0) {
            int rest = a % b;
            a = b;
            b = rest;
        }
        return a;
    }

    public static double mean(double[] xs) {
        if (xs.length == 0) {
            throw new IllegalArgumentException("empty");
        }
        double sum = 0;
        for (double x : xs) {
            sum += x;
        }
        return sum / xs.length;
    }
}
