package afdata

import (
	"encoding/json"
	"errors"
	"fmt"
	"maps"
	"math"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
	"time"
)

func fixturesDir() string {
	_, file, _, _ := runtime.Caller(0)
	return filepath.Join(filepath.Dir(file), "..", "spec", "fixtures")
}

func loadFixture(name string) []map[string]any {
	data, err := os.ReadFile(filepath.Join(fixturesDir(), name))
	if err != nil {
		panic(fmt.Sprintf("failed to read %s: %v", name, err))
	}
	var result []map[string]any
	if err := json.Unmarshal(data, &result); err != nil {
		panic(fmt.Sprintf("failed to parse %s: %v", name, err))
	}
	return result
}

func loadFixtureObject(name string) map[string]any {
	data, err := os.ReadFile(filepath.Join(fixturesDir(), name))
	if err != nil {
		panic(fmt.Sprintf("failed to read %s: %v", name, err))
	}
	var result map[string]any
	if err := json.Unmarshal(data, &result); err != nil {
		panic(fmt.Sprintf("failed to parse %s: %v", name, err))
	}
	return result
}

// routeOf reads a fixture route: a string is an object key, null an array element.
func routeOf(steps []any) []*string {
	route := make([]*string, len(steps))
	for i, step := range steps {
		if step != nil {
			key := step.(string)
			route[i] = &key
		}
	}
	return route
}

func keyRoute(keys ...string) []*string {
	steps := make([]any, len(keys))
	for i, key := range keys {
		steps[i] = key
	}
	return routeOf(steps)
}

func redactorFromCase(tc map[string]any) Redactor {
	opts, _ := tc["options"].(map[string]any)
	redactor := Redactor{}
	if routes, ok := opts["foreign"].([]any); ok {
		for _, route := range routes {
			redactor.ForeignAt = append(redactor.ForeignAt, routeOf(route.([]any)))
		}
	}
	if names, ok := opts["secret_names"].([]any); ok {
		for _, name := range names {
			redactor.SecretNames = append(redactor.SecretNames, name.(string))
		}
	}
	if names, ok := opts["url_names"].([]any); ok {
		for _, name := range names {
			redactor.URLNames = append(redactor.URLNames, name.(string))
		}
	}
	if routes, ok := opts["reveal_at"].([]any); ok {
		for _, route := range routes {
			redactor.RevealAt = append(redactor.RevealAt, routeOf(route.([]any)))
		}
	}
	return redactor
}

type secretStringFunc func()

func (secretStringFunc) String() string {
	return "sk-live-123"
}

// --- Redact fixtures ---

func TestRedactURLFixtures(t *testing.T) {
	for _, tc := range loadFixture("redact_url.json") {
		name := tc["name"].(string)
		t.Run(name, func(t *testing.T) {
			input := tc["input"].(string)
			expected := tc["expected"].(string)
			options := redactorFromCase(tc)
			got := options.URL(input)
			if got != expected {
				t.Errorf("got %q, want %q", got, expected)
			}
		})
	}
}

func TestRedactURLsInTextFixtures(t *testing.T) {
	for _, tc := range loadFixture("redact_urls_in_text.json") {
		name := tc["name"].(string)
		t.Run(name, func(t *testing.T) {
			input := tc["input"].(string)
			expected := tc["expected"].(string)
			got := redactorFromCase(tc).URLsInText(input)
			if got != expected {
				t.Errorf("got %q, want %q", got, expected)
			}
		})
	}
}

func TestRedactArgvFixtures(t *testing.T) {
	for _, tc := range loadFixture("redact_argv.json") {
		name := tc["name"].(string)
		t.Run(name, func(t *testing.T) {
			input := toStringSlice(tc["input"])
			expected := toStringSlice(tc["expected"])
			got := redactorFromCase(tc).Argv(input)
			if len(got) != len(expected) {
				t.Fatalf("got %q, want %q", got, expected)
			}
			for i := range expected {
				if got[i] != expected[i] {
					t.Errorf("argv[%d] = %q, want %q (full: %q)", i, got[i], expected[i], got)
				}
			}
		})
	}
}

func TestRedactArgvDefaultHelperMatchesDefaultRedactor(t *testing.T) {
	args := []string{"tool", "--api-key-secret=sk-live"}
	got := RedactArgv(args)
	want := Redactor{}.Argv(args)
	if len(got) != len(want) || got[1] != want[1] {
		t.Errorf("RedactArgv = %q, Redactor{}.Argv = %q", got, want)
	}
}

func toStringSlice(value any) []string {
	items := value.([]any)
	out := make([]string, 0, len(items))
	for _, item := range items {
		out = append(out, item.(string))
	}
	return out
}

// --- URL fragments carry secrets too ---

func TestRedactURLFragmentParamsRedactedLikeQueryParams(t *testing.T) {
	assertEqual(t,
		RedactURLSecrets("https://h/p?token_secret=QUERYLEAK#token_secret=FRAGLEAK"),
		"https://h/p?token_secret=***#token_secret=***")
}

func TestRedactURLFragmentParamsRedactedWithoutAQuery(t *testing.T) {
	// The OAuth implicit-flow shape: the credential exists only after '#'.
	assertEqual(t,
		RedactURLSecrets("https://h/cb#access_token_secret=abc&state=xyz"),
		"https://h/cb#access_token_secret=***&state=xyz")
}

func TestRedactURLFragmentWithoutParamsIsPreserved(t *testing.T) {
	for _, rawURL := range []string{
		"https://h/p?a=1#section",
		"https://h/p#",
		"https://h/p#a/b?c",
	} {
		assertEqual(t, RedactURLSecrets(rawURL), rawURL)
	}
}

func TestRedactURLFragmentHonorsSecretNames(t *testing.T) {
	redactor := Redactor{SecretNames: []string{"token"}}
	assertEqual(t,
		redactor.URL("https://h/cb#token=abc&page=2"),
		"https://h/cb#token=***&page=2")
}

// --- One redaction meaning across value, argv, url ---

func scopedSecretValue() map[string]any {
	return map[string]any{
		"result": map[string]any{"api_key_secret": "sk-result"},
		"trace":  map[string]any{"api_key_secret": "sk-trace"},
	}
}

func secretArgv() []string {
	return []string{"tool", "--api-key-secret=sk-live"}
}

func assertValueEqual(t *testing.T, got any, want map[string]any) {
	t.Helper()
	gotJSON, _ := json.Marshal(got)
	wantJSON, _ := json.Marshal(want)
	if string(gotJSON) != string(wantJSON) {
		t.Errorf("value got %s, want %s", gotJSON, wantJSON)
	}
}

func assertArgvEqual(t *testing.T, got, want []string) {
	t.Helper()
	if len(got) != len(want) {
		t.Fatalf("argv got %q, want %q", got, want)
	}
	for i := range want {
		if got[i] != want[i] {
			t.Errorf("argv[%d] = %q, want %q (full: %q)", i, got[i], want[i], got)
		}
	}
}

func TestDefaultRedactorRedactsEveryPath(t *testing.T) {
	redactor := Redactor{}
	assertValueEqual(t, redactor.Value(scopedSecretValue()), map[string]any{
		"result": map[string]any{"api_key_secret": "***"},
		"trace":  map[string]any{"api_key_secret": "***"},
	})
	assertArgvEqual(t, redactor.Argv(secretArgv()), []string{"tool", "--api-key-secret=***"})
	assertEqual(t,
		redactor.URL("https://u:pw@h/cb?token_secret=abc"),
		"https://u:***@h/cb?token_secret=***")
}

func TestForeignRegionScopesAValueButNotArgvOrURL(t *testing.T) {
	for _, route := range [][]*string{keyRoute("result"), {}} {
		redactor := Redactor{ForeignAt: [][]*string{route}}
		// A command line and a bare URL take no regions.
		assertArgvEqual(t, redactor.Argv(secretArgv()), []string{"tool", "--api-key-secret=***"})
		assertEqual(t,
			redactor.URL("https://u:pw@h/cb?token_secret=abc"),
			"https://u:***@h/cb?token_secret=***")
		assertEqual(t,
			redactor.URLsInText("see https://u:pw@h/"),
			"see https://u:***@h/")
	}
	redactor := Redactor{ForeignAt: [][]*string{keyRoute("result")}}
	assertValueEqual(t, redactor.Value(scopedSecretValue()), map[string]any{
		"result": map[string]any{"api_key_secret": "sk-result"},
		"trace":  map[string]any{"api_key_secret": "***"},
	})
}

func TestNamesInsideAForeignRegionAreNotRead(t *testing.T) {
	redactor := Redactor{ForeignAt: [][]*string{
		keyRoute("rows"), keyRoute("vault_secret", "rows"), keyRoute("link_url"),
	}}
	if redactor.IsSecretPath(keyRoute("rows", "key_secret")) {
		t.Error("a name inside a region was read")
	}
	if !redactor.IsSecretPath(keyRoute("key_secret")) ||
		!redactor.IsSecretPath(keyRoute("vault_secret", "rows", "a")) {
		t.Error("a name on the route to a region lost its meaning")
	}
	assertValueEqual(t, redactor.Value(map[string]any{
		"rows":         []any{map[string]any{"key_secret": "k", "home_url": "https://u:p@h/"}},
		"vault_secret": map[string]any{"rows": 1},
		"link_url":     map[string]any{"key_secret": "https://u:p@h/"},
	}), map[string]any{
		"rows":         []any{map[string]any{"key_secret": "k", "home_url": "https://u:p@h/"}},
		"vault_secret": "***",
		"link_url":     map[string]any{"key_secret": "https://u:***@h/"},
	})
}

func TestForeignRegionHasNoRedactionDepthBound(t *testing.T) {
	// A route below the whole-value bound is cut; the same route inside a
	// region is not cut by the walk.
	steps := make([]any, maxDepth+4)
	for i := range steps {
		steps[i] = "k"
	}
	route := routeOf(steps)
	if got := (Redactor{}).ValueAt(route, "leaf"); got != maxDepthMarker {
		t.Errorf("outside a region: %v", got)
	}
	if got := (Redactor{ForeignAt: [][]*string{keyRoute("k")}}).ValueAt(route, "leaf"); got != "leaf" {
		t.Errorf("inside a region: %v", got)
	}
}

func TestARoutedNodeEqualsTheSameNodeInTheRedactedWhole(t *testing.T) {
	document := func() map[string]any {
		return map[string]any{
			"name":         "console",
			"endpoint_url": "https://reviewer:pw@h/?token_secret=t&page=2",
			"mirror_url": []any{
				"https://u:pw@a/",
				map[string]any{"nested": "https://u:pw@b/", "key_secret": "k", "plain": "mailto:x@y.z"},
			},
			"vault_secret":  map[string]any{"inner": map[string]any{"leaf": "x"}, "list": []any{1, 2}, "gone": nil},
			"absent_secret": nil,
			"api_token":     "configured-name",
			"servers": []any{
				map[string]any{"name": "api_secret", "port": 1, "password_secret": "p", "hook_url": "https://u:pw@d/"},
			},
			"trace":        map[string]any{"session_secret": "s", "callback_url": "https://u:pw@c/", "step": 3},
			"shown_secret": "visible",
		}
	}
	var compare func(r Redactor, raw, shown any, route []*string)
	compare = func(r Redactor, raw, shown any, route []*string) {
		// ValueAt may redact its argument's copy; raw stays as written.
		if got := r.ValueAt(route, raw); !deepEqual(got, shown) {
			t.Errorf("route of %d steps: got %#v, want %#v", len(route), got, shown)
		}
		switch node := raw.(type) {
		case map[string]any:
			for key, child := range node {
				key := key
				next := shown
				if m, ok := shown.(map[string]any); ok {
					next = m[key]
				}
				compare(r, child, next, append(route[:len(route):len(route)], &key))
			}
		case []any:
			for i, child := range node {
				next := shown
				if list, ok := shown.([]any); ok {
					next = list[i]
				}
				compare(r, child, next, append(route[:len(route):len(route)], nil))
			}
		}
	}
	regions := [][]any{
		{"nowhere", nil}, {"trace"}, {"servers", nil}, {"vault_secret", "inner"},
		{"mirror_url"}, {"mirror_url", nil}, {},
	}
	for _, region := range regions {
		redactor := Redactor{
			SecretNames: []string{"api_token"},
			RevealAt:    [][]*string{keyRoute("shown_secret")},
			ForeignAt:   [][]*string{routeOf(region)},
		}
		compare(redactor, document(), redactor.Value(document()), nil)
	}
}

func TestRedactFixtures(t *testing.T) {
	for _, tc := range loadFixture("redact.json") {
		name := tc["name"].(string)
		t.Run(name, func(t *testing.T) {
			// Use RedactedValue instead of in-place redaction
			got := redactorFromCase(tc).Value(tc["input"])

			b2, _ := json.Marshal(tc["expected"])
			var expected any
			json.Unmarshal(b2, &expected)

			gotJSON, _ := json.Marshal(got)
			expJSON, _ := json.Marshal(expected)
			if string(gotJSON) != string(expJSON) {
				t.Errorf("got %s, want %s", gotJSON, expJSON)
			}
		})
	}
}

func TestRedactionOptionsFixtures(t *testing.T) {
	for _, tc := range loadFixture("redaction_options.json") {
		name := tc["name"].(string)
		t.Run(name, func(t *testing.T) {
			options := redactorFromCase(tc)
			expected := tc["expected"]

			got := options.Value(tc["input"])
			gotJSON, _ := json.Marshal(got)
			expJSON, _ := json.Marshal(expected)
			if string(gotJSON) != string(expJSON) {
				t.Errorf("redacted value got %s, want %s", gotJSON, expJSON)
			}

			jsonLine := Render(tc["input"], OutputFormatJSON, options)
			var gotOutput any
			if err := json.Unmarshal([]byte(jsonLine), &gotOutput); err != nil {
				t.Fatalf("invalid JSON output: %v (%s)", err, jsonLine)
			}
			gotJSON, _ = json.Marshal(gotOutput)
			if string(gotJSON) != string(expJSON) {
				t.Errorf("json output got %s, want %s", gotJSON, expJSON)
			}

			if expectedYAML, ok := tc["expected_yaml"].(string); ok {
				if got := Render(tc["input"], OutputFormatYAML, options); got != expectedYAML {
					t.Errorf("yaml got %q, want %q", got, expectedYAML)
				}
			}
			if expectedPlain, ok := tc["expected_plain"].(string); ok {
				if got := Render(tc["input"], OutputFormatPlain, options); got != expectedPlain {
					t.Errorf("plain got %q, want %q", got, expectedPlain)
				}
			}
		})
	}
}

func TestSecurityFixtures(t *testing.T) {
	fixture := loadFixtureObject("security.json")
	for _, tc := range mapSliceFromAny(t, fixture["redaction_cases"]) {
		name := tc["name"].(string)
		t.Run("redaction/"+name, func(t *testing.T) {
			options := redactorFromCase(tc)
			expected := tc["expected"]
			got := options.Value(tc["input"])
			gotJSON, _ := json.Marshal(got)
			expJSON, _ := json.Marshal(expected)
			if string(gotJSON) != string(expJSON) {
				t.Fatalf("redacted value got %s, want %s", gotJSON, expJSON)
			}
			outputs := []string{
				Render(tc["input"], OutputFormatJSON, options),
				Render(tc["input"], OutputFormatYAML, options),
				Render(tc["input"], OutputFormatPlain, options),
			}
			for _, output := range outputs {
				for _, needle := range stringSliceFromAny(t, tc["must_contain"]) {
					if !strings.Contains(output, needle) {
						t.Fatalf("output missing %q: %s", needle, output)
					}
				}
				for _, needle := range stringSliceFromAny(t, tc["must_not_contain"]) {
					if strings.Contains(output, needle) {
						t.Fatalf("output leaked %q: %s", needle, output)
					}
				}
			}
		})
	}
}

func mapSliceFromAny(t *testing.T, value any) []map[string]any {
	t.Helper()
	items, ok := value.([]any)
	if !ok {
		t.Fatalf("value must be array: %#v", value)
	}
	result := make([]map[string]any, 0, len(items))
	for _, item := range items {
		m, ok := item.(map[string]any)
		if !ok {
			t.Fatalf("value must contain objects: %#v", value)
		}
		result = append(result, m)
	}
	return result
}

func stringSliceFromAny(t *testing.T, value any) []string {
	t.Helper()
	items, ok := value.([]any)
	if !ok {
		t.Fatalf("value must be array: %#v", value)
	}
	result := make([]string, 0, len(items))
	for _, item := range items {
		s, ok := item.(string)
		if !ok {
			t.Fatalf("value must contain strings: %#v", value)
		}
		result = append(result, s)
	}
	return result
}

// --- Protocol fixtures ---

func TestProtocolFixtures(t *testing.T) {
	for _, tc := range loadFixture("protocol.json") {
		name := tc["name"].(string)
		t.Run(name, func(t *testing.T) {
			if invalid, ok := tc["invalid"]; ok {
				if err := ValidateProtocolEvent(invalid); err == nil {
					t.Fatalf("invalid event unexpectedly passed")
				}
				return
			}
			typ := tc["type"].(string)
			args := tc["args"].(map[string]any)

			var result map[string]any
			switch typ {
			case "result":
				event := NewJSONResult(args["result"]).Build()
				result = event.Value()
			case "result_trace":
				event := NewJSONResult(args["result"]).Trace(args["trace"].(map[string]any)).Build()
				result = event.Value()
			case "error":
				event, _ := NewJSONError(args["code"].(string), args["message"].(string)).Build()
				result = event.Value()
			case "error_trace":
				event, _ := NewJSONError(args["code"].(string), args["message"].(string)).
					Trace(args["trace"].(map[string]any)).Build()
				result = event.Value()
			case "error_hint":
				hint := ""
				if h, ok := args["hint"].(string); ok {
					hint = h
				}
				event, _ := NewJSONError(args["code"].(string), args["message"].(string)).
					Hint(hint).Build()
				result = event.Value()
			case "error_retryable":
				retryable := false
				if r, ok := args["retryable"].(bool); ok {
					retryable = r
				}
				event, _ := NewJSONError(args["code"].(string), args["message"].(string)).
					Retryable(retryable).Build()
				result = event.Value()
			case "error_extension_fields":
				fields := args["fields"].(map[string]any)
				event, _ := NewJSONError(args["code"].(string), args["message"].(string)).
					Fields(fields).Build()
				result = event.Value()
			case "data":
				result = NewJSONData(args["data"]).Build().Value()
			case "data_trace":
				result = NewJSONData(args["data"]).Trace(args["trace"].(map[string]any)).Build().Value()
			case "progress":
				payload := map[string]any{"message": args["message"]}
				if fields, ok := args["fields"].(map[string]any); ok {
					maps.Copy(payload, fields)
				}
				event := NewJSONProgress(payload).Build()
				result = event.Value()
			case "log":
				payload := map[string]any{"level": args["level"], "message": args["message"]}
				if fields, ok := args["fields"].(map[string]any); ok {
					maps.Copy(payload, fields)
				}
				event := NewJSONLog(payload).Build()
				result = event.Value()
			default:
				t.Fatalf("unknown type: %s", typ)
			}

			if err := ValidateProtocolEvent(result); err != nil {
				t.Fatalf("invalid event: %v", err)
			}
			if expected, ok := tc["expected"]; ok {
				// 0.16: All builder cases must pass deep equality against expected.
				exp := expected.(map[string]any)
				gotJSON, _ := json.Marshal(result)
				expJSON, _ := json.Marshal(exp)
				if string(gotJSON) != string(expJSON) {
					t.Errorf("got %s, want %s", gotJSON, expJSON)
				}
			}
		})
	}
}

func TestProtocolStreamFixtures(t *testing.T) {
	for _, tc := range loadFixture("protocol_streams.json") {
		name := tc["name"].(string)
		t.Run(name, func(t *testing.T) {
			valid := tc["valid"].(bool)
			events := tc["events"].([]any)
			err := ValidateProtocolStream(events)
			if valid && err != nil {
				t.Fatalf("valid stream failed: %v", err)
			}
			if !valid && err == nil {
				t.Fatalf("invalid stream unexpectedly passed")
			}
		})
	}
}

func TestViolationsMatchSharedFixtures(t *testing.T) {
	for _, tc := range loadFixture("protocol_violations.json") {
		name := tc["name"].(string)
		events := tc["events"].([]any)
		expected := tc["violations"].([]any)

		found := []any{}
		if err := ValidateProtocolStream(events); err != nil {
			var violations Violations
			if !errors.As(err, &violations) || len(violations) == 0 {
				t.Fatalf("%s: not Violations: %#v", name, err)
			}
			var first *Violation
			if !errors.As(err, &first) || first != violations[0] {
				t.Errorf("%s: errors.As did not reach the first violation", name)
			}
			for _, v := range violations {
				found = append(found, []any{v.RuleID, v.Pointer, v.Message})
			}
		}
		if !deepEqual(found, expected) {
			t.Errorf("%s: got %v, want %v", name, found, expected)
		}

		for index, event := range events {
			prefix := fmt.Sprintf("/%d", index)
			var want []any
			for _, item := range expected {
				pair := item.([]any)
				if !strings.HasPrefix(pair[0].(string), "stream_") && strings.HasPrefix(pair[1].(string), prefix) {
					want = pair
					break
				}
			}
			var alone []any
			if err := ValidateProtocolEvent(event); err != nil {
				v, ok := err.(*Violation)
				if !ok || v == nil || v.Error() != v.Message {
					t.Fatalf("%s: not a *Violation: %#v", name, err)
				}
				alone = []any{v.RuleID, prefix + v.Pointer, v.Message}
			}
			if !deepEqual(alone, want) {
				t.Errorf("%s: event %d alone: got %v, want %v", name, index, alone, want)
			}
		}
	}
}

func TestUnexpectedFieldViolationIsDeterministic(t *testing.T) {
	event := map[string]any{"kind": "result", "result": 1, "zeta": 1, "alpha": 1, "mid": 1}
	for i := 0; i < 50; i++ {
		var v *Violation
		if !errors.As(ValidateProtocolEvent(event), &v) || v.Pointer != "/alpha" {
			t.Fatalf("got %#v", v)
		}
	}
}

func TestErrorBuilderRejectsReservedExtensionFields(t *testing.T) {
	// In 0.16, reserved field writes are errors returned by Build(), not silently ignored
	builder := NewJSONError("explicit", "message").
		Fields(map[string]any{
			"code": "wrong", "message": "wrong", "hint": "wrong", "detail": 1,
		})
	_, err := builder.Build()
	if err == nil {
		t.Fatalf("expected error for reserved field, got nil")
	}
}

// --- Helper fixtures ---

func TestHelperFixtures(t *testing.T) {
	for _, tc := range loadFixture("helpers.json") {
		name := tc["name"].(string)
		cases := tc["cases"].([]any)

		switch name {
		case "normalize_utc_offset":
			for _, c := range cases {
				pair := c.([]any)
				input := pair[0].(string)
				t.Run(fmt.Sprintf("normalize_utc_offset_%s", input), func(t *testing.T) {
					got, ok := NormalizeUTCOffset(input)
					if pair[1] == nil {
						if ok {
							t.Errorf("NormalizeUTCOffset(%q) = %q, want error", input, got)
						}
					} else {
						expected := pair[1].(string)
						if !ok || got != expected {
							t.Errorf("NormalizeUTCOffset(%q) = (%q, %v), want %q", input, got, ok, expected)
						}
					}
				})
			}
		case "is_valid_rfc3339_date":
			for _, c := range cases {
				pair := c.([]any)
				input := pair[0].(string)
				expected := pair[1].(bool)
				t.Run(fmt.Sprintf("is_valid_rfc3339_date_%s", input), func(t *testing.T) {
					got := IsValidRFC3339Date(input)
					if got != expected {
						t.Errorf("IsValidRFC3339Date(%q) = %v, want %v", input, got, expected)
					}
				})
			}
		case "is_valid_rfc3339_time":
			for _, c := range cases {
				pair := c.([]any)
				input := pair[0].(string)
				expected := pair[1].(bool)
				t.Run(fmt.Sprintf("is_valid_rfc3339_time_%s", input), func(t *testing.T) {
					got := IsValidRFC3339Time(input)
					if got != expected {
						t.Errorf("IsValidRFC3339Time(%q) = %v, want %v", input, got, expected)
					}
				})
			}
		case "is_valid_bcp47":
			for _, c := range cases {
				pair := c.([]any)
				input := pair[0].(string)
				expected := pair[1].(bool)
				t.Run(fmt.Sprintf("is_valid_bcp47_%s", input), func(t *testing.T) {
					got := IsValidBCP47(input)
					if got != expected {
						t.Errorf("IsValidBCP47(%q) = %v, want %v", input, got, expected)
					}
				})
			}
		case "is_valid_rfc3339":
			for _, c := range cases {
				pair := c.([]any)
				input := pair[0].(string)
				expected := pair[1].(bool)
				t.Run(fmt.Sprintf("is_valid_rfc3339_%s", input), func(t *testing.T) {
					got := IsValidRFC3339(input)
					if got != expected {
						t.Errorf("IsValidRFC3339(%q) = %v, want %v", input, got, expected)
					}
				})
			}
		default:
			t.Fatalf("unknown helper: %s", name)
		}
	}
}

func TestOutputFormatFixtures(t *testing.T) {
	for _, tc := range loadFixture("output_formats.json") {
		name := tc["name"].(string)
		t.Run(name, func(t *testing.T) {
			input := tc["input"]
			expectedJSON := tc["expected_json"]
			expectedYAML := tc["expected_yaml"].(string)

			jsonLine := Render(input, OutputFormatJSON, Redactor{})
			var gotJSON any
			if err := json.Unmarshal([]byte(jsonLine), &gotJSON); err != nil {
				t.Fatalf("invalid JSON output: %v (%s)", err, jsonLine)
			}
			gotJSONBytes, _ := json.Marshal(gotJSON)
			expJSONBytes, _ := json.Marshal(expectedJSON)
			if string(gotJSONBytes) != string(expJSONBytes) {
				t.Errorf("json mismatch: got %s, want %s", gotJSONBytes, expJSONBytes)
			}
			if expectedText, ok := tc["expected_json_text"].(string); ok && jsonLine != expectedText {
				t.Errorf("json text mismatch: got %q, want %q", jsonLine, expectedText)
			}

			if got := Render(input, OutputFormatYAML, Redactor{}); got != expectedYAML {
				t.Errorf("yaml mismatch: got %q, want %q", got, expectedYAML)
			}
			if expectedPlain, ok := tc["expected_plain"].(string); ok {
				if got := Render(input, OutputFormatPlain, Redactor{}); got != expectedPlain {
					t.Errorf("plain mismatch: got %q, want %q", got, expectedPlain)
				}
			}
		})
	}
}

func TestOutputYamlKeepsSuffixKeysAndStructure(t *testing.T) {
	options := Redactor{ForeignAt: [][]*string{keyRoute("rows")}}
	out := Render(map[string]any{
		"code": "result",
		"rows": []any{map[string]any{
			"api_key_secret": "sk-live-1",
			"duration_ms":    int64(42),
		}},
		"trace": map[string]any{"request_secret": "top-secret"},
	}, OutputFormatYAML, options)

	assertContains(t, out, "rows:\n  -")
	assertContains(t, out, `api_key_secret: "sk-live-1"`)
	assertContains(t, out, "duration_ms: 42")
	assertContains(t, out, `request_secret: "***"`)
	assertNotContains(t, out, `duration: "42ms"`)
}

func TestOutputPlainKeepsSuffixKeysAndRedactsTrace(t *testing.T) {
	options := Redactor{ForeignAt: [][]*string{keyRoute("result")}}
	out := Render(map[string]any{
		"duration_ms": int64(42),
		"result":      map[string]any{"api_key_secret": "sk-live-1"},
		"trace":       map[string]any{"request_secret": "top-secret"},
	}, OutputFormatPlain, options)

	assertEqual(t, out, `duration_ms=42 result.api_key_secret="sk-live-1" trace.request_secret="***"`)
}

// --- Output JSON tests ---

func TestOutputJsonSingleLine(t *testing.T) {
	got := Render(map[string]any{"a": 1, "b": 2}, OutputFormatJSON, Redactor{})
	if got[0] != '{' || got[len(got)-1] != '}' {
		t.Errorf("expected JSON object, got %s", got)
	}
	for _, c := range got {
		if c == '\n' {
			t.Error("OutputJson should be single-line")
		}
	}
}

func TestOutputJsonSecretsRedacted(t *testing.T) {
	got := Render(map[string]any{"api_key_secret": "sk-123", "name": "alice"}, OutputFormatJSON, Redactor{})
	assertContains(t, got, `"api_key_secret":"***"`)
	assertContains(t, got, `"name":"alice"`)
}

func TestOutputJsonOriginalKeys(t *testing.T) {
	got := Render(map[string]any{"latency_ms": 150}, OutputFormatJSON, Redactor{})
	assertContains(t, got, `"latency_ms"`)
}

func TestOutputJsonRawValues(t *testing.T) {
	got := Render(map[string]any{"latency_ms": 1500}, OutputFormatJSON, Redactor{})
	assertContains(t, got, `"latency_ms":1500`)
}

func TestOutputJsonNonStringSecretRedacted(t *testing.T) {
	got := Render(map[string]any{"count_secret": 42}, OutputFormatJSON, Redactor{})
	assertContains(t, got, `"count_secret":"***"`)
}

func TestOutputJsonNestedSecretsRedacted(t *testing.T) {
	got := Render(map[string]any{
		"trace": map[string]any{"api_key_secret": "sk-123", "duration_ms": 150},
	}, OutputFormatJSON, Redactor{})
	assertContains(t, got, `"api_key_secret":"***"`)
	assertContains(t, got, `"duration_ms":150`)
}

func TestOutputJsonLeavesAForeignRegionAsWritten(t *testing.T) {
	got := Render(map[string]any{
		"code":   "ok",
		"result": map[string]any{"api_key_secret": "sk-live-123"},
		"trace":  map[string]any{"request_secret": "top-secret"},
	}, OutputFormatJSON, Redactor{ForeignAt: [][]*string{keyRoute("result")}})
	assertContains(t, got, `"request_secret":"***"`)
	assertContains(t, got, `"api_key_secret":"sk-live-123"`)
}

func TestRedactedValueReturnsSafeCopy(t *testing.T) {
	input := map[string]any{
		"api_key_secret": "sk-live-123",
		"nested":         map[string]any{"token_secret": "tok"},
	}
	got := RedactedValue(input).(map[string]any)
	nested := got["nested"].(map[string]any)
	if got["api_key_secret"] != "***" {
		t.Errorf("api_key_secret = %v, want ***", got["api_key_secret"])
	}
	if nested["token_secret"] != "***" {
		t.Errorf("token_secret = %v, want ***", nested["token_secret"])
	}
	if input["api_key_secret"] != "sk-live-123" {
		t.Error("RedactedValue mutated the input")
	}
}

func TestRedactedValueRedactsSecretSubtreeByDefault(t *testing.T) {
	input := map[string]any{
		"db_secret": map[string]any{"password_secret": "real", "host": "localhost"},
	}
	defaultValue := RedactedValue(input).(map[string]any)
	if defaultValue["db_secret"] != "***" {
		t.Fatalf("db_secret = %#v, want ***", defaultValue["db_secret"])
	}
}

func TestMaxDepthMarkerIsNotSecretRedactionMarker(t *testing.T) {
	var input any = "leaf"
	for i := 0; i < 300; i++ {
		input = map[string]any{"next": input}
	}
	out := Render(input, OutputFormatJSON, Redactor{})
	if !strings.Contains(out, `<afdata:max-depth>`) && !strings.Contains(out, `\u003cafdata:max-depth\u003e`) {
		t.Fatalf("missing max-depth marker: %s", out)
	}
	if strings.Contains(out, "***") {
		t.Fatalf("max-depth path must not use secret redaction marker: %s", out)
	}
}

func TestOutputJsonUnsupportedValueDoesNotCollapseToNull(t *testing.T) {
	got := Render(map[string]any{
		"message": "bad",
		"code":    "info",
		"meta": map[string]any{
			"api_key_secret": "sk-live-123",
			"bad":            func() {},
		},
	}, OutputFormatJSON, Redactor{})

	var parsed map[string]any
	if err := json.Unmarshal([]byte(got), &parsed); err != nil {
		t.Fatalf("failed to parse OutputJson: %v (%s)", err, got)
	}
	if parsed["message"] != "bad" {
		t.Errorf("message = %v, want bad", parsed["message"])
	}
	if parsed["code"] != "info" {
		t.Errorf("code = %v, want info", parsed["code"])
	}
	meta, ok := parsed["meta"].(map[string]any)
	if !ok {
		t.Fatalf("meta should be object, got %T (%v)", parsed["meta"], parsed["meta"])
	}
	if meta["api_key_secret"] != "***" {
		t.Errorf("api_key_secret = %v, want ***", meta["api_key_secret"])
	}
	if _, ok := meta["bad"]; !ok {
		t.Error("expected meta.bad to be present")
	}
}

func TestOutputJsonStructWithUnsupportedFieldDoesNotLeakSecrets(t *testing.T) {
	type badMeta struct {
		APIKeySecret string `json:"api_key_secret"`
		Fn           func() `json:"fn"`
	}

	got := Render(map[string]any{
		"meta": badMeta{
			APIKeySecret: "sk-live-123",
			Fn:           func() {},
		},
	}, OutputFormatJSON, Redactor{})

	assertNotContains(t, got, "sk-live-123")

	var parsed map[string]any
	if err := json.Unmarshal([]byte(got), &parsed); err != nil {
		t.Fatalf("failed to parse OutputJson: %v (%s)", err, got)
	}
	meta, ok := parsed["meta"].(map[string]any)
	if !ok {
		t.Fatalf("expected meta to be object, got %T (%v)", parsed["meta"], parsed["meta"])
	}
	if meta["fn"] != "<unsupported:func()>" {
		t.Errorf("meta.fn = %v, want <unsupported:func()>", meta["fn"])
	}
	if meta["api_key_secret"] != "***" {
		t.Errorf("meta.api_key_secret = %v, want ***", meta["api_key_secret"])
	}
}

func TestOutputYamlUnsupportedStructDoesNotLeakSecrets(t *testing.T) {
	type badMeta struct {
		APIKeySecret string `json:"api_key_secret"`
		Fn           func() `json:"fn"`
	}

	got := Render(map[string]any{
		"meta": badMeta{APIKeySecret: "sk-live-123", Fn: func() {}},
	}, OutputFormatYAML, Redactor{})

	assertContains(t, got, "<unsupported:")
	assertNotContains(t, got, "sk-live-123")
	assertNotContains(t, got, "0x")
}

func TestOutputPlainUnsupportedStructDoesNotLeakSecrets(t *testing.T) {
	type badMeta struct {
		APIKeySecret string `json:"api_key_secret"`
		Fn           func() `json:"fn"`
	}

	got := Render(map[string]any{
		"meta": badMeta{APIKeySecret: "sk-live-123", Fn: func() {}},
	}, OutputFormatPlain, Redactor{})

	assertContains(t, got, "<unsupported:")
	assertNotContains(t, got, "sk-live-123")
	assertNotContains(t, got, "0x")
}

func TestOutputPlainUnsupportedStringerDoesNotLeakSecrets(t *testing.T) {
	got := Render(map[string]any{"meta": secretStringFunc(func() {})}, OutputFormatPlain, Redactor{})

	assertContains(t, got, "<unsupported:")
	assertNotContains(t, got, "sk-live-123")
}

func TestOutputJsonCircularReferenceMapDoesNotCrash(t *testing.T) {
	v := map[string]any{}
	v["self"] = v

	got := Render(v, OutputFormatJSON, Redactor{})

	var parsed map[string]any
	if err := json.Unmarshal([]byte(got), &parsed); err != nil {
		t.Fatalf("failed to parse OutputJson: %v (%s)", err, got)
	}
	if parsed["self"] != "<unsupported:circular>" {
		t.Errorf("self = %v, want <unsupported:circular>", parsed["self"])
	}
}

func TestOutputJsonCircularReferenceStillRedactsSecrets(t *testing.T) {
	v := map[string]any{
		"api_key_secret": "sk-live-123",
	}
	v["self"] = v

	got := Render(v, OutputFormatJSON, Redactor{})
	assertNotContains(t, got, "sk-live-123")

	var parsed map[string]any
	if err := json.Unmarshal([]byte(got), &parsed); err != nil {
		t.Fatalf("failed to parse OutputJson: %v (%s)", err, got)
	}
	if parsed["api_key_secret"] != "***" {
		t.Errorf("api_key_secret = %v, want ***", parsed["api_key_secret"])
	}
	if parsed["self"] != "<unsupported:circular>" {
		t.Errorf("self = %v, want <unsupported:circular>", parsed["self"])
	}
}

// --- Output YAML tests ---

func TestOutputYamlStartsWithSeparator(t *testing.T) {
	got := Render(map[string]any{"a": 1}, OutputFormatYAML, Redactor{})
	if len(got) < 3 || got[:3] != "---" {
		t.Errorf("expected YAML to start with ---, got %s", got)
	}
}

// YAML is structure-preserving, the same semantics as `json`: keys and values
// are never renamed or reformatted.

func TestOutputYamlKeepsSuffixKeys(t *testing.T) {
	got := Render(map[string]any{
		"latency_ms":         150,
		"ttl_s":              3600,
		"pause_ns":           450000,
		"query_us":           830,
		"file_bytes":         5242880,
		"cpu_percent":        85,
		"balance_msats":      50000,
		"withdrawn_sats":     1234,
		"reserve_btc":        0.5,
		"price_usd_cents":    999,
		"price_eur_cents":    850,
		"price_jpy":          1500,
		"deposit_usdt_cents": 1000,
		"timeout_minutes":    30,
		"validity_hours":     24,
		"cert_days":          365,
		"created_epoch_ms":   float64(1738886400000),
		"cached_epoch_s":     float64(1707868800),
		"expires_rfc3339":    "2026-02-14T10:30:00Z",
		"api_key_secret":     "sk-123",
		"user_name":          "alice",
	}, OutputFormatYAML, Redactor{})
	for _, key := range []string{
		"latency_ms", "ttl_s", "pause_ns", "query_us", "file_bytes",
		"cpu_percent", "balance_msats", "withdrawn_sats", "reserve_btc",
		"price_usd_cents", "price_eur_cents", "price_jpy", "deposit_usdt_cents",
		"timeout_minutes", "validity_hours", "cert_days", "created_epoch_ms",
		"cached_epoch_s", "expires_rfc3339", "api_key_secret", "user_name",
	} {
		if !strings.Contains(got, key+":") {
			t.Errorf("missing key %s: %s", key, got)
		}
	}
	// The secret value is still redacted; only its key is left alone.
	assertContains(t, got, `api_key_secret: "***"`)
	assertNotContains(t, got, "sk-123")
}

func TestOutputYamlNoSuffixKeysPassThrough(t *testing.T) {
	got := Render(map[string]any{"user_id": 123, "config_path": "a.yml"}, OutputFormatYAML, Redactor{})
	assertContains(t, got, "user_id: 123")
	assertContains(t, got, `config_path: "a.yml"`)
}

func TestOutputYamlUppercaseSecretKey(t *testing.T) {
	got := Render(map[string]any{"API_KEY_SECRET": "sk-123"}, OutputFormatYAML, Redactor{})
	assertContains(t, got, `API_KEY_SECRET: "***"`)
	assertNotContains(t, got, "sk-123")
}

func TestOutputYamlUppercaseSuffixKey(t *testing.T) {
	got := Render(map[string]any{"CACHE_TTL_S": 3600}, OutputFormatYAML, Redactor{})
	assertContains(t, got, "CACHE_TTL_S: 3600")
}

// --- YAML value formatting tests ---
// Suffixed values stay JSON-equivalent numbers and strings, never
// human-readable renderings of them.

func TestOutputYamlNumbersStayRawNotFormatted(t *testing.T) {
	got := Render(map[string]any{
		"latency_ms":         1280,
		"ttl_s":              3600,
		"pause_ns":           450000,
		"query_us":           830,
		"file_bytes":         5242880,
		"cpu_percent":        85,
		"success_percent":    95.5,
		"balance_msats":      50000000,
		"withdrawn_sats":     1234,
		"price_usd_cents":    9999,
		"price_eur_cents":    850,
		"price_jpy":          1500,
		"deposit_usdt_cents": 1000,
		"timeout_minutes":    30,
		"validity_hours":     24,
		"cert_days":          365,
	}, OutputFormatYAML, Redactor{})
	assertContains(t, got, "latency_ms: 1280")
	assertContains(t, got, "ttl_s: 3600")
	assertContains(t, got, "pause_ns: 450000")
	assertContains(t, got, "query_us: 830")
	assertContains(t, got, "file_bytes: 5242880")
	assertContains(t, got, "cpu_percent: 85")
	assertContains(t, got, "success_percent: 95.5")
	assertContains(t, got, "balance_msats: 50000000")
	assertContains(t, got, "withdrawn_sats: 1234")
	assertContains(t, got, "price_usd_cents: 9999")
	assertContains(t, got, "price_eur_cents: 850")
	assertContains(t, got, "price_jpy: 1500")
	assertContains(t, got, "deposit_usdt_cents: 1000")
	assertContains(t, got, "timeout_minutes: 30")
	assertContains(t, got, "validity_hours: 24")
	assertContains(t, got, "cert_days: 365")
	for _, lossy := range []string{
		"1.28s", "3600s", "450000ns", "830\u03bcs", "5.0MiB", "85%", "95.5%",
		"50000000msats", "1234sats", "$99.99", "\u20ac8.50", "\u00a51,500",
		"10.00 USDT", "30 minutes", "24 hours", "365 days",
	} {
		assertNotContains(t, got, lossy)
	}
}

func TestOutputYamlEpochAndRfc3339StayAsWrittenNotReformatted(t *testing.T) {
	got := Render(map[string]any{
		"created_epoch_ms": float64(1738886400000),
		"cached_epoch_s":   float64(1707868800),
		"expires_rfc3339":  "2026-02-14T10:30:00Z",
	}, OutputFormatYAML, Redactor{})
	assertContains(t, got, "created_epoch_ms: 1738886400000")
	assertContains(t, got, "cached_epoch_s: 1707868800")
	assertContains(t, got, `expires_rfc3339: "2026-02-14T10:30:00Z"`)
	assertNotContains(t, got, "2025-02-07T00:00:00.000Z")
	assertNotContains(t, got, "2024-02-14T00:00:00.000Z")
}

func TestOutputYamlFmtBtc(t *testing.T) {
	got := Render(map[string]any{"reserve_btc": 0.5}, OutputFormatYAML, Redactor{})
	assertContains(t, got, "reserve_btc: 0.5")
}

func TestOutputYamlFmtSecret(t *testing.T) {
	got := Render(map[string]any{"api_key_secret": "sk-123"}, OutputFormatYAML, Redactor{})
	assertContains(t, got, `"***"`)
	assertNotContains(t, got, "sk-123")
}

func TestOutputYamlFmtRfc3339Passthrough(t *testing.T) {
	got := Render(map[string]any{"expires_rfc3339": "2026-02-14T10:30:00Z"}, OutputFormatYAML, Redactor{})
	assertContains(t, got, "2026-02-14T10:30:00Z")
}

func TestOutputYamlStringsQuoted(t *testing.T) {
	got := Render(map[string]any{"name": "alice"}, OutputFormatYAML, Redactor{})
	assertContains(t, got, `"alice"`)
}

func TestOutputYamlNumbersUnquoted(t *testing.T) {
	got := Render(map[string]any{"count": 42}, OutputFormatYAML, Redactor{})
	assertContains(t, got, "count: 42")
}

func TestOutputYamlNestedKeysNotStripped(t *testing.T) {
	got := Render(map[string]any{
		"trace": map[string]any{"duration_ms": 1500, "source": "db"},
	}, OutputFormatYAML, Redactor{})
	assertContains(t, got, "trace:")
	assertContains(t, got, "  duration_ms: 1500")
	assertContains(t, got, `  source: "db"`)
}

func TestOutputYamlStreamOfRecordsHasStableSeparatorFraming(t *testing.T) {
	// Simulates how a CLI streams multiple AFDATA records: each record is
	// rendered independently and concatenated. `---` framing must stay
	// stable and each record's raw keys must stay intact and in order.
	first := Render(map[string]any{"kind": "log", "duration_ms": 1}, OutputFormatYAML, Redactor{})
	second := Render(map[string]any{"kind": "result", "duration_ms": 2}, OutputFormatYAML, Redactor{})
	stream := first + "\n" + second + "\n"

	if got := strings.Count(stream, "---"); got != 2 {
		t.Fatalf("expected 2 document separators, got %d: %s", got, stream)
	}
	firstIdx := strings.Index(stream, "duration_ms: 1")
	secondIdx := strings.Index(stream, "duration_ms: 2")
	if firstIdx == -1 || secondIdx == -1 {
		t.Fatalf("expected both records present: %s", stream)
	}
	if firstIdx >= secondIdx {
		t.Fatalf("records out of order: %s", stream)
	}
}

// --- Collision tests ---

func TestOutputYamlCollisionKeepsOriginals(t *testing.T) {
	got := Render(map[string]any{"response_ms": 150, "response_bytes": 1024}, OutputFormatYAML, Redactor{})
	assertContains(t, got, "response_ms:")
	assertContains(t, got, "response_bytes:")
	// Values should be raw, not formatted
	assertContains(t, got, "response_ms: 150")
	assertContains(t, got, "response_bytes: 1024")
}

// --- Output Plain tests ---

func TestOutputPlainSingleLine(t *testing.T) {
	got := Render(map[string]any{"a": 1, "b": 2}, OutputFormatPlain, Redactor{})
	for _, c := range got {
		if c == '\n' {
			t.Error("OutputPlain should be single-line")
		}
	}
}

func TestOutputPlainKeyValuePair(t *testing.T) {
	got := Render(map[string]any{"name": "alice"}, OutputFormatPlain, Redactor{})
	assertEqual(t, got, `name="alice"`)
}

func TestOutputPlainSortedKeys(t *testing.T) {
	got := Render(map[string]any{"z": 1, "a": 2, "m": 3}, OutputFormatPlain, Redactor{})
	assertEqual(t, got, "a=2 m=3 z=1")
}

func TestOutputPlainDotNotation(t *testing.T) {
	got := Render(map[string]any{
		"trace": map[string]any{"source": "db"},
	}, OutputFormatPlain, Redactor{})
	assertContains(t, got, `trace.source="db"`)
}

func TestOutputPlainQuotedSpaces(t *testing.T) {
	got := Render(map[string]any{"message": "hello world"}, OutputFormatPlain, Redactor{})
	assertContains(t, got, `message="hello world"`)
}

func TestOutputPlainArraysAreCompactJSON(t *testing.T) {
	got := Render(map[string]any{"fields": []any{"email", "age", []any{}}}, OutputFormatPlain, Redactor{})
	assertEqual(t, got, `fields=["email","age",[]]`)
}

func TestOutputPlainNull(t *testing.T) {
	got := Render(map[string]any{"value": nil, "empty": "", "text": "null"}, OutputFormatPlain, Redactor{})
	assertEqual(t, got, `empty="" text="null" value=null`)
}

func TestOutputPlainRootsWithoutPaths(t *testing.T) {
	for _, tc := range []struct {
		value any
		want  string
	}{
		{"a b", `"a b"`},
		{nil, "null"},
		{3.0, "3"},
		{[]any{map[string]any{"b": 1.0, "a": "x"}}, `[{"a":"x","b":1}]`},
		{[]any{}, "[]"},
		{map[string]any{}, "{}"},
	} {
		assertEqual(t, Render(tc.value, OutputFormatPlain, Redactor{}), tc.want)
	}
}

func TestOutputPlainSecretsRedacted(t *testing.T) {
	got := Render(map[string]any{"api_key_secret": "sk-123", "name": "alice"}, OutputFormatPlain, Redactor{})
	assertEqual(t, got, `api_key_secret="***" name="alice"`)
}

func TestOutputPlainEmptyObject(t *testing.T) {
	got := Render(map[string]any{}, OutputFormatPlain, Redactor{})
	assertEqual(t, got, "{}")
}

func TestOutputPlainBoolUnquoted(t *testing.T) {
	got := Render(map[string]any{"enabled": true}, OutputFormatPlain, Redactor{})
	assertContains(t, got, "enabled=true")
}

func TestOutputPlainNestedSecrets(t *testing.T) {
	got := Render(map[string]any{
		"trace": map[string]any{"api_key_secret": "sk-123", "duration_ms": 150},
	}, OutputFormatPlain, Redactor{})
	assertContains(t, got, `trace.api_key_secret="***"`)
	assertNotContains(t, got, "sk-123")
}

func TestOutputPlainKeepsSecretKeys(t *testing.T) {
	for _, key := range []string{"api_key_secret", "API_KEY_SECRET"} {
		input := map[string]any{key: "sk-live-xxx"}
		assertEqual(t, Render(input, OutputFormatPlain, Redactor{}), key+`="***"`)
	}
}

func TestOutputPlainKeepsNamesInAForeignRegion(t *testing.T) {
	options := Redactor{ForeignAt: [][]*string{keyRoute("result")}}
	input := map[string]any{
		"result": map[string]any{"api_key_secret": "sk-live-xxx", "age_ms": 7},
		"trace":  map[string]any{"request_secret": "top-secret"},
	}
	want := `result.age_ms=7 result.api_key_secret="sk-live-xxx" trace.request_secret="***"`
	assertEqual(t, Render(input, OutputFormatPlain, options), want)
	// An empty route marks the whole value.
	options.ForeignAt = [][]*string{{}}
	assertEqual(t, Render(input, OutputFormatPlain, options),
		`result.age_ms=7 result.api_key_secret="sk-live-xxx" trace.request_secret="top-secret"`)
}

func TestOutputPlainSecretSubtree(t *testing.T) {
	subtree := func() map[string]any {
		return map[string]any{"db_secret": map[string]any{"password": "hunter2"}}
	}
	foreign := Redactor{ForeignAt: [][]*string{{}}}
	assertEqual(t, Render(subtree(), OutputFormatPlain, foreign), `db_secret.password="hunter2"`)
	assertEqual(t, Render(subtree(), OutputFormatPlain, Redactor{}), `db_secret="***"`)
}

// --- Test helpers ---

func assertContains(t *testing.T, got, want string) {
	t.Helper()
	if !strings.Contains(got, want) {
		t.Errorf("expected %q to contain %q", got, want)
	}
}

func assertNotContains(t *testing.T, got, notWant string) {
	t.Helper()
	if strings.Contains(got, notWant) {
		t.Errorf("expected %q NOT to contain %q", got, notWant)
	}
}

func assertEqual(t *testing.T, got, want string) {
	t.Helper()
	if got != want {
		t.Errorf("got %q, want %q", got, want)
	}
}

// TestNormalizePreservesLargeIntegers guards the normalize() UseNumber fix:
// integers beyond 2^53 inside structs/uint64 must survive OutputJson without
// collapsing to a lossy float64. Not a shared fixture — JSON-in-JS cannot
// represent these values, so it is verified per-language.
func TestNormalizePreservesLargeIntegers(t *testing.T) {
	type event struct {
		CreatedEpochNs int64  `json:"created_epoch_ns"`
		SizeBytes      uint64 `json:"size_bytes"`
	}
	in := event{CreatedEpochNs: 1707868800123456789, SizeBytes: 18446744073709551615}
	got := Render(in, OutputFormatJSON, Redactor{})
	want := `{"created_epoch_ns":1707868800123456789,"size_bytes":18446744073709551615}`
	assertEqual(t, got, want)
}

// deepEqualIgnoringTrace compares two JSON values for deep equality, ignoring trace fields.
// Used for protocol.json fixtures which don't include default trace: {} in expected output.
func deepEqualIgnoringTrace(a, b any) bool {
	aJSON, _ := json.Marshal(a)
	bJSON, _ := json.Marshal(b)
	return string(aJSON) == string(bJSON)
}

// An integer literal beyond int64 reaches Render as a json.Number and Plain
// writes its digits, never a float64 rounding of them.
func TestIntegerLiteralsSurviveDecodeInPlain(t *testing.T) {
	for _, literal := range []string{
		"-9223372036854775809",
		"-9223372036854776832",
		"9223372036854775808",
	} {
		line := `{"chargeback_usd_cents": ` + literal + `}`
		dec := json.NewDecoder(strings.NewReader(line))
		dec.UseNumber()
		var decoded map[string]any
		if err := dec.Decode(&decoded); err != nil {
			t.Fatalf("decode %s: %v", literal, err)
		}
		got := Render(decoded, OutputFormatPlain, Redactor{})
		want := "chargeback_usd_cents=" + literal
		if got != want {
			t.Errorf("%s lost digits: got %q want %q", literal, got, want)
		}
	}
}

// JSON output keeps `&`, `<` and `>` literal, as the other SDKs do; the
// fixture runner compares JSON semantically and cannot see the escapes.
func TestJSONOutputDoesNotHTMLEscape(t *testing.T) {
	input := map[string]any{"url": "https://example.test/a?b=1&c=<2>"}
	want := `{"url":"https://example.test/a?b=1&c=<2>"}`
	if got := Render(input, OutputFormatJSON, Redactor{}); got != want {
		t.Errorf("Render json = %s, want %s", got, want)
	}
	line, err := NewJSONResult(input).Build().MarshalJSON()
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(string(line), `b=1&c=<2>`) {
		t.Errorf("event JSON escaped HTML characters: %s", line)
	}
}

func TestStructuralRouteRedaction(t *testing.T) {
	for _, tc := range loadFixture("redacted_value_at.json") {
		redactor := redactorFromCase(tc)
		path := routeOf(tc["path"].([]any))
		if got := redactor.ValueAt(path, tc["input"]); !deepEqual(got, tc["expected"]) {
			t.Errorf("%v: got %v, want %v", tc["path"], got, tc["expected"])
		}
		if got := redactor.IsSecretPath(path); got != tc["secret"].(bool) {
			t.Errorf("%v: got secret = %v, want %v", tc["path"], got, tc["secret"])
		}
	}
}

func TestNativeValuesNormalizeBeforeRendering(t *testing.T) {
	value := map[string]any{
		"key\xff": "a\xffb",
		"error":   errors.New("failed"),
		"time":    time.Date(2026, 1, 1, 8, 0, 0, 120000000, time.FixedZone("UTC+8", 8*3600)),
		"bytes":   []byte{1, 2, 255},
		"number":  math.Inf(1),
	}
	want := map[string]any{
		"key\ufffd": "a\ufffdb",
		"error":     "failed",
		"time":      "2026-01-01T00:00:00.12Z",
		"bytes":     "AQL/",
		"number":    "<unsupported:number>",
	}
	if got := RedactedValue(value); !deepEqual(got, want) {
		t.Errorf("got %#v, want %#v", got, want)
	}
	for _, format := range []OutputFormat{OutputFormatJSON, OutputFormatYAML, OutputFormatPlain} {
		got := Render(value, format, Redactor{})
		if !strings.Contains(got, "a\ufffdb") || !strings.Contains(got, "key\ufffd") {
			t.Errorf("%s: %q", format, got)
		}
	}
}
