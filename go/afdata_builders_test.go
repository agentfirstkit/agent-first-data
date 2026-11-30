package afdata

import (
	"encoding/json"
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
	if trace, ok := envelope["trace"].(map[string]any); !ok || len(trace) != 0 {
		t.Errorf("trace = %v, want empty object", envelope["trace"])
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
				builder.Extend(1)
			case "reserved_field":
				builder.Field("code", "other")
			case "non_object_trace":
				builder.Trace(1)
			case "serialization_failure":
				builder.Field("bad", func() {})
			default:
				t.Fatalf("unknown action %q", action)
			}
			event, err := builder.Build()
			shouldBuild := tc["should_build"].(bool)
			if (err == nil) != shouldBuild {
				t.Fatalf("should_build=%v, error=%v", shouldBuild, err)
			}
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
	if errPayload["retryable"] != false {
		t.Errorf("error.retryable = %v, want false", errPayload["retryable"])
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
	builder := NewJSONError("network_error", "connection failed").Retryable()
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

func TestBuildJSONErrorRetryableIf(t *testing.T) {
	cases := []bool{true, false}
	for _, shouldRetry := range cases {
		builder := NewJSONError("error", "msg").RetryableIf(shouldRetry)
		event, err := builder.Build()
		if err != nil {
			t.Fatalf("unexpected error: %v", err)
		}
		envelope := event.Value()
		errPayload := envelope["error"].(map[string]any)
		if errPayload["retryable"] != shouldRetry {
			t.Errorf("retryable = %v, want %v", errPayload["retryable"], shouldRetry)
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

func TestTimestampNowStampsLogAndProgress(t *testing.T) {
	before := time.Now().UnixMilli()
	input := map[string]any{"message": "m", "timestamp_epoch_ms": int64(1)}
	log := NewJSONLog(input).TimestampNow().Build().Value()["log"].(map[string]any)
	progress := NewJSONProgress(map[string]any{"message": "m"}).TimestampNow().Build().Value()["progress"].(map[string]any)
	after := time.Now().UnixMilli()
	for name, payload := range map[string]map[string]any{"log": log, "progress": progress} {
		stamped, ok := payload["timestamp_epoch_ms"].(int64)
		if !ok || stamped < before || stamped > after {
			t.Errorf("%s timestamp_epoch_ms = %v, want in [%d, %d]", name, payload["timestamp_epoch_ms"], before, after)
		}
		if payload["message"] != "m" {
			t.Errorf("%s message = %v", name, payload["message"])
		}
	}
	if input["timestamp_epoch_ms"] != int64(1) {
		t.Errorf("caller's map was modified: %v", input)
	}
}

func TestTimestampNowLeavesNonObjectPayloadUnchanged(t *testing.T) {
	payload := []any{"custom", float64(1)}
	got := NewJSONLog(payload).TimestampNow().Build().Value()["log"].([]any)
	if len(got) != 2 || got[0] != "custom" {
		t.Errorf("payload = %v", got)
	}
}

func TestTimestampEpochMsStampsNativeObjects(t *testing.T) {
	type phase struct {
		Name string `json:"phase"`
	}
	for _, input := range []any{phase{"sync"}, &phase{"sync"}, map[string]string{"phase": "sync"}} {
		progress := NewJSONProgress(input).TimestampEpochMs(5).Build().Value()["progress"]
		log := NewJSONLog(input).TimestampEpochMs(5).Build().Value()["log"]
		want := map[string]any{"phase": "sync", "timestamp_epoch_ms": 5}
		if !deepEqual(progress, want) || !deepEqual(log, want) {
			t.Errorf("%T: progress = %v, log = %v, want %v", input, progress, log, want)
		}
	}
}
