# Go ports

The bridge is typed cgo with a generated binary wire, in a package with the original API. Pointer,
function, channel, `any` and fixed-array parameters keep a function in Go; an exported struct
crosses as `std.json.Value` with its exported fields, named by `json` tag.

## Constructs

- **Errors**: a trailing `error` result is dropped from the port type: `fail` where Go
  returns an error. `diff` compares the error text exactly: copy the original's message and build
  it the same way. `%q` is `strconv.Quote`: Go keeps every printable character and writes
  `\x00`, `\x7f` and `\ufeff` for the rest; port `strconv.Quote` itself, and record inputs with control and non-ASCII characters. A failing case whose only
  difference is the text is labelled `error wording only`; if no caller reads the text, ask the
  user about `record --no-messages`, which checks only that the port fails where the original
  does. Exported sentinels
  (`var ErrBadPattern = errors.New("syntax error in pattern")`) are redeclared in the wrapper: returning
  the sentinel's text or name gives back the sentinel itself (`==` holds), and `"<text>: detail"`
  or `"<name>: detail"` an error that wraps it (`errors.Is` holds).
  A sentinel whose text is computed (`fmt.Errorf("%w: empty", ErrInvalid)`) is returned the same way, `fail Fail.new("ErrEmpty")`, and matches the text the original printed.
- **Panics**: in a function with no `error` result, `fail` comes out as a Go panic. A recorded panic
  matches any such panic, since the messages differ; a Blood trap never matches.
- **nil**: `encoding/json` writes a nil slice as `null` and an empty one as `[]`, so a recorded
  `null` result is the original's nil slice, not a missing value.
- **Numbers**: `int` to `int64`, `uint8` to `uint32`, `byte` and `rune` are `i64`; `uint` and
  `uint64` are `u64`. Go integers wrap on overflow (`int32` max plus 1 is `-2147483648`) where Blood
  traps: compute at the original's width with `wrapping_*`. `/` and `%` truncate
  as in Blood; an integer division by zero panics in Go.
- **Strings**: Go strings are bytes. `len` and slices count bytes, and a cut through a rune
  reaches JSON as one U+FFFD per byte; `range` over a string yields runes. `[]byte` crosses as
  `Vec<i64>`, a list of numbers. Blood's `str` is UTF-8 and slices by byte too, and traps on a cut
  through a character.
- **Collections**: range over a map runs in random order: sort before output that depends on it.
  Two or more results cross as one `std.json.Value` array.

## Traps

- **Case mapping**: `strings.ToLower` lowers each rune alone (`ΣΑΣ` becomes `σασ`) and maps `İ` to `i`:
  Blood's own one-to-one `text.lower()` is the closer match, not `unicode.lower`, which applies the
  final-sigma rule and gives `i̇`.
- **Speed**: a leaf function takes nanoseconds in Go and one cgo call alone costs about 80 ns.
  A small function is slower through Blood: port it with its callers, or batch it.
- **Goroutines, channels, locks**: keep concurrency in the Go caller and port the sequential core.

## Recording

- Go's table-driven tests make good `--inputs`.
