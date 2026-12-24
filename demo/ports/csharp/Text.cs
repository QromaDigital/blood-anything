namespace Demo;

public static class Text
{
    public static string Slug(string text)
    {
        var o = new System.Text.StringBuilder();
        var dash = false;
        foreach (var ch in text)
        {
            var c = ch >= 'A' && ch <= 'Z' ? (char)(ch + 32) : ch;
            if ((c >= 'a' && c <= 'z') || (c >= '0' && c <= '9'))
            {
                if (dash) o.Append('-');
                o.Append(c);
                dash = false;
            }
            else if (o.Length > 0) dash = true;
        }
        return o.ToString();
    }

    public static long Gcd(long a, long b)
    {
        while (b != 0)
        {
            (a, b) = (b, b == -1 ? 0 : a % b);
        }
        return a;
    }

    public static double Mean(double[] xs)
    {
        if (xs.Length == 0) throw new ArgumentException("empty");
        var sum = 0.0;
        foreach (var x in xs) sum += x;
        return sum / xs.Length;
    }

    public static string[] Fields(string line)
    {
        return line.Split(',');
    }
}
