package afdata

import (
	"encoding/json"
	"os"
	"path/filepath"
	"testing"
)

// The fixtures name the suffix each name ends in; redaction reads only
// _secret and _url, so any other suffix means neither.
func TestSuffixMatchFixtures(t *testing.T) {
	data, err := os.ReadFile(filepath.Join(fixturesDir(), "suffix_match.json"))
	if err != nil {
		t.Fatal(err)
	}
	var cases []struct {
		Name   string
		Suffix *string
	}
	if err := json.Unmarshal(data, &cases); err != nil {
		t.Fatal(err)
	}
	for _, c := range cases {
		wantSecret := c.Suffix != nil && *c.Suffix == "_secret"
		wantURL := c.Suffix != nil && *c.Suffix == "_url"
		if got := hasSuffix(c.Name, suffixSecret); got != wantSecret {
			t.Errorf("hasSuffix(%q, _secret) = %t, want %t", c.Name, got, wantSecret)
		}
		if got := hasSuffix(c.Name, suffixURL); got != wantURL {
			t.Errorf("hasSuffix(%q, _url) = %t, want %t", c.Name, got, wantURL)
		}
		redacted := Redactor{}.Value(map[string]any{c.Name: "x"}).(map[string]any)[c.Name] == "***"
		if redacted != wantSecret {
			t.Errorf("redacting %q masked it: %t, want %t", c.Name, redacted, wantSecret)
		}
	}
}
