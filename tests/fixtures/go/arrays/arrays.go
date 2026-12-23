// Package arrays takes and returns fixed-size arrays.
package arrays

// Rev returns the four values in reverse order.
func Rev(a [4]int) [4]int {
	return [4]int{a[3], a[2], a[1], a[0]}
}

// Digest folds the bytes of s into 32 bytes.
func Digest(s string) [32]byte {
	var d [32]byte
	for i := 0; i < len(s); i++ {
		d[i%32] ^= s[i]
		d[(i*7+3)%32] += s[i]
	}
	return d
}

// Sum adds the eight bytes.
func Sum(b [8]byte) int {
	total := 0
	for _, x := range b {
		total += int(x)
	}
	return total
}

// Scale multiplies both values by k.
func Scale(a [2]float64, k float64) [2]float64 {
	return [2]float64{a[0] * k, a[1] * k}
}

// Size counts the values.
func Size(xs []float64) int {
	return len(xs)
}
