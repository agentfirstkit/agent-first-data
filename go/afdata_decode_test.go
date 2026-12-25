package afdata

import (
	"encoding/json"
	"testing"
)

func TestDecodeProtocolEventResult(t *testing.T) {
	event := NewJSONResult(map[string]any{"hash": "abc"}).Trace(map[string]any{"duration_ms": 12}).Build()
	line, _ := json.Marshal(event)

	decoded, err := DecodeProtocolEvent(string(line))
	if err != nil {
		t.Fatalf("unexpected error: %v", err)
	}
	result, ok := decoded.(*DecodedResult)
	if !ok {
		t.Fatalf("decoded type = %T, want *DecodedResult", decoded)
	}
	resultMap, ok := result.Result.(map[string]any)
	if !ok || resultMap["hash"] != "abc" {
		t.Errorf("result = %v", result.Result)
	}
	if result.Trace["duration_ms"] == nil {
		t.Errorf("trace missing duration_ms: %v", result.Trace)
	}
}

func TestDecodeProtocolEventError(t *testing.T) {
	event, _ := NewJSONError("not_found", "not found").
		Hint("try again").
		Retryable(true).
		Field("field", "email").
		Build()
	line, _ := json.Marshal(event)

	decoded, err := DecodeProtocolEvent(string(line))
	if err != nil {
		t.Fatalf("unexpected error: %v", err)
	}
	errEvent, ok := decoded.(*DecodedError)
	if !ok {
		t.Fatalf("decoded type = %T, want *DecodedError", decoded)
	}
	if errEvent.Code != "not_found" {
		t.Errorf("code = %v", errEvent.Code)
	}
	if errEvent.Message != "not found" {
		t.Errorf("message = %v", errEvent.Message)
	}
	if errEvent.Retryable == nil || !*errEvent.Retryable {
		t.Errorf("retryable = %v, want true", errEvent.Retryable)
	}
	if errEvent.Hint == nil || *errEvent.Hint != "try again" {
		t.Errorf("hint = %v", errEvent.Hint)
	}
	if errEvent.Fields["field"] != "email" {
		t.Errorf("fields[field] = %v, want email", errEvent.Fields["field"])
	}
	if _, ok := errEvent.Fields["code"]; ok {
		t.Errorf("fields should not contain reserved key 'code'")
	}
}

func TestDecodeProtocolEventErrorWithoutHint(t *testing.T) {
	event, _ := NewJSONError("failed", "oops").Retryable(false).Build()
	line, _ := json.Marshal(event)

	decoded, err := DecodeProtocolEvent(string(line))
	if err != nil {
		t.Fatalf("unexpected error: %v", err)
	}
	errEvent := decoded.(*DecodedError)
	if errEvent.Hint != nil {
		t.Errorf("hint = %v, want nil", errEvent.Hint)
	}
	if errEvent.Retryable == nil || *errEvent.Retryable {
		t.Errorf("retryable = %v, want false", errEvent.Retryable)
	}
}

func TestDecodeProtocolEventData(t *testing.T) {
	event := NewJSONData([]any{"a", nil}).Trace(map[string]any{"page": 2}).Build()
	line, _ := json.Marshal(event)

	decoded, err := DecodeProtocolEvent(string(line))
	if err != nil {
		t.Fatalf("unexpected error: %v", err)
	}
	data, ok := decoded.(*DecodedData)
	if !ok {
		t.Fatalf("decoded type = %T, want *DecodedData", decoded)
	}
	items, ok := data.Data.([]any)
	if !ok || len(items) != 2 || items[0] != "a" || items[1] != nil {
		t.Errorf("data = %v", data.Data)
	}
	if data.Trace["page"] != json.Number("2") {
		t.Errorf("trace = %v", data.Trace)
	}
}

func TestDecodeProtocolEventProgress(t *testing.T) {
	event := NewJSONProgress(map[string]any{"message": "working", "percent": float64(50)}).Build()
	line, _ := json.Marshal(event)

	decoded, err := DecodeProtocolEvent(string(line))
	if err != nil {
		t.Fatalf("unexpected error: %v", err)
	}
	progress, ok := decoded.(*DecodedProgress)
	if !ok {
		t.Fatalf("decoded type = %T, want *DecodedProgress", decoded)
	}
	payload := progress.Progress.(map[string]any)
	if payload["message"] != "working" || payload["percent"] == nil {
		t.Errorf("unexpected progress payload: %v", payload)
	}
}

func TestDecodeProtocolEventLog(t *testing.T) {
	event := NewJSONLog(map[string]any{"level": "warn", "message": "disk low", "free_bytes": float64(1024)}).Build()
	line, _ := json.Marshal(event)

	decoded, err := DecodeProtocolEvent(string(line))
	if err != nil {
		t.Fatalf("unexpected error: %v", err)
	}
	log, ok := decoded.(*DecodedLog)
	if !ok {
		t.Fatalf("decoded type = %T, want *DecodedLog", decoded)
	}
	payload := log.Log.(map[string]any)
	if payload["level"] != "warn" || payload["message"] != "disk low" || payload["free_bytes"] == nil {
		t.Errorf("unexpected log payload: %v", payload)
	}
}

func TestDecodeProtocolEventInvalidJSON(t *testing.T) {
	_, err := DecodeProtocolEvent("not json")
	if err == nil {
		t.Fatal("expected error for invalid JSON")
	}
	var decodeErr *EventDecodeError
	if !asEventDecodeError(err, &decodeErr) {
		t.Fatalf("expected *EventDecodeError, got %T", err)
	}
}

func TestDecodeProtocolEventRejectsInvalidUTF8(t *testing.T) {
	for _, line := range []string{
		"{\"kind\":\"result\",\"result\":\"\xff\"}",
		"{\"kind\":\"result\",\"result\":{\"\xff\":1}}",
		"{\"kind\":\"result\",\"result\":\"\xff\",\"result\":null}",
	} {
		_, err := DecodeProtocolEvent(line)
		var decodeErr *EventDecodeError
		if !asEventDecodeError(err, &decodeErr) {
			t.Errorf("DecodeProtocolEvent(%q) error = %v, want *EventDecodeError", line, err)
		}
	}
}

func TestDecodeProtocolEventKeepsAbsentRetryableNil(t *testing.T) {
	decoded, err := DecodeProtocolEvent(`{"kind":"error","error":{"code":"failed","message":"Failed"}}`)
	if err != nil {
		t.Fatal(err)
	}
	if decoded.(*DecodedError).Retryable != nil {
		t.Fatal("missing retryable must stay nil")
	}

}

func TestDecodeProtocolEventRejectsUnknownKind(t *testing.T) {
	_, err := DecodeProtocolEvent(`{"kind":"bogus","bogus":{},"trace":{}}`)
	if err == nil {
		t.Fatal("expected error for unknown kind")
	}
}

func TestProtocolDecodeFixtures(t *testing.T) {
	for _, tc := range loadFixture("protocol_decode.json") {
		name := tc["name"].(string)
		t.Run(name, func(t *testing.T) {
			decoded, err := DecodeProtocolEvent(tc["input_line"].(string))
			valid := tc["valid"].(bool)
			if (err == nil) != valid {
				t.Fatalf("valid = %v, error = %v", valid, err)
			}
			checkFixtureViolation(t, err, tc)
			if expected, ok := tc["expected_result_json"].(string); ok {
				result, isResult := decoded.(*DecodedResult)
				if !isResult {
					t.Fatalf("expected a result event, got %T", decoded)
				}
				if got := Render(result.Result, OutputFormatJSON, Redactor{}); got != expected {
					t.Errorf("result = %q, want %q", got, expected)
				}
			}
		})
	}
}

func asEventDecodeError(err error, target **EventDecodeError) bool {
	if e, ok := err.(*EventDecodeError); ok {
		*target = e
		return true
	}
	return false
}

// TestNumberFidelityFixtures drives spec/fixtures/number_fidelity.json
// (shared across all four SDKs). DecodeProtocolEvent already used
// dec.UseNumber() before this phase; this suite is the regression guard for
// that plus marshalToObject, which must keep a caller-supplied struct's >2^53
// integers from collapsing to float64.
func TestNumberFidelityFixtures(t *testing.T) {
	for _, tc := range loadFixture("number_fidelity.json") {
		name := tc["name"].(string)
		t.Run(name, func(t *testing.T) {
			inputLine := tc["input_line"].(string)
			expectedJSON := tc["expected_json"].(string)

			decoded, err := DecodeProtocolEvent(inputLine)
			if err != nil {
				t.Fatalf("decode failed: %v", err)
			}
			result, ok := decoded.(*DecodedResult)
			if !ok {
				t.Fatalf("decoded type = %T, want *DecodedResult", decoded)
			}

			gotJSON := Render(result.Result, OutputFormatJSON, Redactor{})
			if gotJSON != expectedJSON {
				t.Errorf("json got %q, want %q", gotJSON, expectedJSON)
			}

			if expectedYAML, ok := tc["expected_yaml"].(string); ok {
				gotYAML := Render(result.Result, OutputFormatYAML, Redactor{})
				if gotYAML != expectedYAML {
					t.Errorf("yaml got %q, want %q", gotYAML, expectedYAML)
				}
			}
			if expectedPlain, ok := tc["expected_plain"].(string); ok {
				gotPlain := Render(result.Result, OutputFormatPlain, Redactor{})
				if gotPlain != expectedPlain {
					t.Errorf("plain got %q, want %q", gotPlain, expectedPlain)
				}
			}
		})
	}
}

// DecodeProtocolEvent wraps every decoded number, including small ordinary
// ones, in json.Number; Plain must write a routine decoded event's numbers as
// numbers.
func TestOrdinaryDecodedNumbersInPlainOutput(t *testing.T) {
	line := `{"kind":"result","result":{"duration_ms":42,"size_bytes":5242880,"cpu_percent":85.5},"trace":{}}`
	decoded, err := DecodeProtocolEvent(line)
	if err != nil {
		t.Fatalf("decode failed: %v", err)
	}
	result := decoded.(*DecodedResult).Result
	got := Render(result, OutputFormatPlain, Redactor{})
	want := "cpu_percent=85.5 duration_ms=42 size_bytes=5242880"
	if got != want {
		t.Errorf("plain got %q, want %q", got, want)
	}
}

func TestDecodeProtocolEventPreservesEmptyHint(t *testing.T) {
	event, err := DecodeProtocolEvent(`{"kind":"error","error":{"code":"failed","message":"failed","hint":""}}`)
	if err != nil {
		t.Fatal(err)
	}
	if hint := event.(*DecodedError).Hint; hint == nil || *hint != "" {
		t.Errorf("hint = %v, want a pointer to an empty string", hint)
	}
}
