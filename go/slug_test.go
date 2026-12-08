package afdata

import (
	"encoding/json"
	"os"
	"path/filepath"
	"testing"
)

func TestSharedSlugFixtures(t *testing.T) {
	data, err := os.ReadFile(filepath.Join(fixturesDir(), "slug.json"))
	if err != nil {
		t.Fatal(err)
	}
	var rows [][2]json.RawMessage
	if err := json.Unmarshal(data, &rows); err != nil {
		t.Fatal(err)
	}
	for _, row := range rows {
		var value string
		var valid bool
		if err := json.Unmarshal(row[0], &value); err != nil {
			t.Fatal(err)
		}
		if err := json.Unmarshal(row[1], &valid); err != nil {
			t.Fatal(err)
		}
		if got := IsValidSlug(value); got != valid {
			t.Errorf("IsValidSlug(%q) = %t, want %t", value, got, valid)
		}
	}
}
