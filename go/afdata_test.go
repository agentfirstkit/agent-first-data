package afdata

import (
	"encoding/json"
	"errors"
	"fmt"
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

func redactorFromCase(tc map[string]any) Redactor {
	opts, _ := tc["options"].(map[string]any)
	redactor := Redactor{}
	if policy, ok := opts["policy"].(string); ok {
		switch policy {
		case "TraceOnly":
			redactor.Policy = RedactionTraceOnly
		case "Off":
			redactor.Policy = RedactionOff
		default:
			panic(fmt.Sprintf("unknown redaction policy: %s", policy))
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
	if names, ok := opts["reveal_names"].([]any); ok {
		for _, name := range names {
			redactor.RevealNames = append(redactor.RevealNames, name.(string))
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

// --- One policy meaning across value, argv, url ---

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

func TestAllPolicyRedactsEveryPath(t *testing.T) {
	redactor := Redactor{Policy: RedactionAll}
	assertValueEqual(t, redactor.Value(scopedSecretValue()), map[string]any{
		"result": map[string]any{"api_key_secret": "***"},
		"trace":  map[string]any{"api_key_secret": "***"},
	})
	assertArgvEqual(t, redactor.Argv(secretArgv()), []string{"tool", "--api-key-secret=***"})
	assertEqual(t,
		redactor.URL("https://u:pw@h/cb?token_secret=abc"),
		"https://u:***@h/cb?token_secret=***")
}

func TestTraceOnlyScopesAValueButRedactsArgvAndURLInFull(t *testing.T) {
	redactor := Redactor{Policy: RedactionTraceOnly}
	// Scoped input: only the trace half is scrubbed.
	assertValueEqual(t, redactor.Value(scopedSecretValue()), map[string]any{
		"result": map[string]any{"api_key_secret": "sk-result"},
		"trace":  map[string]any{"api_key_secret": "***"},
	})
	// Unscoped input: a command line and a bare URL have no non-trace half to
	// leave alone, so they are redacted like All.
	assertArgvEqual(t, redactor.Argv(secretArgv()), []string{"tool", "--api-key-secret=***"})
	assertEqual(t,
		redactor.URL("https://u:pw@h/cb?token_secret=abc"),
		"https://u:***@h/cb?token_secret=***")
}

func TestOffPolicyDisablesEveryPath(t *testing.T) {
	redactor := Redactor{Policy: RedactionOff}
	assertValueEqual(t, redactor.Value(scopedSecretValue()), scopedSecretValue())
	assertArgvEqual(t, redactor.Argv(secretArgv()), secretArgv())
	assertEqual(t,
		redactor.URL("https://u:pw@h/cb?token_secret=abc"),
		"https://u:pw@h/cb?token_secret=abc")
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
			outputOptions := OutputOptions{
				Redaction: options,
				Style:     PlainStyleReadable,
			}
			expected := tc["expected"]

			got := options.Value(tc["input"])
			gotJSON, _ := json.Marshal(got)
			expJSON, _ := json.Marshal(expected)
			if string(gotJSON) != string(expJSON) {
				t.Errorf("redacted value got %s, want %s", gotJSON, expJSON)
			}

			jsonLine := Render(tc["input"], OutputFormatJson, outputOptions)
			var gotOutput any
			if err := json.Unmarshal([]byte(jsonLine), &gotOutput); err != nil {
				t.Fatalf("invalid JSON output: %v (%s)", err, jsonLine)
			}
			gotJSON, _ = json.Marshal(gotOutput)
			if string(gotJSON) != string(expJSON) {
				t.Errorf("json output got %s, want %s", gotJSON, expJSON)
			}

			if expectedYAML, ok := tc["expected_yaml"].(string); ok {
				if got := Render(tc["input"], OutputFormatYaml, outputOptions); got != expectedYAML {
					t.Errorf("yaml got %q, want %q", got, expectedYAML)
				}
			}
			if expectedPlain, ok := tc["expected_plain"].(string); ok {
				if got := Render(tc["input"], OutputFormatPlain, outputOptions); got != expectedPlain {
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
			outputOptions := OutputOptions{Redaction: options, Style: PlainStyleReadable}
			expected := tc["expected"]
			got := options.Value(tc["input"])
			gotJSON, _ := json.Marshal(got)
			expJSON, _ := json.Marshal(expected)
			if string(gotJSON) != string(expJSON) {
				t.Fatalf("redacted value got %s, want %s", gotJSON, expJSON)
			}
			outputs := []string{
				Render(tc["input"], OutputFormatJson, outputOptions),
				Render(tc["input"], OutputFormatYaml, outputOptions),
				Render(tc["input"], OutputFormatPlain, outputOptions),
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
				if err := ValidateProtocolEvent(invalid, false); err == nil {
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
				event := NewJSONResult(args["result"]).Trace(args["trace"]).Build()
				result = event.Value()
			case "error":
				event, _ := NewJSONError(args["code"].(string), args["message"].(string)).Build()
				result = event.Value()
			case "error_trace":
				event, _ := NewJSONError(args["code"].(string), args["message"].(string)).
					Trace(args["trace"]).Build()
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
					RetryableIf(retryable).Build()
				result = event.Value()
			case "error_extension_fields":
				fields := args["fields"].(map[string]any)
				event, _ := NewJSONError(args["code"].(string), args["message"].(string)).
					Fields(fields).Build()
				result = event.Value()
			case "progress":
				payload := map[string]any{"message": args["message"]}
				if fields, ok := args["fields"].(map[string]any); ok {
					for key, value := range fields {
						payload[key] = value
					}
				}
				event := NewJSONProgress(payload).Build()
				result = event.Value()
			case "log":
				payload := map[string]any{"level": args["level"], "message": args["message"]}
				if fields, ok := args["fields"].(map[string]any); ok {
					for key, value := range fields {
						payload[key] = value
					}
				}
				event := NewJSONLog(payload).Build()
				result = event.Value()
			default:
				t.Fatalf("unknown type: %s", typ)
			}

			if err := ValidateProtocolEvent(result, true); err != nil {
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
			err := ValidateProtocolStream(events, false)
			if valid && err != nil {
				t.Fatalf("valid stream failed: %v", err)
			}
			if !valid && err == nil {
				t.Fatalf("invalid stream unexpectedly passed")
			}
		})
	}
}

func TestProtocolStrictFixtures(t *testing.T) {
	for _, tc := range loadFixture("protocol_strict.json") {
		events := tc["events"].([]any)
		if got := ValidateProtocolStream(events, true) == nil; got != tc["valid"].(bool) {
			t.Errorf("%s: valid=%v", tc["name"], got)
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
		case "format_bytes_human":
			for _, c := range cases {
				pair := c.([]any)
				input := uint64(pair[0].(float64))
				expected := pair[1].(string)
				t.Run(fmt.Sprintf("bytes_%d", input), func(t *testing.T) {
					got := formatBytesHuman(input)
					if got != expected {
						t.Errorf("formatBytesHuman(%d) = %q, want %q", input, got, expected)
					}
				})
			}
		case "format_with_commas":
			for _, c := range cases {
				pair := c.([]any)
				input := uint64(pair[0].(float64))
				expected := pair[1].(string)
				t.Run(fmt.Sprintf("commas_%d", input), func(t *testing.T) {
					got := formatWithCommas(input)
					if got != expected {
						t.Errorf("formatWithCommas(%d) = %q, want %q", input, got, expected)
					}
				})
			}
		case "extract_currency_code":
			for _, c := range cases {
				pair := c.([]any)
				input := pair[0].(string)
				var expected string
				if pair[1] != nil {
					expected = pair[1].(string)
				}
				t.Run(fmt.Sprintf("currency_%s", input), func(t *testing.T) {
					got := extractCurrencyCode(input)
					if got != expected {
						t.Errorf("extractCurrencyCode(%q) = %q, want %q", input, got, expected)
					}
				})
			}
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

			jsonLine := Render(input, OutputFormatJson, OutputOptions{})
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

			if got := Render(input, OutputFormatYaml, OutputOptions{}); got != expectedYAML {
				t.Errorf("yaml mismatch: got %q, want %q", got, expectedYAML)
			}
			if expectedPlain, ok := tc["expected_plain"].(string); ok {
				if got := Render(input, OutputFormatPlain, OutputOptions{}); got != expectedPlain {
					t.Errorf("plain mismatch: got %q, want %q", got, expectedPlain)
				}
			}
		})
	}
}

func TestOutputYamlRawKeepsSuffixKeysAndStructure(t *testing.T) {
	options := OutputOptions{
		Redaction: Redactor{Policy: RedactionTraceOnly},
		Style:     PlainStyleRaw,
	}
	out := Render(map[string]any{
		"code": "result",
		"rows": []any{map[string]any{
			"api_key_secret": "sk-live-1",
			"duration_ms":    int64(42),
		}},
		"trace": map[string]any{"request_secret": "top-secret"},
	}, OutputFormatYaml, options)

	assertContains(t, out, "rows:\n  -")
	assertContains(t, out, `api_key_secret: "sk-live-1"`)
	assertContains(t, out, "duration_ms: 42")
	assertContains(t, out, `request_secret: "***"`)
	assertNotContains(t, out, `duration: "42ms"`)
}

func TestOutputPlainRawKeepsSuffixKeysAndRedactsTrace(t *testing.T) {
	options := OutputOptions{
		Redaction: Redactor{Policy: RedactionTraceOnly},
		Style:     PlainStyleRaw,
	}
	out := Render(map[string]any{
		"duration_ms": int64(42),
		"trace":       map[string]any{"request_secret": "top-secret"},
	}, OutputFormatPlain, options)

	assertContains(t, out, "duration_ms=42")
	assertContains(t, out, "trace.request_secret=***")
	assertNotContains(t, out, "duration=42ms")
}

// --- Output JSON tests ---

func TestOutputJsonSingleLine(t *testing.T) {
	got := Render(map[string]any{"a": 1, "b": 2}, OutputFormatJson, OutputOptions{})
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
	got := Render(map[string]any{"api_key_secret": "sk-123", "name": "alice"}, OutputFormatJson, OutputOptions{})
	assertContains(t, got, `"api_key_secret":"***"`)
	assertContains(t, got, `"name":"alice"`)
}

func TestOutputJsonOriginalKeys(t *testing.T) {
	got := Render(map[string]any{"latency_ms": 150}, OutputFormatJson, OutputOptions{})
	assertContains(t, got, `"latency_ms"`)
}

func TestOutputJsonRawValues(t *testing.T) {
	got := Render(map[string]any{"latency_ms": 1500}, OutputFormatJson, OutputOptions{})
	assertContains(t, got, `"latency_ms":1500`)
}

func TestOutputJsonNonStringSecretRedacted(t *testing.T) {
	got := Render(map[string]any{"count_secret": 42}, OutputFormatJson, OutputOptions{})
	assertContains(t, got, `"count_secret":"***"`)
}

func TestOutputJsonNestedSecretsRedacted(t *testing.T) {
	got := Render(map[string]any{
		"trace": map[string]any{"api_key_secret": "sk-123", "duration_ms": 150},
	}, OutputFormatJson, OutputOptions{})
	assertContains(t, got, `"api_key_secret":"***"`)
	assertContains(t, got, `"duration_ms":150`)
}

func TestOutputJsonWithTraceOnlyRedactsTraceOnly(t *testing.T) {
	got := Render(map[string]any{
		"code":   "ok",
		"result": map[string]any{"api_key_secret": "sk-live-123"},
		"trace":  map[string]any{"request_secret": "top-secret"},
	}, OutputFormatJson, OutputOptionsForPolicy(RedactionTraceOnly))
	assertContains(t, got, `"request_secret":"***"`)
	assertContains(t, got, `"api_key_secret":"sk-live-123"`)
}

func TestOutputJsonWithNoneKeepsSecrets(t *testing.T) {
	got := Render(map[string]any{
		"api_key_secret": "sk-live-123",
	}, OutputFormatJson, OutputOptionsForPolicy(RedactionOff))
	assertContains(t, got, `"api_key_secret":"sk-live-123"`)
	assertNotContains(t, got, `"***"`)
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
	out := Render(input, OutputFormatJson, OutputOptions{})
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
	}, OutputFormatJson, OutputOptions{})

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
	}, OutputFormatJson, OutputOptions{})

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
	}, OutputFormatYaml, OutputOptions{})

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
	}, OutputFormatPlain, OutputOptions{})

	assertContains(t, got, "<unsupported:")
	assertNotContains(t, got, "sk-live-123")
	assertNotContains(t, got, "0x")
}

func TestOutputPlainUnsupportedStringerDoesNotLeakSecrets(t *testing.T) {
	got := Render(map[string]any{"meta": secretStringFunc(func() {})}, OutputFormatPlain, OutputOptions{})

	assertContains(t, got, "<unsupported:")
	assertNotContains(t, got, "sk-live-123")
}

func TestOutputJsonCircularReferenceMapDoesNotCrash(t *testing.T) {
	v := map[string]any{}
	v["self"] = v

	got := Render(v, OutputFormatJson, OutputOptions{})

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

	got := Render(v, OutputFormatJson, OutputOptions{})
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
	got := Render(map[string]any{"a": 1}, OutputFormatYaml, OutputOptions{})
	if len(got) < 3 || got[:3] != "---" {
		t.Errorf("expected YAML to start with ---, got %s", got)
	}
}

// YAML never strips AFDATA suffixes or renames keys: unlike `plain`, it is
// structure-preserving, the same semantics as `json`.

func TestOutputYamlKeepsSuffixKeysUnstripped(t *testing.T) {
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
	}, OutputFormatYaml, OutputOptions{})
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
	got := Render(map[string]any{"user_id": 123, "config_path": "a.yml"}, OutputFormatYaml, OutputOptions{})
	assertContains(t, got, "user_id: 123")
	assertContains(t, got, `config_path: "a.yml"`)
}

func TestOutputYamlUppercaseSecretKeyUnstripped(t *testing.T) {
	got := Render(map[string]any{"API_KEY_SECRET": "sk-123"}, OutputFormatYaml, OutputOptions{})
	assertContains(t, got, `API_KEY_SECRET: "***"`)
	assertNotContains(t, got, "sk-123")
}

func TestOutputYamlUppercaseSuffixKeyUnstripped(t *testing.T) {
	got := Render(map[string]any{"CACHE_TTL_S": 3600}, OutputFormatYaml, OutputOptions{})
	assertContains(t, got, "CACHE_TTL_S: 3600")
}

// --- YAML value formatting tests ---
// Every one of these values would be reformatted into a human string by
// `plain`; YAML must keep them as plain JSON-equivalent numbers/strings.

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
	}, OutputFormatYaml, OutputOptions{})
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
	}, OutputFormatYaml, OutputOptions{})
	assertContains(t, got, "created_epoch_ms: 1738886400000")
	assertContains(t, got, "cached_epoch_s: 1707868800")
	assertContains(t, got, `expires_rfc3339: "2026-02-14T10:30:00Z"`)
	assertNotContains(t, got, "2025-02-07T00:00:00.000Z")
	assertNotContains(t, got, "2024-02-14T00:00:00.000Z")
}

func TestOutputYamlFmtBtc(t *testing.T) {
	got := Render(map[string]any{"reserve_btc": 0.5}, OutputFormatYaml, OutputOptions{})
	assertContains(t, got, "reserve_btc: 0.5")
}

func TestOutputYamlFmtSecret(t *testing.T) {
	got := Render(map[string]any{"api_key_secret": "sk-123"}, OutputFormatYaml, OutputOptions{})
	assertContains(t, got, `"***"`)
	assertNotContains(t, got, "sk-123")
}

func TestOutputYamlFmtRfc3339Passthrough(t *testing.T) {
	got := Render(map[string]any{"expires_rfc3339": "2026-02-14T10:30:00Z"}, OutputFormatYaml, OutputOptions{})
	assertContains(t, got, "2026-02-14T10:30:00Z")
}

func TestOutputYamlStringsQuoted(t *testing.T) {
	got := Render(map[string]any{"name": "alice"}, OutputFormatYaml, OutputOptions{})
	assertContains(t, got, `"alice"`)
}

func TestOutputYamlNumbersUnquoted(t *testing.T) {
	got := Render(map[string]any{"count": 42}, OutputFormatYaml, OutputOptions{})
	assertContains(t, got, "count: 42")
}

func TestOutputYamlNestedKeysNotStripped(t *testing.T) {
	got := Render(map[string]any{
		"trace": map[string]any{"duration_ms": 1500, "source": "db"},
	}, OutputFormatYaml, OutputOptions{})
	assertContains(t, got, "trace:")
	assertContains(t, got, "  duration_ms: 1500")
	assertContains(t, got, `  source: "db"`)
}

func TestOutputYamlIgnoresPlainStyle(t *testing.T) {
	// Unlike `plain`, YAML renders identically regardless of PlainStyle: it
	// is always structure-preserving.
	value := map[string]any{"duration_ms": 42, "name": "alice"}
	readable := Render(value, OutputFormatYaml, OutputOptions{
		Redaction: Redactor{Policy: RedactionOff},
		Style:     PlainStyleReadable,
	})
	raw := Render(value, OutputFormatYaml, OutputOptions{
		Redaction: Redactor{Policy: RedactionOff},
		Style:     PlainStyleRaw,
	})
	if readable != raw {
		t.Errorf("readable and raw yaml differ:\nreadable: %q\nraw: %q", readable, raw)
	}
	assertContains(t, readable, "duration_ms: 42")
	assertNotContains(t, readable, "42ms")
}

func TestOutputYamlStreamOfRecordsHasStableSeparatorFraming(t *testing.T) {
	// Simulates how a CLI streams multiple AFDATA records: each record is
	// rendered independently and concatenated. `---` framing must stay
	// stable and each record's raw keys must stay intact and in order.
	first := Render(map[string]any{"kind": "log", "duration_ms": 1}, OutputFormatYaml, OutputOptions{})
	second := Render(map[string]any{"kind": "result", "duration_ms": 2}, OutputFormatYaml, OutputOptions{})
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
	got := Render(map[string]any{"response_ms": 150, "response_bytes": 1024}, OutputFormatYaml, OutputOptions{})
	assertContains(t, got, "response_ms:")
	assertContains(t, got, "response_bytes:")
	// Values should be raw, not formatted
	assertContains(t, got, "response_ms: 150")
	assertContains(t, got, "response_bytes: 1024")
}

func TestOutputPlainCollisionKeepsOriginals(t *testing.T) {
	got := Render(map[string]any{"response_ms": 150, "response_bytes": 1024}, OutputFormatPlain, OutputOptions{})
	assertContains(t, got, "response_ms=150")
	assertContains(t, got, "response_bytes=1024")
}

// --- Output Plain tests ---

func TestOutputPlainSingleLine(t *testing.T) {
	got := Render(map[string]any{"a": 1, "b": 2}, OutputFormatPlain, OutputOptions{})
	for _, c := range got {
		if c == '\n' {
			t.Error("OutputPlain should be single-line")
		}
	}
}

func TestOutputPlainKeyValuePair(t *testing.T) {
	got := Render(map[string]any{"name": "alice"}, OutputFormatPlain, OutputOptions{})
	assertEqual(t, got, "name=alice")
}

func TestOutputPlainSortedKeys(t *testing.T) {
	got := Render(map[string]any{"z": 1, "a": 2, "m": 3}, OutputFormatPlain, OutputOptions{})
	assertEqual(t, got, "a=2 m=3 z=1")
}

func TestOutputPlainDotNotation(t *testing.T) {
	got := Render(map[string]any{
		"trace": map[string]any{"source": "db"},
	}, OutputFormatPlain, OutputOptions{})
	assertContains(t, got, "trace.source=db")
}

func TestOutputPlainQuotedSpaces(t *testing.T) {
	got := Render(map[string]any{"message": "hello world"}, OutputFormatPlain, OutputOptions{})
	assertContains(t, got, `message="hello world"`)
}

func TestOutputPlainArraysCommaJoined(t *testing.T) {
	got := Render(map[string]any{"fields": []any{"email", "age"}}, OutputFormatPlain, OutputOptions{})
	assertContains(t, got, "fields=email,age")
}

func TestOutputPlainNullEmpty(t *testing.T) {
	got := Render(map[string]any{"value": nil}, OutputFormatPlain, OutputOptions{})
	assertContains(t, got, "value=")
}

func TestOutputPlainKeyStrippingAndFormatting(t *testing.T) {
	got := Render(map[string]any{"latency_ms": 1500}, OutputFormatPlain, OutputOptions{})
	assertContains(t, got, "latency=1.5s")
}

func TestOutputPlainSecretsRedacted(t *testing.T) {
	got := Render(map[string]any{"api_key_secret": "sk-123", "name": "alice"}, OutputFormatPlain, OutputOptions{})
	assertContains(t, got, "api_key=***")
	assertNotContains(t, got, "sk-123")
}

func TestOutputPlainEmptyObject(t *testing.T) {
	got := Render(map[string]any{}, OutputFormatPlain, OutputOptions{})
	assertEqual(t, got, "{}")
}

func TestOutputPlainBoolUnquoted(t *testing.T) {
	got := Render(map[string]any{"enabled": true}, OutputFormatPlain, OutputOptions{})
	assertContains(t, got, "enabled=true")
}

func TestOutputPlainNestedSecrets(t *testing.T) {
	got := Render(map[string]any{
		"trace": map[string]any{"api_key_secret": "sk-123", "duration_ms": 150},
	}, OutputFormatPlain, OutputOptions{})
	assertContains(t, got, "trace.api_key=***")
	assertNotContains(t, got, "sk-123")
}

// --- `_secret` stripping follows redaction ---

func plainWithPolicy(value any, policy RedactionPolicy) string {
	return Render(value, OutputFormatPlain, OutputOptionsForPolicy(policy))
}

func TestOutputPlainStripsSecretSuffixOnceTheValueIsRedacted(t *testing.T) {
	assertEqual(t,
		plainWithPolicy(map[string]any{"api_key_secret": "sk-live-xxx"}, RedactionAll),
		"api_key=***")
}

func TestOutputPlainKeepsSecretSuffixWhenRedactionIsOff(t *testing.T) {
	// Stripping here would hand a live credential to a reader under a name that
	// no longer says it is one.
	assertEqual(t,
		plainWithPolicy(map[string]any{"api_key_secret": "sk-live-xxx"}, RedactionOff),
		"api_key_secret=sk-live-xxx")
	assertEqual(t,
		plainWithPolicy(map[string]any{"API_KEY_SECRET": "sk-live-xxx"}, RedactionOff),
		"API_KEY_SECRET=sk-live-xxx")
}

func TestOutputPlainKeepsSecretSuffixOutsideTraceUnderTraceOnly(t *testing.T) {
	assertEqual(t, plainWithPolicy(map[string]any{
		"api_key_secret": "sk-live-xxx",
		"trace":          map[string]any{"request_secret": "top-secret"},
	}, RedactionTraceOnly), "api_key_secret=sk-live-xxx trace.request=***")
}

func TestOutputPlainKeepsSecretSuffixOnAnUnredactedSubtree(t *testing.T) {
	subtree := func() map[string]any {
		return map[string]any{"db_secret": map[string]any{"password": "hunter2"}}
	}
	assertEqual(t, plainWithPolicy(subtree(), RedactionOff), "db_secret.password=hunter2")
	assertEqual(t, plainWithPolicy(subtree(), RedactionAll), "db=***")
}

func TestOutputPlainUnstrippedSecretKeyDoesNotCollideWithItsStem(t *testing.T) {
	// Keeping the suffix also means no collision to fall back from: both fields
	// keep their own name and value.
	assertEqual(t, plainWithPolicy(map[string]any{
		"api_key":        "public",
		"api_key_secret": "sk-live-xxx",
	}, RedactionOff), "api_key=public api_key_secret=sk-live-xxx")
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
	got := Render(in, OutputFormatJson, OutputOptions{})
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

// A float64 outside int64's range used to convert with a saturated result, so
// an `_jpy` amount of 1e21 rendered as ¥9,223,372,036,854,775,807 — a wrong
// number presented as a real one. Out of range must fall through to the raw
// value, the way Rust does, rather than invent a plausible amount.
func TestOutOfRangeFloatsFallThroughInsteadOfSaturating(t *testing.T) {
	ranges := map[string][]float64{
		"amount_jpy":      {1e21, -1e21, 9223372036854775808.0, -9223372036854777856.0},
		"price_usd_cents": {1e21, -1e21, 9223372036854775808.0, -9223372036854777856.0},
		// Bytes cover the unsigned 64-bit range, which ends at 2^64.
		"size_bytes": {1e21, -1, 18446744073709551616.0},
	}
	for key, values := range ranges {
		for _, value := range values {
			got := Render(map[string]any{key: value}, OutputFormatPlain, OutputOptions{})
			if !strings.HasPrefix(got, key+"=") {
				t.Errorf("%s=%v: formatted an out-of-range value as %q; expected the raw fallback", key, value, got)
			}
			if strings.Contains(got, "9,223,372,036,854,775,807") {
				t.Errorf("%s=%v: saturated to MaxInt64: %q", key, value, got)
			}
		}
	}
}

// The boundary itself still formats: 2^63-1 is in range, 2^63 is not.
func TestInt64BoundaryStillFormats(t *testing.T) {
	got := Render(map[string]any{"amount_jpy": int64(math.MaxInt64)}, OutputFormatPlain, OutputOptions{})
	if got != "amount=¥9,223,372,036,854,775,807" {
		t.Errorf("MaxInt64 should format: got %q", got)
	}
	got = Render(map[string]any{"amount_usd_cents": int64(math.MinInt64)}, OutputFormatPlain, OutputOptions{})
	if got != "amount=-$92233720368547758.08" {
		t.Errorf("MinInt64 signed fiat should format without overflow: got %q", got)
	}
	// The nearest float64 at or above 2^63 is 2^63 exactly, which is out of range.
	got = Render(map[string]any{"amount_jpy": 9223372036854775808.0}, OutputFormatPlain, OutputOptions{})
	if !strings.HasPrefix(got, "amount_jpy=") {
		t.Errorf("2^63 should fall through: got %q", got)
	}
}

// An out-of-range integer literal must reach Render as a json.Number, not a
// float64. Decoded as a float64 it rounds to exactly -2^63 and would format as
// a plausible but wrong amount, so this pins the decoder setting the whole
// number-fidelity path depends on rather than the formatter it protects.
func TestOutOfRangeFiatLiteralSurvivesDecodeAsRawValue(t *testing.T) {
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
		got := Render(decoded, OutputFormatPlain, OutputOptions{})
		want := "chargeback_usd_cents=" + literal
		if got != want {
			t.Errorf("out-of-range %s must fall through: got %q want %q", literal, got, want)
		}
	}

	// The in-range boundary still formats through the same path.
	dec := json.NewDecoder(strings.NewReader(`{"chargeback_usd_cents": -9223372036854775808}`))
	dec.UseNumber()
	var decoded map[string]any
	if err := dec.Decode(&decoded); err != nil {
		t.Fatalf("decode boundary: %v", err)
	}
	if got := Render(decoded, OutputFormatPlain, OutputOptions{}); got != "chargeback=-$92233720368547758.08" {
		t.Errorf("i64::MIN should format: got %q", got)
	}
}

// JSON output keeps `&`, `<` and `>` literal, as the other SDKs do; the
// fixture runner compares JSON semantically and cannot see the escapes.
func TestJSONOutputDoesNotHTMLEscape(t *testing.T) {
	input := map[string]any{"url": "https://example.test/a?b=1&c=<2>"}
	want := `{"url":"https://example.test/a?b=1&c=<2>"}`
	if got := Render(input, OutputFormatJson, OutputOptions{}); got != want {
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
	redactor := Redactor{Policy: RedactionTraceOnly}
	for _, tc := range loadFixture("redacted_value_at.json") {
		var path []*string
		for _, step := range tc["path"].([]any) {
			if step == nil {
				path = append(path, nil)
			} else {
				field := step.(string)
				path = append(path, &field)
			}
		}
		if got := redactor.ValueAt(path, tc["input"]); got != tc["expected"] {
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
	for _, format := range []OutputFormat{OutputFormatJson, OutputFormatYaml, OutputFormatPlain} {
		got := Render(value, format, OutputOptions{})
		if !strings.Contains(got, "a\ufffdb") || !strings.Contains(got, "key\ufffd") {
			t.Errorf("%s: %q", format, got)
		}
	}
}
