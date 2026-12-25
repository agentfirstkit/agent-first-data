package afdata

import "strings"

// The names redaction reads: whether the last word of a name is "secret" or
// "url".
//
// A name is a sequence of words, and snake_case, SCREAMING_SNAKE_CASE,
// kebab-case and camelCase are spellings of the same sequence.

const (
	suffixSecret = "_secret"
	suffixURL    = "_url"
)

func isASCIIUpper(b byte) bool { return b >= 'A' && b <= 'Z' }
func isASCIILower(b byte) bool { return b >= 'a' && b <= 'z' }
func isASCIINum(b byte) bool   { return b >= '0' && b <= '9' }

// lastWord returns the last word of a name. ok is false when the name is a
// single word.
//
// '_' and '-' always separate. In camelCase a capital starts a word:
//   - after a lowercase letter, digit or non-ASCII character, when the word has
//     a second character, so the final capital of SaaS is not a word;
//   - after another capital, when two lowercase letters follow, so APIKey
//     splits while the plural GPUs stays whole.
func lastWord(name string) (word string, ok bool) {
	lowerAt := func(i int) bool { return i < len(name) && isASCIILower(name[i]) }
	for i := len(name) - 1; i >= 0; i-- {
		if name[i] == '_' || name[i] == '-' {
			return name[i+1:], true
		}
		if i == 0 || !isASCIIUpper(name[i]) {
			continue
		}
		previous := name[i-1]
		startsWord := false
		if isASCIIUpper(previous) {
			startsWord = lowerAt(i+1) && lowerAt(i+2)
		} else if isASCIILower(previous) || isASCIINum(previous) || previous >= 0x80 {
			startsWord = i+1 < len(name) &&
				(isASCIIUpper(name[i+1]) || isASCIILower(name[i+1]) || isASCIINum(name[i+1]))
		}
		if startsWord {
			return name[i:], true
		}
	}
	return name, false
}

// lowerASCII maps ASCII letters only: Unicode case mapping can turn another
// letter into an ASCII one.
func lowerASCII(word string) string {
	return strings.Map(func(r rune) rune {
		if r >= 'A' && r <= 'Z' {
			return r - 'A' + 'a'
		}
		return r
	}, word)
}

// hasSuffix reports whether name ends in suffix, one of suffixSecret and
// suffixURL.
//
// A name of one word has no suffix. A name that starts with "-" spells a
// command-line option, as the keys of help notes do; it is not a field name.
func hasSuffix(name, suffix string) bool {
	if strings.HasPrefix(name, "-") {
		return false
	}
	word, ok := lastWord(name)
	return ok && "_"+lowerASCII(word) == suffix
}
