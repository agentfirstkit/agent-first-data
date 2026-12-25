package afdata

import (
	"encoding/json"
	"errors"
	"reflect"
	"testing"
	"time"
)

// ═══════════════════════════════════════════
// Fixture-driven builder tests
// ═══════════════════════════════════════════

func TestBuildJSONResult(t *testing.T) {
	result := map[string]any{"hash": "abc"}
	event := NewJSONResult(result).Build()
	envelope := event.Value()
	if envelope["kind"] != "result" {
		t.Errorf("kind = %v, want 'result'", envelope["kind"])
	}
	if !deepEqual(envelope["result"], result) {
		t.Errorf("result mismatch: %v", envelope["result"])
	}
	if trace, ok := envelope["trace"]; ok {
		t.Errorf("unexpected trace = %v", trace)
	}
}

// A nil or empty map means no trace, in all four builders.
func TestEmptyTraceIsOmitted(t *testing.T) {
	for _, trace := range []map[string]any{nil, {}} {
		failure, err := NewJSONError("code", "message").Trace(trace).Build()
		if err != nil {
			t.Fatal(err)
		}
		for _, event := range []Event{
			NewJSONResult(1).Trace(trace).Build(),
			NewJSONProgress(1).Trace(trace).Build(),
			NewJSONLog(1).Trace(trace).Build(),
			failure,
		} {
			if got, ok := event.Value()["trace"]; ok {
				t.Errorf("unexpected trace = %v", got)
			}
		}
	}
}

// checkFixtureViolation holds err to the rule and pointer a shared fixture
// names, or to naming none.
func checkFixtureViolation(t *testing.T, err error, tc map[string]any) {
	t.Helper()
	var got any
	var violation *Violation
	if errors.As(err, &violation) {
		got = []any{violation.RuleID, violation.Pointer}
	}
	if !reflect.DeepEqual(got, tc["violation"]) {
		t.Errorf("violation = %v, want %v", got, tc["violation"])
	}
}

func TestBuilderContractFixtures(t *testing.T) {
	for _, tc := range loadFixture("builder_contract.json") {
		name := tc["name"].(string)
		t.Run(name, func(t *testing.T) {
			action := tc["action"].(string)
			builder := NewJSONError("code", "message")
			switch action {
			case "empty_code":
				builder = NewJSONError("", "message")
			case "empty_message":
				builder = NewJSONError("code", "")
			case "empty_hint":
				builder.Hint("")
			case "bulk_non_object":
				builder.Fields(1)
			case "reserved_field":
				builder.Field("code", "other")
			case "non_object_trace":
				// Trace takes a map[string]any, so a non-object trace does
				// not compile: there is nothing to call.
				return
			case "unsupported_value":
				builder.Field("bad", func() {})
			default:
				t.Fatalf("unknown action %q", action)
			}
			event, err := builder.Build()
			shouldBuild := tc["should_build"].(bool)
			if (err == nil) != shouldBuild {
				t.Fatalf("should_build=%v, error=%v", shouldBuild, err)
			}
			checkFixtureViolation(t, err, tc)
			if expected, ok := tc["hint_present"].(bool); ok && err == nil {
				_, present := event.Value()["error"].(map[string]any)["hint"]
				if present != expected {
					t.Fatalf("hint present=%v, want %v", present, expected)
				}
			}
		})
	}
}

func TestBuildJSONResultWithTrace(t *testing.T) {
	result := map[string]any{"hash": "abc"}
	traceData := map[string]any{"duration_ms": float64(12)}
	builder := NewJSONResult(result).Trace(traceData)
	event := builder.Build()
	envelope := event.Value()
	if !deepEqual(envelope["trace"], traceData) {
		t.Errorf("trace mismatch: %v", envelope["trace"])
	}
}

func TestBuildJSONError(t *testing.T) {
	event, err := NewJSONError("not_found", "not found").Build()
	if err != nil {
		t.Fatalf("unexpected error: %v", err)
	}
	envelope := event.Value()
	if envelope["kind"] != "error" {
		t.Errorf("kind = %v, want 'error'", envelope["kind"])
	}
	errPayload := envelope["error"].(map[string]any)
	if errPayload["code"] != "not_found" {
		t.Errorf("error.code = %v", errPayload["code"])
	}
	if errPayload["message"] != "not found" {
		t.Errorf("error.message = %v", errPayload["message"])
	}
	if retryable, ok := errPayload["retryable"]; ok {
		t.Errorf("error.retryable = %v, want it left unsaid", retryable)
	}
}

func TestBuildJSONErrorWithHint(t *testing.T) {
	builder := NewJSONError("timeout", "connection timeout").Hint("increase --timeout-s")
	event, err := builder.Build()
	if err != nil {
		t.Fatalf("unexpected error: %v", err)
	}
	envelope := event.Value()
	errPayload := envelope["error"].(map[string]any)
	if errPayload["hint"] != "increase --timeout-s" {
		t.Errorf("hint = %v", errPayload["hint"])
	}
}

func TestBuildJSONErrorRetryable(t *testing.T) {
	builder := NewJSONError("network_error", "connection failed").Retryable(true)
	event, err := builder.Build()
	if err != nil {
		t.Fatalf("unexpected error: %v", err)
	}
	envelope := event.Value()
	errPayload := envelope["error"].(map[string]any)
	if errPayload["retryable"] != true {
		t.Errorf("retryable = %v, want true", errPayload["retryable"])
	}
}

func TestBuildJSONErrorRetryableFalse(t *testing.T) {
	event, err := NewJSONError("error", "msg").Retryable(true).Retryable(false).Build()
	if err != nil {
		t.Fatalf("unexpected error: %v", err)
	}
	if got := event.Value()["error"].(map[string]any)["retryable"]; got != false {
		t.Errorf("retryable = %v, want false", got)
	}
}

func TestErrorFieldsAcceptObjectsOnly(t *testing.T) {
	type detail struct {
		Path string `json:"path"`
	}
	var nilMap map[string]any
	var nilTypedMap map[string]string
	for _, value := range []any{detail{"a"}, &detail{"a"}, map[string]string{"path": "a"}} {
		event, err := NewJSONError("code", "message").Fields(value).Build()
		if err != nil {
			t.Errorf("Fields(%#v): %v", value, err)
			continue
		}
		if got := event.Value()["error"].(map[string]any)["path"]; got != "a" {
			t.Errorf("Fields(%#v): path = %v, want a", value, got)
		}
	}
	for _, value := range []any{nilMap, nilTypedMap} {
		event, err := NewJSONError("code", "message").Fields(value).Build()
		if err != nil {
			t.Errorf("Fields(%#v): %v", value, err)
			continue
		}
		if got := event.Value()["error"].(map[string]any); len(got) != 2 {
			t.Errorf("Fields(%#v) added fields: %v", value, got)
		}
	}
	var nilPointer *detail
	for _, value := range []any{nil, nilPointer, 1, "text", []int{1}} {
		if _, err := NewJSONError("code", "message").Fields(value).Build(); err == nil {
			t.Errorf("Fields(%#v) built", value)
		}
	}
}

func TestBuildJSONErrorWithFields(t *testing.T) {
	builder := NewJSONError("validation_failed", "invalid input").
		Field("field", "email").
		Field("rule_id", "format")
	event, err := builder.Build()
	if err != nil {
		t.Fatalf("unexpected error: %v", err)
	}
	envelope := event.Value()
	errPayload := envelope["error"].(map[string]any)
	if errPayload["field"] != "email" || errPayload["rule_id"] != "format" {
		t.Errorf("fields not merged correctly: %v", errPayload)
	}
}

func TestBuildJSONErrorRejectsReservedField(t *testing.T) {
	builder := NewJSONError("error", "msg").Field("code", "override")
	_, err := builder.Build()
	if err == nil || !contains(err.Error(), "reserved") {
		t.Fatalf("expected reserved field error, got %v", err)
	}
}

func TestBuildJSONErrorRejectsEmptyCode(t *testing.T) {
	_, err := NewJSONError("", "message").Build()
	if err == nil {
		t.Fatalf("expected error for empty code, got nil")
	}
}

func TestBuildJSONErrorRejectsEmptyMessage(t *testing.T) {
	_, err := NewJSONError("code", "").Build()
	if err == nil {
		t.Fatalf("expected error for empty message, got nil")
	}
}

func TestBuildJSONProgress(t *testing.T) {
	event := NewJSONProgress(map[string]any{"message": "working"}).Build()
	envelope := event.Value()
	if envelope["kind"] != "progress" {
		t.Errorf("kind = %v, want 'progress'", envelope["kind"])
	}
	progressPayload := envelope["progress"].(map[string]any)
	if progressPayload["message"] != "working" {
		t.Errorf("message = %v", progressPayload["message"])
	}
}

func TestBuildJSONProgressFreePayload(t *testing.T) {
	event := NewJSONProgress("working").Build()
	if event.Value()["progress"] != "working" {
		t.Fatalf("unexpected free payload event: %#v", event.Value())
	}
}

func TestBuildJSONLog(t *testing.T) {
	event := NewJSONLog(map[string]any{"level": "info", "message": "request started", "code": "cache_miss"}).Build()
	envelope := event.Value()
	if envelope["kind"] != "log" {
		t.Errorf("kind = %v, want 'log'", envelope["kind"])
	}
	logPayload := envelope["log"].(map[string]any)
	if logPayload["level"] != "info" {
		t.Errorf("level = %v", logPayload["level"])
	}
	if logPayload["message"] != "request started" {
		t.Errorf("message = %v", logPayload["message"])
	}
	if logPayload["code"] != "cache_miss" {
		t.Errorf("code = %v, want 'cache_miss'", logPayload["code"])
	}
}

func TestBuildJSONLogFreePayload(t *testing.T) {
	event := NewJSONLog([]any{"custom", float64(1)}).Build()
	if len(event.Value()["log"].([]any)) != 2 {
		t.Fatalf("unexpected log payload: %#v", event.Value()["log"])
	}
}

func TestBuildCliError(t *testing.T) {
	event := BuildCliError("missing flag", "try --help")
	envelope := event.Value()
	errPayload := envelope["error"].(map[string]any)
	if errPayload["code"] != "cli_error" {
		t.Errorf("code = %v, want cli_error", errPayload["code"])
	}
	if errPayload["message"] != "missing flag" {
		t.Errorf("message = %v", errPayload["message"])
	}
	if errPayload["hint"] != "try --help" {
		t.Errorf("hint = %v", errPayload["hint"])
	}
}

func TestEventMarshalJSON(t *testing.T) {
	event, _ := NewJSONError("test_error", "test message").Build()
	data, err := json.Marshal(event)
	if err != nil {
		t.Fatalf("MarshalJSON failed: %v", err)
	}
	var envelope map[string]any
	if err := json.Unmarshal(data, &envelope); err != nil {
		t.Fatalf("unmarshal failed: %v", err)
	}
	if envelope["kind"] != "error" {
		t.Errorf("kind = %v", envelope["kind"])
	}
}

// ═══════════════════════════════════════════
// Helpers
// ═══════════════════════════════════════════

func deepEqual(a, b any) bool {
	// Use JSON marshaling for deep comparison
	aJSON, _ := json.Marshal(a)
	bJSON, _ := json.Marshal(b)
	return string(aJSON) == string(bJSON)
}

func TestEveryBuilderStampsTheTraceAndLeavesThePayload(t *testing.T) {
	payload := []any{"custom", 1}
	before := time.Now().UnixMilli()
	failure, err := NewJSONError("failed", "m").TimestampNow().Build()
	if err != nil {
		t.Fatal(err)
	}
	events := map[string]Event{
		"result":   NewJSONResult(payload).TimestampNow().Build(),
		"data":     NewJSONData(payload).TimestampNow().Build(),
		"progress": NewJSONProgress(payload).TimestampNow().Build(),
		"log":      NewJSONLog(payload).TimestampNow().Build(),
		"error":    failure,
	}
	after := time.Now().UnixMilli()
	for kind, event := range events {
		trace, _ := event.Value()["trace"].(map[string]any)
		stamped, ok := trace["timestamp_epoch_ms"].(int64)
		if !ok || stamped < before || stamped > after {
			t.Errorf("%s: trace = %v, want a timestamp in [%d, %d]", kind, trace, before, after)
		}
		var want any = payload
		if kind == "error" {
			want = map[string]any{"code": "failed", "message": "m"}
		}
		if !deepEqual(event.Value()[kind], want) {
			t.Errorf("%s: payload = %v", kind, event.Value()[kind])
		}
	}
}

func TestATimestampAndATraceAreSetInEitherOrder(t *testing.T) {
	trace := map[string]any{"duration_ms": 3, "timestamp_epoch_ms": 1}
	want := map[string]any{"duration_ms": 3, "timestamp_epoch_ms": 5}
	first := NewJSONLog("m").TimestampEpochMs(5).Trace(trace).Build().Value()["trace"]
	last := NewJSONLog("m").Trace(trace).TimestampEpochMs(5).Build().Value()["trace"]
	if !deepEqual(first, want) || !deepEqual(last, want) {
		t.Errorf("first = %v, last = %v, want %v", first, last, want)
	}
	if trace["timestamp_epoch_ms"] != 1 {
		t.Errorf("caller's map was modified: %v", trace)
	}
}
