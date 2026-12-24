package text

import "errors"

// Slug keeps ASCII letters and digits, lower-cased, with one dash between the runs.
func Slug(s string) string {
	out := []byte{}
	dash := false
	for i := 0; i < len(s); i++ {
		c := s[i]
		if c >= 'A' && c <= 'Z' {
			c += 32
		}
		if (c >= 'a' && c <= 'z') || (c >= '0' && c <= '9') {
			if dash {
				out = append(out, '-')
			}
			out = append(out, c)
			dash = false
		} else if len(out) > 0 {
			dash = true
		}
	}
	return string(out)
}

// Gcd is Euclid's algorithm with the sign Go's remainder gives.
func Gcd(a, b int64) int64 {
	for b != 0 {
		a, b = b, a%b
	}
	return a
}

// Mean fails on an empty list.
func Mean(xs []float64) (float64, error) {
	if len(xs) == 0 {
		return 0, errors.New("empty")
	}
	sum := 0.0
	for _, x := range xs {
		sum += x
	}
	return sum / float64(len(xs)), nil
}

// Fields splits a line at commas.
func Fields(line string) []string {
	out := []string{}
	start := 0
	for i := 0; i < len(line); i++ {
		if line[i] == ',' {
			out = append(out, line[start:i])
			start = i + 1
		}
	}
	return append(out, line[start:])
}
