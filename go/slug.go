package afdata

import (
	_ "embed"
	"encoding/json"
	"regexp"
	"sort"
	"strings"
	"unicode/utf8"
)

//go:embed assets/slug-character-table-v1.json
var slugTableJSON []byte

var slugTable = func() []slugRange {
	var table struct{ Ranges []slugRange }
	if err := json.Unmarshal(slugTableJSON, &table); err != nil {
		panic("invalid bundled slug table: " + err.Error())
	}
	return table.Ranges
}()

type slugRange struct {
	First rune
	Last  rune
	Kind  string
}

var slugDevice = regexp.MustCompile("^([Cc][Oo][Nn]|[Pp][Rr][Nn]|[Aa][Uu][Xx]|[Nn][Uu][Ll]|[Cc][Oo][Mm][0-9]|[Ll][Pp][Tt][0-9])$")

// IsValidSlug checks the portable _slug path segment contract.
func IsValidSlug(value string) bool {
	if len(value) == 0 || len(value) > 255 || !utf8.ValidString(value) ||
		strings.HasPrefix(value, "-") || strings.HasSuffix(value, ".") {
		return false
	}
	stem, _, _ := strings.Cut(value, ".")
	if slugDevice.MatchString(stem) {
		return false
	}
	table := slugTable
	attached := false
	for _, ch := range value {
		if ch == '-' || ch == '_' || ch == '.' || ch == '@' {
			attached = false
			continue
		}
		index := sort.Search(len(table), func(i int) bool {
			return table[i].Last >= ch
		})
		if index == len(table) || table[index].First > ch ||
			(table[index].Kind == "mark" && !attached) {
			return false
		}
		attached = true
	}
	return true
}
