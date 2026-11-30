// Package afdata implements Agent-First Data (AFDATA) output formatting
// and protocol templates.
//
// Public APIs include protocol v1 builders + 2 value-copy redactors (redact
// _secret and _url fields) + 2 URL-string redactors (operate on one URL
// string; the value redactors apply these to _url fields) + the Render output
// entry point + 4 utilities + CLI helpers + OutputFormat + RedactionPolicy +
// Redactor + PlainStyle + OutputOptions + LogFilters.
package afdata

import (
	"bytes"
	"encoding/json"
	"fmt"
	"math"
	"math/big"
	"reflect"
	"regexp"
	"sort"
	"strconv"
	"strings"
	"time"
	"unicode/utf16"
	"unicode/utf8"
)

const maxSafeInteger = uint64(9007199254740991)

// LogLevel represents the severity level for log events.
type LogLevel string

const (
	LogLevelDebug LogLevel = "debug"
	LogLevelInfo  LogLevel = "info"
	LogLevelWarn  LogLevel = "warn"
	LogLevelError LogLevel = "error"
)

// Event represents an SDK-built protocol v1 event envelope. Non-error builders
// retain caller-provided traces verbatim; validate external traces explicitly.
type Event struct {
	envelope map[string]any
}

// BuilderError represents an error encountered during builder construction,
// with structured details about what validation failed.
type BuilderError struct {
	msg string
	// Can be expanded with structured fields for errors.As() matching
}

func (e *BuilderError) Error() string {
	return e.msg
}

// ═══════════════════════════════════════════
// Public API: Protocol v1 Builders and Validation
// ═══════════════════════════════════════════

// MarshalJSON implements json.Marshaler, allowing Event to be serialized as JSON.
func (e Event) MarshalJSON() ([]byte, error) {
	return marshalUnescaped(e.envelope)
}

// marshalUnescaped is json.Marshal without HTML escaping. The default turns
// `&`, `<` and `>` into `\u0026`-style escapes, so a URL with a query string
// would read differently here than in the other three SDKs and would no longer
// match a plain grep for it. encoding/json also escapes U+2028 and U+2029
// regardless of that setting; those are restored to raw characters, as the
// other SDKs write them.
func marshalUnescaped(value any) ([]byte, error) {
	var buf bytes.Buffer
	enc := json.NewEncoder(&buf)
	enc.SetEscapeHTML(false)
	if err := enc.Encode(value); err != nil {
		return nil, err
	}
	return unescapeLineSeparators(bytes.TrimSuffix(buf.Bytes(), []byte("\n"))), nil
}

// unescapeLineSeparators turns encoding/json's   and   escapes back
// into the raw characters. Escapes are consumed in pairs, so the text
// `\\u2028` (an escaped backslash followed by "u2028") is left alone.
func unescapeLineSeparators(encoded []byte) []byte {
	if !bytes.Contains(encoded, []byte(`\u202`)) {
		return encoded
	}
	out := make([]byte, 0, len(encoded))
	for i := 0; i < len(encoded); i++ {
		if encoded[i] != '\\' || i+1 >= len(encoded) {
			out = append(out, encoded[i])
			continue
		}
		if i+5 < len(encoded) && encoded[i+1] == 'u' {
			switch string(encoded[i+2 : i+6]) {
			case "2028":
				out = append(out, " "...)
				i += 5
				continue
			case "2029":
				out = append(out, " "...)
				i += 5
				continue
			}
		}
		out = append(out, encoded[i], encoded[i+1])
		i++
	}
	return out
}

// Value returns the underlying envelope as a map for introspection.
// Callers should not modify the returned map.
func (e Event) Value() map[string]any {
	return e.envelope
}

// BuildCliError builds a standard CLI error with code "cli_error".
// Pass empty string for hint to omit it. This helper is infallible: an empty
// message is replaced with a stable placeholder.
func BuildCliError(message string, hint string) Event {
	if message == "" {
		message = "unspecified error"
	}
	builder := NewJSONError("cli_error", message)
	if hint != "" {
		builder.Hint(hint)
	}
	event, err := builder.Build()
	if err == nil {
		return event
	}
	return Event{envelope: map[string]any{
		"kind": "error",
		"error": map[string]any{
			"code":      "cli_error",
			"message":   "unspecified error",
			"retryable": false,
		},
		"trace": map[string]any{},
	}}
}

// ═════════════════════════════════════════════
// JSON Result Builder
// ═════════════════════════════════════════════

// JSONResultBuilder constructs result events with optional trace.
type JSONResultBuilder struct {
	result any
	trace  any
}

// NewJSONResult creates a builder for a result event.
func NewJSONResult(result any) *JSONResultBuilder {
	return &JSONResultBuilder{result: result}
}

// Trace sets the trace object (must be or produce a JSON object).
func (b *JSONResultBuilder) Trace(trace any) *JSONResultBuilder {
	b.trace = trace
	return b
}

// Build constructs the Event. This builder cannot fail.
func (b *JSONResultBuilder) Build() Event {
	envelope := map[string]any{
		"kind":   "result",
		"result": b.result,
		"trace":  normalizeTrace(b.trace),
	}
	return Event{envelope: envelope}
}

// normalizeTrace coerces a builder trace into an object when it round-trips
// through JSON as one, and otherwise returns it unchanged. It never fails: an
// invalid (non-object) trace surfaces later at ValidateProtocolEvent, not at
// Build time. A nil trace becomes an empty object.
func normalizeTrace(trace any) any {
	if trace == nil {
		return map[string]any{}
	}
	if obj, ok := trace.(map[string]any); ok {
		return obj
	}
	if obj, err := marshalToObject(trace); err == nil {
		return obj
	}
	return trace
}

// marshalToObject converts value through the native-values walk and returns
// the resulting object. A nil value (JSON null) yields (nil, nil); any other
// non-object shape is an error. Integers keep their exact decimal text as
// json.Number, so values beyond 2^53 and uint64 survive.
func marshalToObject(value any) (map[string]any, error) {
	switch converted := sanitizeForJSON(value).(type) {
	case nil:
		return nil, nil
	case map[string]any:
		return converted, nil
	default:
		return nil, fmt.Errorf("value is not an object: %T", value)
	}
}

// ═════════════════════════════════════════════
// JSON Error V1 Builder
// ═════════════════════════════════════════════

// JSONErrorBuilder constructs error events with optional hint, retryable, fields, and trace.
type JSONErrorBuilder struct {
	code      string
	message   string
	retryable bool
	hint      string
	fields    map[string]any
	trace     any
	errs      []error
	fieldErrs []string
}

// NewJSONError creates a builder for an error event.
// code and message must be non-empty strings.
func NewJSONError(code string, message string) *JSONErrorBuilder {
	b := &JSONErrorBuilder{
		code:      code,
		message:   message,
		retryable: false,
		fields:    make(map[string]any),
	}
	if code == "" {
		b.errs = append(b.errs, &BuilderError{msg: "error code must be non-empty"})
	}
	if message == "" {
		b.errs = append(b.errs, &BuilderError{msg: "error message must be non-empty"})
	}
	return b
}

// Retryable marks the error as retryable (true).
func (b *JSONErrorBuilder) Retryable() *JSONErrorBuilder {
	b.retryable = true
	return b
}

// RetryableIf marks the error as retryable based on a boolean condition.
func (b *JSONErrorBuilder) RetryableIf(flag bool) *JSONErrorBuilder {
	b.retryable = flag
	return b
}

// Hint sets the optional hint string.
func (b *JSONErrorBuilder) Hint(text string) *JSONErrorBuilder {
	if text != "" {
		b.hint = text
	}
	return b
}

// HintIfSome sets a nonempty hint when one was supplied.
func (b *JSONErrorBuilder) HintIfSome(text *string) *JSONErrorBuilder {
	if text != nil {
		return b.Hint(*text)
	}
	return b
}

// Field adds a single extension field.
// Reserved field names (code, message, hint, retryable) are recorded as errors,
// returned at Build() time.
func (b *JSONErrorBuilder) Field(name string, value any) *JSONErrorBuilder {
	if isReservedErrorField(name) {
		b.fieldErrs = append(b.fieldErrs, fmt.Sprintf("field %q is reserved", name))
		return b
	}
	b.fields[name] = value
	return b
}

// Fields merges extension fields from a map.
// Reserved field names are skipped with an error recorded.
func (b *JSONErrorBuilder) Fields(obj map[string]any) *JSONErrorBuilder {
	if obj == nil {
		return b
	}
	for k, v := range obj {
		b.Field(k, v)
	}
	return b
}

// Extend merges fields from a struct (serialized via json tags) or map.
// Reserved field names are rejected with an error recorded.
func (b *JSONErrorBuilder) Extend(value any) *JSONErrorBuilder {
	if value == nil {
		return b
	}
	obj, err := marshalToObject(value)
	if err != nil {
		b.errs = append(b.errs, &BuilderError{msg: "extend: value must serialize to a JSON object"})
		return b
	}
	b.Fields(obj)
	return b
}

// Trace sets the trace object.
func (b *JSONErrorBuilder) Trace(trace any) *JSONErrorBuilder {
	b.trace = trace
	return b
}

// Build constructs the Event, performing strict validation.
func (b *JSONErrorBuilder) Build() (Event, error) {
	if len(b.errs) > 0 {
		return Event{}, b.errs[0]
	}
	if len(b.fieldErrs) > 0 {
		return Event{}, &BuilderError{msg: b.fieldErrs[0]}
	}

	errorPayload := make(map[string]any)
	for k, v := range b.fields {
		errorPayload[k] = v
	}
	errorPayload["code"] = b.code
	errorPayload["message"] = b.message
	errorPayload["retryable"] = b.retryable
	if b.hint != "" {
		errorPayload["hint"] = b.hint
	}

	traceObj := map[string]any{}
	if b.trace != nil {
		if obj, ok := b.trace.(map[string]any); ok {
			traceObj = obj
		} else {
			obj, err := marshalToObject(b.trace)
			if err != nil {
				return Event{}, &BuilderError{msg: "trace must be a JSON object"}
			}
			traceObj = obj
		}
	}

	envelope := map[string]any{
		"kind":  "error",
		"error": errorPayload,
		"trace": traceObj,
	}
	if _, err := json.Marshal(envelope); err != nil {
		return Event{}, &BuilderError{msg: fmt.Sprintf("event is not JSON serializable: %v", err)}
	}
	return Event{envelope: envelope}, nil
}

func isReservedErrorField(name string) bool {
	return name == "code" || name == "message" || name == "hint" || name == "retryable"
}

// stampTimestamp copies an object payload and sets timestamp_epoch_ms.
// Non-object payloads are returned as supplied.
func stampTimestamp(payload any, epochMs int64) any {
	object, ok := payload.(map[string]any)
	if !ok {
		var err error
		object, err = marshalToObject(payload)
		if err != nil || object == nil {
			return payload
		}
	}
	stamped := make(map[string]any, len(object)+1)
	for key, value := range object {
		stamped[key] = value
	}
	stamped["timestamp_epoch_ms"] = epochMs
	return stamped
}

// ═════════════════════════════════════════════
// JSON Progress Builder
// ═════════════════════════════════════════════

// JSONProgressBuilder constructs progress events from a tool-defined payload and optional trace.
type JSONProgressBuilder struct {
	payload any
	trace   any
}

// NewJSONProgress creates a builder for a progress event.
func NewJSONProgress(payload any) *JSONProgressBuilder {
	return &JSONProgressBuilder{payload: payload}
}

// Trace sets the trace object.
func (b *JSONProgressBuilder) Trace(trace any) *JSONProgressBuilder {
	b.trace = trace
	return b
}

// TimestampNow writes the current time into the payload as
// timestamp_epoch_ms (milliseconds since the Unix epoch), replacing any
// existing value. Only an object-shaped payload (a map or struct) has a place for the
// field; any other payload is left unchanged. The caller's map is not modified.
func (b *JSONProgressBuilder) TimestampNow() *JSONProgressBuilder {
	return b.TimestampEpochMs(time.Now().UnixMilli())
}

// TimestampEpochMs sets the timestamp on an object-shaped payload (a map or
// struct), replacing any existing value.
func (b *JSONProgressBuilder) TimestampEpochMs(epochMs int64) *JSONProgressBuilder {
	b.payload = stampTimestamp(b.payload, epochMs)
	return b
}

// Build constructs the Event. This builder cannot fail.
func (b *JSONProgressBuilder) Build() Event {
	envelope := map[string]any{
		"kind":     "progress",
		"progress": b.payload,
		"trace":    normalizeTrace(b.trace),
	}
	return Event{envelope: envelope}
}

// ═════════════════════════════════════════════
// JSON Log Builder
// ═════════════════════════════════════════════

// JSONLogBuilder constructs log events from a tool-defined payload and optional trace.
type JSONLogBuilder struct {
	payload any
	trace   any
}

// NewJSONLog creates a builder for a log event.
func NewJSONLog(payload any) *JSONLogBuilder {
	return &JSONLogBuilder{payload: payload}
}

// Trace sets the trace object.
func (b *JSONLogBuilder) Trace(trace any) *JSONLogBuilder {
	b.trace = trace
	return b
}

// TimestampNow writes the current time into the payload as
// timestamp_epoch_ms (milliseconds since the Unix epoch), replacing any
// existing value. Only an object-shaped payload (a map or struct) has a place for the
// field; any other payload is left unchanged. The caller's map is not modified.
func (b *JSONLogBuilder) TimestampNow() *JSONLogBuilder {
	return b.TimestampEpochMs(time.Now().UnixMilli())
}

// TimestampEpochMs sets the timestamp on an object-shaped payload (a map or
// struct), replacing any existing value.
func (b *JSONLogBuilder) TimestampEpochMs(epochMs int64) *JSONLogBuilder {
	b.payload = stampTimestamp(b.payload, epochMs)
	return b
}

// Build constructs the Event. This builder cannot fail.
func (b *JSONLogBuilder) Build() Event {
	envelope := map[string]any{
		"kind":  "log",
		"log":   b.payload,
		"trace": normalizeTrace(b.trace),
	}
	return Event{envelope: envelope}
}

// ValidateProtocolEvent validates one protocol v1 event envelope. When strict
// is true, it additionally applies the recommended strict profile: a required
// trace object and event.error.retryable required and boolean.
func ValidateProtocolEvent(event any, strict bool) error {
	obj, ok := event.(map[string]any)
	if !ok {
		return fmt.Errorf("event must be a JSON object")
	}
	kind, ok := obj["kind"].(string)
	if !ok {
		return fmt.Errorf("event.kind must be one of result, error, progress, log")
	}
	switch kind {
	case "result", "error", "progress", "log":
	default:
		return fmt.Errorf("unsupported event kind %q", kind)
	}
	if _, ok := obj[kind]; !ok {
		return fmt.Errorf("event payload field %q is required", kind)
	}
	for key := range obj {
		if key != "kind" && key != kind && key != "trace" {
			return fmt.Errorf("unexpected top-level field %q", key)
		}
	}
	trace, hasTrace := obj["trace"]
	if hasTrace {
		if _, ok := trace.(map[string]any); !ok {
			return fmt.Errorf("event.trace must be a JSON object when present")
		}
	}
	if strict && !hasTrace {
		return fmt.Errorf("event.trace is required by the strict profile")
	}
	if kind == "error" {
		if err := validateErrorPayload(obj["error"]); err != nil {
			return err
		}
	}
	if !strict {
		return nil
	}
	switch kind {
	case "error":
		return validateStrictErrorPayload(obj["error"])
	default:
		return nil
	}
}

func validateErrorPayload(value any) error {
	errorPayload, ok := value.(map[string]any)
	if !ok {
		return fmt.Errorf("event.error must be a JSON object")
	}
	code, ok := errorPayload["code"].(string)
	if !ok || code == "" {
		return fmt.Errorf("event.error.code must be a non-empty string")
	}
	message, ok := errorPayload["message"].(string)
	if !ok || message == "" {
		return fmt.Errorf("event.error.message must be a non-empty string")
	}
	if hint, ok := errorPayload["hint"]; ok {
		if _, ok := hint.(string); !ok {
			return fmt.Errorf("event.error.hint must be a string when present")
		}
	}
	if retryable, ok := errorPayload["retryable"]; ok {
		if _, ok := retryable.(bool); !ok {
			return fmt.Errorf("event.error.retryable must be a boolean when present")
		}
	}
	return nil
}

// ValidateProtocolStream validates a finite structured CLI event stream:
// (log | progress)* -> exactly one (result | error) -> end. When strict is
// true, every event is additionally validated against the strict profile
// (see ValidateProtocolEvent).
func ValidateProtocolStream(events []any, strict bool) error {
	terminalSeen := false
	for idx, event := range events {
		if err := ValidateProtocolEvent(event, strict); err != nil {
			return fmt.Errorf("event %d: %w", idx, err)
		}
		kind := event.(map[string]any)["kind"].(string)
		switch kind {
		case "log", "progress":
			if terminalSeen {
				return fmt.Errorf("event %d: non-terminal event after terminal", idx)
			}
		case "result", "error":
			if terminalSeen {
				return fmt.Errorf("event %d: duplicate terminal event", idx)
			}
			terminalSeen = true
		default:
			return fmt.Errorf("event %d: unsupported event kind %q", idx, kind)
		}
	}
	if !terminalSeen {
		return fmt.Errorf("event stream must contain exactly one terminal result or error")
	}
	return nil
}

func validateStrictErrorPayload(value any) error {
	errorPayload, ok := value.(map[string]any)
	if !ok {
		return fmt.Errorf("event.error must be a JSON object")
	}
	// Validate retryable is present and boolean
	retryable, ok := errorPayload["retryable"]
	if !ok {
		return fmt.Errorf("event.error.retryable is required by the strict profile")
	}
	if _, ok := retryable.(bool); !ok {
		return fmt.Errorf("event.error.retryable must be a boolean")
	}
	return nil
}

func isNonNegativeInteger(value any) bool {
	v := reflect.ValueOf(value)
	if !v.IsValid() {
		return false
	}
	switch v.Kind() {
	case reflect.Int, reflect.Int8, reflect.Int16, reflect.Int32, reflect.Int64:
		return v.Int() >= 0
	case reflect.Uint, reflect.Uint8, reflect.Uint16, reflect.Uint32, reflect.Uint64:
		return true
	case reflect.Float32, reflect.Float64:
		f := v.Float()
		return f >= 0 && math.Trunc(f) == f
	default:
		return false
	}
}

// ═══════════════════════════════════════════
// Public API: Output Formatters
// ═══════════════════════════════════════════

// RedactionPolicy controls scoped redaction behavior for Render.
//
// The policy selects a scope inside a structured value. A command line
// (Redactor.Argv) and a bare URL string (Redactor.URL) have no result/trace
// split to scope to, so on those two paths TraceOnly redacts in full like All,
// and only RedactionOff turns redaction off.
type RedactionPolicy string

const (
	// RedactionAll redacts every secret field anywhere in the value (the default;
	// also the zero value "" of RedactionPolicy behaves as All).
	RedactionAll RedactionPolicy = "All"
	// RedactionTraceOnly redacts only inside the top-level trace object.
	RedactionTraceOnly RedactionPolicy = "TraceOnly"
	// RedactionOff redacts nothing.
	RedactionOff RedactionPolicy = "Off"
)

// redactsUnscopedInput reports whether this policy redacts an input that carries
// no scope of its own — a command line or a single URL string, as opposed to a
// JSON value with a trace object to narrow to.
//
// TraceOnly narrows where redaction applies within a value; it does not weaken
// redaction. A standalone argv or URL has no non-trace half to leave alone — and
// both are diagnostic material by construction, the very thing TraceOnly scrubs
// — so TraceOnly redacts them in full, exactly like All. Only Off, the caller
// explicitly asking for raw output, disables redaction, and it does so on all
// three paths alike.
func (p RedactionPolicy) redactsUnscopedInput() bool {
	return p != RedactionOff
}

// Redactor configures scoped redaction and extra secret field names.
// The zero value applies default full redaction with no extra names.
type Redactor struct {
	// SecretNames are field names to redact in addition to _secret suffixes.
	// Matching is exact field-name equality at any nesting level. The same list
	// also matches URL query-parameter names inside _url fields (see URL).
	SecretNames []string
	// URLNames are exact legacy field names whose string leaves receive
	// URL-aware redaction in addition to _url/_URL fields.
	URLNames []string
	// RevealNames exempts exact structured field names; URL parameters and argv stay redacted.
	RevealNames []string
	// Policy controls where redaction is applied. Empty means default full redaction.
	Policy RedactionPolicy
}

// Value returns a JSON-safe copy of v with the redactor's redaction applied.
func (r Redactor) Value(v any) any {
	sanitized := sanitizeForJSON(v)
	context := newRedactionContext(r)
	return applyRedactionPolicyWithContext(sanitized, r.Policy, context)
}

// ValueAt redacts a selected value in context. Non-nil path entries are
// fields, and nil enters an array element.
func (r Redactor) ValueAt(path []*string, value any) any {
	if len(path) > maxDepth {
		path = path[:maxDepth]
	}
	root := value
	for i := len(path) - 1; i >= 0; i-- {
		if field := path[i]; field != nil {
			root = map[string]any{*field: root}
		} else {
			root = []any{root}
		}
	}
	shown := r.Value(root)
	for _, field := range path {
		switch node := shown.(type) {
		case map[string]any:
			if field == nil {
				return shown
			}
			shown = node[*field]
		case []any:
			shown = node[0]
		default:
			return shown
		}
	}
	return shown
}

// IsSecretPath reports whether the structural path has a concealed field
// within the policy's scope.
func (r Redactor) IsSecretPath(path []*string) bool {
	switch r.Policy {
	case RedactionOff:
		return false
	case RedactionTraceOnly:
		if len(path) == 0 || path[0] == nil || *path[0] != "trace" {
			return false
		}
	}
	context := newRedactionContext(r)
	for _, field := range path {
		if field != nil && context.isSecretKey(*field) && !context.reveals(*field) {
			return true
		}
	}
	return false
}

// URL redacts secret components of a single URL string.
//
// A query parameter is redacted iff its (form-decoded) name ends in
// _secret/_SECRET or matches an exact entry in SecretNames. A fragment written
// in the same k=v&k=v shape — how an OAuth implicit-flow response carries its
// token — is redacted by that same rule; any other fragment passes through
// byte-for-byte. The userinfo password (scheme://user:pass@host) is always
// redacted as a structural rule.
// Only the secret spans are replaced with "***"; every other byte is preserved.
// A string that is not a single, whitespace-free, scheme-prefixed URL (including
// a URL embedded in surrounding prose) is returned unchanged.
//
// A URL is unscoped input: RedactionOff returns it unchanged, every other policy
// redacts it in full.
func (r Redactor) URL(rawURL string) string {
	if !r.Policy.redactsUnscopedInput() {
		return rawURL
	}
	context := newRedactionContext(r)
	if redacted, ok := redactURLInStr(rawURL, context); ok {
		return redacted
	}
	return rawURL
}

// URLsInText redacts complete scheme-prefixed URL spans embedded in prose.
// Surrounding text is never scanned for secret-looking names or values.
func (r Redactor) URLsInText(text string) string {
	if !r.Policy.redactsUnscopedInput() {
		return text
	}
	return redactURLsInTextWithContext(text, newRedactionContext(r))
}

// Argv redacts secret values out of a command line, using the redactor's
// policy and secret names.
//
// A long flag whose name is secret by AFDATA naming (--api-key-secret, or an
// exact SecretNames entry) has its value replaced by "***", in both
// --flag=value and --flag value spellings. Everything else is preserved
// byte-for-byte.
//
// Free text is deliberately never scanned: a bare api_key_secret=sk-live
// positional, or a secret-looking token after a non-secret flag, is left alone.
// AFDATA decides sensitivity from the field name, and argv is no exception —
// rename the flag rather than pattern-matching values. A flag with no value
// (end of argv, or followed by another flag) is likewise left inspectable.
//
// Only long (--) flags are recognized, matching the convention's
// long-flags-only rule.
//
// A command line is unscoped input: RedactionOff returns args unchanged, every
// other policy redacts in full.
func (r Redactor) Argv(args []string) []string {
	out := make([]string, 0, len(args))
	if !r.Policy.redactsUnscopedInput() {
		return append(out, args...)
	}
	context := newRedactionContext(r)
	redactNext := false
	for _, arg := range args {
		if redactNext {
			redactNext = false
			if !strings.HasPrefix(arg, "--") {
				out = append(out, redactedMarker)
				continue
			}
		}
		if rest, ok := strings.CutPrefix(arg, "--"); ok {
			if name, _, found := strings.Cut(rest, "="); found {
				if isSecretFlagName(name, context) {
					out = append(out, "--"+name+"="+redactedMarker)
					continue
				}
			} else if isSecretFlagName(rest, context) {
				redactNext = true
			}
		}
		out = append(out, arg)
	}
	return out
}

// isSecretFlagName reports whether a long flag's name is secret by AFDATA
// naming, normalizing the kebab-case flag spelling to the snake_case field
// spelling the convention is defined in.
func isSecretFlagName(flagName string, context redactionContext) bool {
	normalized := strings.ReplaceAll(flagName, "-", "_")
	return context.isSecretKey(normalized) || context.isSecretKey(flagName)
}

// PlainStyle controls plain (logfmt) rendering style. It affects plain output
// ONLY; JSON and YAML are structure-preserving and ignore it.
type PlainStyle string

const (
	// PlainStyleReadable strips AFDATA suffixes and formats values.
	PlainStyleReadable PlainStyle = "Readable"
	// PlainStyleRaw preserves keys and values after redaction.
	PlainStyleRaw PlainStyle = "Raw"
)

// OutputOptions combines redaction and rendering style.
type OutputOptions struct {
	Redaction Redactor
	Style     PlainStyle
}

// OutputOptionsForPolicy returns OutputOptions with the given redaction policy
// and the default (Readable) style.
func OutputOptionsForPolicy(p RedactionPolicy) OutputOptions {
	return OutputOptions{Redaction: Redactor{Policy: p}}
}

// renderJSON formats value as single-line JSON with the given output options.
// JSON ignores PlainStyle and preserves original keys and values after redaction.
func renderJSON(value any, options OutputOptions) string {
	return marshalOutputJSON(options.Redaction.Value(value))
}

func marshalOutputJSON(value any) string {
	out, err := marshalUnescaped(value)
	if err != nil {
		// Last-resort fallback: preserve JSONL contract even for pathological inputs.
		fallback, _ := json.Marshal(map[string]any{
			"error":  "output_json_failed",
			"detail": err.Error(),
		})
		return string(fallback)
	}
	return string(out)
}

// renderYaml formats value as multi-line YAML with the given output options.
// Structure-preserving: like JSON, original keys, scalar types, and numeric
// semantics are kept after redaction; secrets are still redacted. YAML output
// ignores PlainStyle.
func renderYaml(value any, options OutputOptions) string {
	lines := []string{"---"}
	v := options.Redaction.Value(value)
	renderYamlRaw(v, 0, &lines)
	return strings.Join(lines, "\n")
}

// renderPlain formats value as single-line logfmt with the given output
// options. Keys are stripped and values formatted unless PlainStyleRaw is
// set; secrets are always redacted.
func renderPlain(value any, options OutputOptions) string {
	var pairs [][2]string
	v := options.Redaction.Value(value)
	if _, ok := v.(map[string]any); !ok {
		return escapePlainText(plainScalar(v), false)
	}
	if options.Style == PlainStyleRaw {
		collectPlainPairsRaw(v, "", &pairs)
	} else {
		collectPlainPairs(v, "", &pairs)
	}
	if len(pairs) == 0 {
		return "{}"
	}
	sort.Slice(pairs, func(i, j int) bool {
		return jcsLess(pairs[i][0], pairs[j][0])
	})
	parts := make([]string, len(pairs))
	for i, p := range pairs {
		parts[i] = fmt.Sprintf("%s=%s", quoteLogfmtKey(p[0]), quoteLogfmtValue(p[1]))
	}
	return strings.Join(parts, " ")
}

// ═══════════════════════════════════════════
// Public API: Redaction & Utility
// ═══════════════════════════════════════════

// RedactedValue returns a JSON-safe copy with default _secret redaction applied.
// For scoped redaction or extra secret names, use Redactor.Value.
func RedactedValue(value any) any {
	return Redactor{}.Value(value)
}

// RedactURLSecrets redacts secret components of a single URL string, using
// default options. Returns url with its userinfo password and any
// _secret-suffixed query parameter values replaced by "***".
// For extra secret names, use Redactor.URL.
func RedactURLSecrets(rawURL string) string {
	return Redactor{}.URL(rawURL)
}

// RedactURLsInText redacts complete scheme-prefixed URL spans embedded in
// prose, using default secret-name rules. It is opt-in; structured redaction
// never scans arbitrary prose.
func RedactURLsInText(text string) string {
	return Redactor{}.URLsInText(text)
}

// RedactArgv redacts secret values out of a command line, using default
// options. Returns args with the value of every _secret-suffixed long flag
// replaced by "***", covering both --flag=value and --flag value.
// For extra secret names or a non-default policy, use Redactor.Argv.
//
// Intended for CLIs that record their own invocation — startup diagnostics,
// audit trails, crash reports — where writing argv verbatim would put a
// credential in the log.
func RedactArgv(args []string) []string {
	return Redactor{}.Argv(args)
}

// NormalizeUTCOffset normalizes a fixed UTC offset string to AFDATA canonical form.
// It returns "UTC" for zero offset, or ±HH:MM for non-zero offsets. This helper
// handles fixed offsets only; IANA timezone names and DST rules are out of scope.
func NormalizeUTCOffset(s string) (string, bool) {
	s = strings.TrimSpace(s)
	if strings.EqualFold(s, "UTC") || strings.EqualFold(s, "Z") {
		return "UTC", true
	}
	if s == "" || (s[0] != '+' && s[0] != '-') {
		return "", false
	}
	sign := s[0]
	hours, minutes, ok := parseUTCOffsetBody(s[1:])
	if !ok || hours > 23 || minutes > 59 {
		return "", false
	}
	if hours == 0 && minutes == 0 {
		return "UTC", true
	}
	return fmt.Sprintf("%c%02d:%02d", sign, hours, minutes), true
}

// IsValidRFC3339Date reports whether s is an RFC 3339 full-date (YYYY-MM-DD).
func IsValidRFC3339Date(s string) bool {
	if len(s) != 10 || s[4] != '-' || s[7] != '-' {
		return false
	}
	year, ok := parseASCIIInt(s[0:4])
	if !ok {
		return false
	}
	month, ok := parseASCIIInt(s[5:7])
	if !ok {
		return false
	}
	day, ok := parseASCIIInt(s[8:10])
	if !ok {
		return false
	}
	return month >= 1 && month <= 12 && day >= 1 && day <= daysInMonth(year, month)
}

// IsValidRFC3339Time reports whether s is an RFC 3339 partial-time (HH:MM:SS[.fraction]).
func IsValidRFC3339Time(s string) bool {
	if len(s) < 8 || s[2] != ':' || s[5] != ':' {
		return false
	}
	hour, ok := parseASCIIInt(s[0:2])
	if !ok {
		return false
	}
	minute, ok := parseASCIIInt(s[3:5])
	if !ok {
		return false
	}
	second, ok := parseASCIIInt(s[6:8])
	if !ok {
		return false
	}
	if hour > 23 || minute > 59 || second > 59 {
		return false
	}
	if len(s) == 8 {
		return true
	}
	if s[8] != '.' || len(s) == 9 {
		return false
	}
	return isASCIIDigits(s[9:])
}

// IsValidRFC3339 reports whether s is a complete RFC 3339 date-time, such as
// 2026-02-14T10:30:00Z or 2026-02-14T10:30:00.5+08:00. Composed from
// IsValidRFC3339Date and IsValidRFC3339Time: a full-date, a T/t separator, a
// partial-time (with optional fractional seconds), and a mandatory time-offset
// (Z/z or ±HH:MM with HH in 00..23 and MM in 00..59). The offset is required, so
// a bare 2026-02-14T10:30:00 is rejected; a space separator is rejected; and a
// leap second (:60) is rejected, matching IsValidRFC3339Time. Non-ASCII input is
// rejected.
func IsValidRFC3339(s string) bool {
	if len(s) < 20 || !isASCIIString(s) {
		return false
	}
	if !IsValidRFC3339Date(s[0:10]) {
		return false
	}
	if s[10] != 'T' && s[10] != 't' {
		return false
	}
	rest := s[11:]
	var partial string
	if last := rest[len(rest)-1]; last == 'Z' || last == 'z' {
		partial = rest[:len(rest)-1]
	} else {
		if len(rest) < 6 || !isRFC3339NumOffset(rest[len(rest)-6:]) {
			return false
		}
		partial = rest[:len(rest)-6]
	}
	return IsValidRFC3339Time(partial)
}

func isRFC3339NumOffset(o string) bool {
	if len(o) != 6 || (o[0] != '+' && o[0] != '-') || o[3] != ':' {
		return false
	}
	hours, ok := parseASCIIInt(o[1:3])
	if !ok {
		return false
	}
	minutes, ok := parseASCIIInt(o[4:6])
	if !ok {
		return false
	}
	return hours <= 23 && minutes <= 59
}

func isASCIIString(s string) bool {
	for i := 0; i < len(s); i++ {
		if s[i] >= 0x80 {
			return false
		}
	}
	return true
}

// IsValidBCP47 reports whether s is a structurally well-formed BCP 47 (RFC 5646)
// language tag. This is a grammar-level check, not a registry lookup: it accepts
// hyphen-separated ASCII-alphanumeric subtags (each 1-8 characters) whose primary
// subtag is a 2-3 letter language code, or the x/i privateuse/grandfathered lead.
// It rejects the POSIX underscore form (zh_CN), empty or misplaced hyphens, non-ASCII,
// and out-of-range primaries such as chinese. It does not verify that subtags are
// registered with IANA.
func IsValidBCP47(s string) bool {
	subtags := strings.Split(s, "-")
	if strings.EqualFold(s, "i") {
		return false
	}
	privateUse := false
	for index, subtag := range subtags {
		if !privateUse && strings.EqualFold(subtag, "x") {
			if index == len(subtags)-1 {
				return false
			}
			privateUse = true
		}
		if len(subtag) < 1 || len(subtag) > 8 || !isASCIIAlnumString(subtag) {
			return false
		}
		if index == 0 {
			isLanguage := len(subtag) >= 2 && len(subtag) <= 3 && isASCIIAlphaString(subtag)
			isSpecial := strings.EqualFold(subtag, "x") || strings.EqualFold(subtag, "i")
			if !isLanguage && !isSpecial {
				return false
			}
		}
	}
	return true
}

func isASCIIAlnumString(s string) bool {
	for i := 0; i < len(s); i++ {
		if !isASCIIAlphanumeric(s[i]) {
			return false
		}
	}
	return true
}

func isASCIIAlphaString(s string) bool {
	for i := 0; i < len(s); i++ {
		if !isASCIIAlpha(s[i]) {
			return false
		}
	}
	return true
}

func parseUTCOffsetBody(body string) (int, int, bool) {
	if body == "" {
		return 0, 0, false
	}
	if strings.Contains(body, ":") {
		parts := strings.Split(body, ":")
		if len(parts) != 2 || parts[0] == "" || len(parts[0]) > 2 || len(parts[1]) != 2 {
			return 0, 0, false
		}
		hours, ok := parseASCIIInt(parts[0])
		if !ok {
			return 0, 0, false
		}
		minutes, ok := parseASCIIInt(parts[1])
		return hours, minutes, ok
	}
	if !isASCIIDigits(body) {
		return 0, 0, false
	}
	switch len(body) {
	case 1, 2:
		hours, ok := parseASCIIInt(body)
		return hours, 0, ok
	case 4:
		hours, ok := parseASCIIInt(body[:2])
		if !ok {
			return 0, 0, false
		}
		minutes, ok := parseASCIIInt(body[2:])
		return hours, minutes, ok
	default:
		return 0, 0, false
	}
}

func parseASCIIInt(s string) (int, bool) {
	if !isASCIIDigits(s) {
		return 0, false
	}
	n, err := strconv.Atoi(s)
	if err != nil {
		return 0, false
	}
	return n, true
}

func isASCIIDigits(s string) bool {
	if s == "" {
		return false
	}
	for i := 0; i < len(s); i++ {
		if s[i] < '0' || s[i] > '9' {
			return false
		}
	}
	return true
}

func daysInMonth(year int, month int) int {
	switch month {
	case 1, 3, 5, 7, 8, 10, 12:
		return 31
	case 4, 6, 9, 11:
		return 30
	case 2:
		if isLeapYear(year) {
			return 29
		}
		return 28
	default:
		return 0
	}
}

func isLeapYear(year int) bool {
	return year%4 == 0 && (year%100 != 0 || year%400 == 0)
}

// ═══════════════════════════════════════════
// Secret Redaction
// ═══════════════════════════════════════════

// redactedMarker is the scalar every redacted span, value, and subtree is
// replaced with. Also the signal plain rendering reads to tell a hidden field
// from a live one.
const redactedMarker = "***"

type redactionContext struct {
	secretNames map[string]struct{}
	urlNames    map[string]struct{}
	revealNames map[string]struct{}
}

func newRedactionContext(r Redactor) redactionContext {
	names := make(map[string]struct{}, len(r.SecretNames))
	for _, name := range r.SecretNames {
		names[name] = struct{}{}
	}
	urlNames := make(map[string]struct{}, len(r.URLNames))
	for _, name := range r.URLNames {
		urlNames[name] = struct{}{}
	}
	revealNames := make(map[string]struct{}, len(r.RevealNames))
	for _, name := range r.RevealNames {
		revealNames[name] = struct{}{}
	}
	return redactionContext{secretNames: names, urlNames: urlNames, revealNames: revealNames}
}

func (c redactionContext) reveals(key string) bool {
	_, ok := c.revealNames[key]
	return ok
}

func (c redactionContext) isURLKey(key string) bool {
	if keyHasURLSuffix(key) {
		return true
	}
	if len(c.urlNames) == 0 {
		return false
	}
	_, ok := c.urlNames[key]
	return ok
}

func (c redactionContext) isSecretKey(key string) bool {
	if keyHasSecretSuffix(key) {
		return true
	}
	if len(c.secretNames) == 0 {
		return false
	}
	_, ok := c.secretNames[key]
	return ok
}

func keyHasSecretSuffix(key string) bool {
	return strings.HasSuffix(key, "_secret") || strings.HasSuffix(key, "_SECRET")
}

func keyHasURLSuffix(key string) bool {
	return strings.HasSuffix(key, "_url") || strings.HasSuffix(key, "_URL")
}

// redactSecretsWithContext walks value applying default-policy redaction and
// returns the (possibly replaced) value. Containers are mutated in place. A
// _secret field becomes "***"; a _url field has its URL secrets scrubbed in
// place. No other string is scanned.
const maxDepth = 256
const maxDepthMarker = "<afdata:max-depth>"

func redactSecretsWithContext(value any, context redactionContext) any {
	return redactSecretsWithContextDepth(value, context, 0)
}

func redactSecretsWithContextDepth(value any, context redactionContext, depth int) any {
	if depth >= maxDepth {
		return maxDepthMarker
	}
	switch v := value.(type) {
	case map[string]any:
		for k := range v {
			switch {
			case context.isSecretKey(k) && !context.reveals(k):
				// A null secret is an absent secret. Masking it would
				// manufacture the appearance of a configured credential —
				// readers cannot tell "***"-because-set from
				// "***"-because-null. Redaction hides a value that exists;
				// it does not invent one.
				if v[k] != nil {
					v[k] = redactedMarker
				}
			case context.isURLKey(k):
				v[k] = redactURLValueDepth(v[k], context, depth+1)
			default:
				v[k] = redactSecretsWithContextDepth(v[k], context, depth+1)
			}
		}
		return v
	case []any:
		for i, item := range v {
			v[i] = redactSecretsWithContextDepth(item, context, depth+1)
		}
		return v
	default:
		return value
	}
}

func redactURLValueDepth(value any, context redactionContext, depth int) any {
	if depth >= maxDepth {
		return maxDepthMarker
	}
	switch v := value.(type) {
	case string:
		return redactURLFieldValue(v, context)
	case []any:
		for i, item := range v {
			v[i] = redactURLValueDepth(item, context, depth+1)
		}
		return v
	case map[string]any:
		for key, item := range v {
			if context.isSecretKey(key) && !context.reveals(key) {
				if item != nil {
					v[key] = redactedMarker
				}
			} else {
				v[key] = redactURLValueDepth(item, context, depth+1)
			}
		}
		return v
	default:
		return value
	}
}

func applyRedactionPolicyWithContext(value any, redactionPolicy RedactionPolicy, context redactionContext) any {
	switch redactionPolicy {
	case RedactionTraceOnly:
		if obj, ok := value.(map[string]any); ok {
			if trace, exists := obj["trace"]; exists {
				if context.isSecretKey("trace") && !context.reveals("trace") {
					if trace != nil {
						obj["trace"] = redactedMarker
					}
				} else {
					obj["trace"] = redactSecretsWithContext(trace, context)
				}
			}
		}
		return value
	case RedactionOff:
		// Explicitly disabled.
		return value
	default:
		// Zero value "" or RedactionAll falls back to full redaction.
		return redactSecretsWithContext(value, context)
	}
}

// ═══════════════════════════════════════════
// URL Secret Redaction
// ═══════════════════════════════════════════

func redactURLFieldValue(s string, context redactionContext) string {
	s = strings.TrimFunc(s, isSpanTerminatorWhitespace)
	if strings.IndexFunc(s, isSpanTerminatorWhitespace) >= 0 {
		return redactedMarker
	}
	if redacted, ok := redactURLInStr(s, context); ok {
		return redacted
	}
	if strings.Contains(s, "@") || strings.Contains(s, "://") {
		return redactedMarker
	}
	return redactReferenceTail(s, context, 0)
}

// redactURLInStr redacts secret components of a single URL string, returning
// (redacted, true) when s is a processable URL, or ("", false) when it is not
// (so callers keep the original). Only secret spans change; all other bytes are
// preserved.
func redactURLInStr(s string, context redactionContext) (string, bool) {
	return redactURLInStrDepth(s, context, 0)
}

func redactURLInStrDepth(s string, context redactionContext, depth int) (string, bool) {
	// Precondition (spec): a single, whitespace-free, scheme-prefixed URL.
	// The gate is scheme + no-whitespace only — NOT "parses via net/url". Span
	// location below is purely byte-wise (we never re-serialize the URL), so a
	// url.Parse gate would only diverge across languages — net/url accepts
	// inputs (ports > 65535, empty host) that other languages' URL libraries
	// reject, and rejecting here would silently leak secrets in those values.
	if !strings.Contains(s, "://") || !isSingleURL(s) {
		return "", false
	}
	// Bound recursive redirect inspection, failing closed before stack growth.
	if depth >= 16 {
		return redactedMarker, true
	}
	schemeSep := strings.Index(s, "://")
	if schemeSep < 0 {
		return "", false
	}
	scheme := s[:schemeSep]
	rest := s[schemeSep+3:]

	// Authority runs from after "://" to the first '/', '?', or '#'.
	authEnd := strings.IndexAny(rest, "/?#")
	if authEnd < 0 {
		authEnd = len(rest)
	}
	// An unencoded '?' or '#' inside a password ends that authority early and
	// leaves the rest of the password in the query or fragment. When a ':'
	// precedes that early end and an '@' follows it before the first '/', the
	// userinfo runs to that '@' — how libpq reads such a connection string.
	firstSlash := strings.Index(rest, "/")
	if firstSlash < 0 {
		firstSlash = len(rest)
	}
	if strings.Contains(rest[:authEnd], ":") {
		if at := strings.LastIndex(rest[:firstSlash], "@"); at > authEnd {
			if end := strings.IndexAny(rest[at:], "/?#"); end >= 0 {
				authEnd = at + end
			} else {
				authEnd = len(rest)
			}
		}
	}
	authority := rest[:authEnd]
	remainder := rest[authEnd:]

	// An unencoded '/' inside a password ends the authority at a "port" that
	// is not a number, with the '@' somewhere after it. Where the password
	// ends cannot be known, so the whole value is replaced.
	if !strings.Contains(authority, "@") && hasNonNumericPort(authority) && strings.Contains(remainder, "@") {
		return redactedMarker, true
	}

	newAuthority := redactUserinfoPassword(authority)

	return scheme + "://" + newAuthority + redactReferenceTail(remainder, context, depth), true
}

// redactReferenceTail redacts secret-named parameters of a
// path[?query][#fragment] tail. The tail of an absolute URL and a whole
// relative reference (/cb?code_secret=x, ?code_secret=x) share this one rule: a
// relative _url value must not carry a secret that the same value spelled with
// a scheme and host would have lost.
func redactReferenceTail(remainder string, context redactionContext, depth int) string {
	// remainder is path[?query][#fragment]; '#' ends the query, so split the
	// fragment off first and the query out of what is left.
	beforeFragment, fragment, hasFragment := strings.Cut(remainder, "#")
	newBeforeFragment := beforeFragment
	if path, query, found := strings.Cut(beforeFragment, "?"); found {
		newBeforeFragment = path + "?" + redactQuery(query, context, depth)
	}
	// A fragment gets the same treatment as the query: k=v&k=v after the '#' is
	// exactly how an OAuth implicit-flow response hands back a token, so a
	// secret-named fragment parameter must not survive where the identically
	// named query parameter would not. A fragment that is not in that shape has
	// no '=' in its segments and passes through byte-for-byte.
	// A hash route (`#/cb?k=v`) carries its parameters after its first '?',
	// while a form reader keeps that '?' inside a value; redact both readings:
	// the fragment as parameters first, so a secret value absorbs its '?',
	// then whatever follows the first '?' that survives.
	newFragment := ""
	if hasFragment {
		params := redactQuery(fragment, context, depth)
		if route, query, found := strings.Cut(params, "?"); found {
			newFragment = "#" + route + "?" + redactQuery(query, context, depth)
		} else {
			newFragment = "#" + params
		}
	}

	return newBeforeFragment + newFragment
}

func redactURLsInTextWithContext(text string, context redactionContext) string {
	var output strings.Builder
	output.Grow(len(text))
	copiedThrough := 0
	searchFrom := 0
	found := false
	for {
		start, end, ok := nextSchemeURLSpan(text, searchFrom)
		if !ok {
			break
		}
		found = true
		output.WriteString(text[copiedThrough:start])
		rawURL := text[start:end]
		if redacted, processable := redactURLInStr(rawURL, context); processable {
			output.WriteString(redacted)
		} else {
			output.WriteString(rawURL)
		}
		copiedThrough = end
		searchFrom = end
	}
	if !found {
		return text
	}
	output.WriteString(text[copiedThrough:])
	return output.String()
}

func nextSchemeURLSpan(text string, startAt int) (int, int, bool) {
	for start := startAt; start < len(text); start++ {
		// Only consider the head of a maximal scheme-byte run: a scheme cannot
		// begin mid-run, so a position whose predecessor is a scheme byte was
		// already covered by the run that contains it.
		if start > 0 && isSchemeByte(text[start-1]) {
			continue
		}
		schemeEnd := start
		for schemeEnd < len(text) && isSchemeByte(text[schemeEnd]) {
			schemeEnd++
		}
		// A scheme must start with a letter, but the run need not: prose like
		// "2https://h/?token_secret=x" glues a digit onto the URL. Retry from the
		// first letter *inside* the run instead of abandoning the span — giving
		// up there fails open and leaks the whole query.
		schemeStart := -1
		for i := start; i < schemeEnd; i++ {
			if isASCIIAlpha(text[i]) {
				schemeStart = i
				break
			}
		}
		if schemeStart < 0 || !strings.HasPrefix(text[schemeEnd:], "://") {
			continue
		}
		end := schemeEnd + 3
		for end < len(text) {
			character, size := utf8.DecodeRuneInString(text[end:])
			if isSpanTerminatorWhitespace(character) || isTextURLDelimiter(character) {
				break
			}
			end += size
		}
		for end > schemeEnd+3 {
			character, size := utf8.DecodeLastRuneInString(text[:end])
			if !isTrailingTextURLPunctuation(character) {
				break
			}
			end -= size
		}
		if end > schemeEnd+3 {
			return schemeStart, end, true
		}
	}
	return 0, 0, false
}

func isSchemeByte(value byte) bool {
	return isASCIIAlphanumeric(value) || value == '+' || value == '-' || value == '.'
}

// isSpanTerminatorWhitespace reports whether a rune ends a URL span in prose:
// the Unicode White_Space property, written out here instead of delegated to
// unicode.IsSpace.
//
// The four AFDATA implementations must cut the span at the same byte, and each
// language's native predicate covers a different set — JS \s counts U+FEFF but
// not U+0085, Python's str.isspace() counts U+001C–U+001F, Go and Rust count
// neither. Divergence is a defect in both directions: ending a span early leaves
// the rest of the query readable, and ending it late pulls the following prose
// into the URL, where redacting the parameter it lands in deletes it. So the set
// is enumerated, and it is generous — a redaction helper exists to keep a log
// line readable, so anything a human reads as a space must end the URL.
//
// Two exclusions are deliberate, not oversights:
//   - U+FEFF (zero-width no-break space) is not White_Space. Treating it as one
//     would cut a URL carrying it short and leave the secret after it in the
//     clear — the exact leak JS \s used to cause here.
//   - U+001C–U+001F (the file/group/record/unit separators) are not White_Space
//     either; only Python's str.isspace() counted them.
//
// This is a different question from isSingleURL, which asks whether a whole
// string is one URL and stays ASCII-only. A span this scanner produces contains
// no whitespace at all, so it satisfies that stricter gate either way.
func isSpanTerminatorWhitespace(character rune) bool {
	switch character {
	// TAB, LF, VT, FF, CR, SPACE
	case '\u0009', '\u000a', '\u000b', '\u000c', '\u000d', '\u0020',
		// NEL, NBSP, OGHAM SPACE MARK
		'\u0085', '\u00a0', '\u1680',
		// LINE SEPARATOR, PARAGRAPH SEPARATOR, NARROW NO-BREAK SPACE,
		// MEDIUM MATHEMATICAL SPACE, IDEOGRAPHIC SPACE
		'\u2028', '\u2029', '\u202f', '\u205f', '\u3000':
		return true
	}
	// EN QUAD .. HAIR SPACE
	return character >= '\u2000' && character <= '\u200a'
}

func isTextURLDelimiter(character rune) bool {
	return strings.ContainsRune("\"'<>`，。；！？）》】」』", character)
}

func isTrailingTextURLPunctuation(character rune) bool {
	return strings.ContainsRune(".,;!)]}，。；！）》】", character)
}

// redactUserinfoPassword replaces the userinfo password (user:pass@) with "***",
// preserving the username. Authority without '@', or userinfo without ':', is
// unchanged.
func redactUserinfoPassword(authority string) string {
	at := strings.LastIndex(authority, "@")
	if at < 0 {
		return authority
	}
	userinfo := authority[:at]
	colon := strings.Index(userinfo, ":")
	if colon < 0 {
		return authority
	}
	return authority[:colon] + ":" + redactedMarker + authority[at:]
}

// hasNonNumericPort reports whether the authority's text after its last ':'
// is not a port number. A bracketed IPv6 literal without a port ends in ']'
// and has none.
func hasNonNumericPort(authority string) bool {
	colon := strings.LastIndex(authority, ":")
	if colon < 0 || strings.HasSuffix(authority, "]") {
		return false
	}
	for _, b := range []byte(authority[colon+1:]) {
		if b < '0' || b > '9' {
			return true
		}
	}
	return false
}

// redactQuery redacts the values of secret-named query parameters, preserving
// raw bytes of every other segment (keys, benign values, encoding, ordering,
// separators).
func redactQuery(query string, context redactionContext, depth int) string {
	segments := strings.Split(query, "&")
	for i, segment := range segments {
		eq := strings.Index(segment, "=")
		if eq < 0 {
			continue
		}
		rawKey := segment[:eq]
		// Form-decode the name (`+` → space, percent-decode) for the check.
		name := formDecodeName(segment)
		if context.isSecretKey(name) {
			segments[i] = rawKey + "=" + redactedMarker
			continue
		}
		// A redirect target carries its own parameters: redact a nested URL
		// in place, or the whole value when it arrived encoded.
		rawValue := segment[eq+1:]
		value := formDecodeValue(rawValue)
		redacted, ok := redactURLInStrDepth(value, context, depth+1)
		if !ok && strings.ContainsAny(value, "?#") && !strings.Contains(value, "@") &&
			!strings.Contains(value, "://") && strings.IndexFunc(value, isSpanTerminatorWhitespace) < 0 {
			ok = true
			redacted = redactedMarker
			if depth+1 < 16 {
				redacted = redactReferenceTail(value, context, depth+1)
			}
		}
		if ok && redacted != value {
			if value == rawValue {
				segments[i] = rawKey + "=" + redacted
			} else {
				segments[i] = rawKey + "=" + redactedMarker
			}
		}
	}
	return strings.Join(segments, "&")
}

// formDecodeValue decodes valid escapes even alongside malformed ones, as
// application/x-www-form-urlencoded requires. Invalid escapes remain literal.
func formDecodeValue(rawValue string) string {
	var decoded strings.Builder
	for i := 0; i < len(rawValue); i++ {
		switch rawValue[i] {
		case '+':
			decoded.WriteByte(' ')
		case '%':
			if i+2 < len(rawValue) {
				if value, err := strconv.ParseUint(rawValue[i+1:i+3], 16, 8); err == nil {
					decoded.WriteByte(byte(value))
					i += 2
					continue
				}
			}
			decoded.WriteByte('%')
		default:
			decoded.WriteByte(rawValue[i])
		}
	}
	value := decoded.String()
	if utf8.ValidString(value) {
		return value
	}
	// Replace each malformed UTF-8 subsequence, consuming an incomplete valid
	// prefix as one replacement, consistently with the other implementations.
	var repaired strings.Builder
	for len(value) > 0 {
		character, size := utf8.DecodeRuneInString(value)
		if character == utf8.RuneError && size == 1 {
			for size < len(value) && !utf8.FullRuneInString(value[:size]) {
				size++
			}
			if size > 1 && utf8.FullRuneInString(value[:size]) {
				size--
			}
		}
		repaired.WriteRune(character)
		value = value[size:]
	}
	return repaired.String()
}

// formDecodeName form-decodes the parameter name (the bytes before the first
// '='), matching application/x-www-form-urlencoded: '+' → space then
// percent-decode, preserving malformed escapes and repairing invalid UTF-8.
func formDecodeName(segment string) string {
	eq := strings.Index(segment, "=")
	rawKey := segment
	if eq >= 0 {
		rawKey = segment[:eq]
	}
	return formDecodeValue(rawKey)
}

// isSingleURL reports whether s begins with a URL scheme
// (ALPHA *(ALPHA / DIGIT / "+" / "-" / ".") "://") and contains no ASCII
// whitespace — i.e. a single bare URL, not a URL embedded in prose.
func isSingleURL(s string) bool {
	for i := 0; i < len(s); i++ {
		if isASCIIWhitespace(s[i]) {
			return false
		}
	}
	if len(s) == 0 || !isASCIIAlpha(s[0]) {
		return false
	}
	i := 1
	for i < len(s) {
		c := s[i]
		if isASCIIAlphanumeric(c) || c == '+' || c == '-' || c == '.' {
			i++
		} else {
			break
		}
	}
	return strings.HasPrefix(s[i:], "://")
}

func isASCIIWhitespace(b byte) bool {
	switch b {
	case '\t', '\n', '\v', '\f', '\r', ' ':
		return true
	}
	return false
}

func isASCIIAlpha(b byte) bool {
	return (b >= 'a' && b <= 'z') || (b >= 'A' && b <= 'Z')
}

func isASCIIAlphanumeric(b byte) bool {
	return isASCIIAlpha(b) || (b >= '0' && b <= '9')
}

// ═══════════════════════════════════════════
// Suffix Processing
// ═══════════════════════════════════════════

// stripSuffixCI strips a suffix matching exact lowercase or exact uppercase only.
func stripSuffixCI(key, suffixLower string) (string, bool) {
	if strings.HasSuffix(key, suffixLower) {
		return key[:len(key)-len(suffixLower)], true
	}
	suffixUpper := strings.ToUpper(suffixLower)
	if strings.HasSuffix(key, suffixUpper) {
		return key[:len(key)-len(suffixUpper)], true
	}
	return "", false
}

// tryStripGenericCents extracts currency code from _{code}_cents / _{CODE}_CENTS.
func tryStripGenericCents(key string) (stripped, code string, ok bool) {
	code = extractCurrencyCode(key)
	if code == "" {
		return "", "", false
	}
	suffixLen := len(code) + len("_cents") + 1 // _{code}_cents
	stripped = key[:len(key)-suffixLen]
	if stripped == "" {
		return "", "", false
	}
	return stripped, code, true
}

// tryStripGenericMicro extracts currency code from _{code}_micro / _{CODE}_MICRO.
func tryStripGenericMicro(key string) (stripped, code string, ok bool) {
	code = extractCurrencyCodeMicro(key)
	if code == "" {
		return "", "", false
	}
	suffixLen := len(code) + len("_micro") + 1 // _{code}_micro
	stripped = key[:len(key)-suffixLen]
	if stripped == "" {
		return "", "", false
	}
	return stripped, code, true
}

type processedField struct {
	key         string
	value       any
	formatted   string
	isFormatted bool
}

// tryProcessField tries suffix-driven processing.
// Returns (stripped_key, formatted_value, true) or ("", "", false).
func tryProcessField(key string, value any) (string, string, bool) {
	// Group 1: compound timestamp suffixes
	if stripped, ok := stripSuffixCI(key, "_epoch_ms"); ok {
		if n, ok := asInt64(value); ok {
			if formatted, ok := formatRFC3339Ms(n); ok {
				return stripped, formatted, true
			}
		}
		return "", "", false
	}
	if stripped, ok := stripSuffixCI(key, "_epoch_s"); ok {
		if n, ok := asInt64(value); ok {
			if n > math.MaxInt64/1000 || n < math.MinInt64/1000 {
				return "", "", false // *1000 would overflow; fall through to raw
			}
			if formatted, ok := formatRFC3339Ms(n * 1000); ok {
				return stripped, formatted, true
			}
		}
		return "", "", false
	}
	if stripped, ok := stripSuffixCI(key, "_epoch_ns"); ok {
		if ms, ok := epochNsToMs(value); ok {
			if formatted, ok := formatRFC3339Ms(ms); ok {
				return stripped, formatted, true
			}
		}
		return "", "", false
	}

	// Group 2: compound currency suffixes
	if stripped, ok := stripSuffixCI(key, "_usd_cents"); ok {
		if n, ok := asInt64(value); ok {
			sign, magnitude := signedMagnitude(n)
			return stripped, fmt.Sprintf("%s$%d.%02d", sign, magnitude/100, magnitude%100), true
		}
		return "", "", false
	}
	if stripped, ok := stripSuffixCI(key, "_eur_cents"); ok {
		if n, ok := asInt64(value); ok {
			sign, magnitude := signedMagnitude(n)
			return stripped, fmt.Sprintf("%s\u20ac%d.%02d", sign, magnitude/100, magnitude%100), true
		}
		return "", "", false
	}
	if stripped, code, ok := tryStripGenericCents(key); ok {
		if n, ok := asInt64(value); ok {
			sign, magnitude := signedMagnitude(n)
			return stripped, fmt.Sprintf("%s%d.%02d %s", sign, magnitude/100, magnitude%100, strings.ToUpper(code)), true
		}
		return "", "", false
	}
	if stripped, code, ok := tryStripGenericMicro(key); ok {
		if n, ok := asInt64(value); ok {
			sign, magnitude := signedMagnitude(n)
			return stripped, fmt.Sprintf("%s%d.%06d %s", sign, magnitude/1_000_000, magnitude%1_000_000, strings.ToUpper(code)), true
		}
		return "", "", false
	}

	// Group 3: multi-char suffixes
	if stripped, ok := stripSuffixCI(key, "_rfc3339"); ok {
		if s, ok := value.(string); ok {
			return stripped, s, true
		}
		return "", "", false
	}
	if stripped, ok := stripSuffixCI(key, "_minutes"); ok {
		if isNumeric(value) {
			return stripped, plainScalar(value) + " minutes", true
		}
		return "", "", false
	}
	if stripped, ok := stripSuffixCI(key, "_hours"); ok {
		if isNumeric(value) {
			return stripped, plainScalar(value) + " hours", true
		}
		return "", "", false
	}
	if stripped, ok := stripSuffixCI(key, "_days"); ok {
		if isNumeric(value) {
			return stripped, plainScalar(value) + " days", true
		}
		return "", "", false
	}

	// Group 4: single-unit suffixes
	if stripped, ok := stripSuffixCI(key, "_msats"); ok {
		if text, ok := decimalIntText(value); ok {
			return stripped, text + "msats", true
		}
		return "", "", false
	}
	if stripped, ok := stripSuffixCI(key, "_sats"); ok {
		if text, ok := decimalIntText(value); ok {
			return stripped, text + "sats", true
		}
		return "", "", false
	}
	if stripped, ok := stripSuffixCI(key, "_bytes"); ok {
		if n, ok := asUint64(value); ok {
			return stripped, formatBytesHuman(n), true
		}
		return "", "", false
	}
	if stripped, ok := stripSuffixCI(key, "_percent"); ok {
		if isNumeric(value) {
			return stripped, plainScalar(value) + "%", true
		}
		return "", "", false
	}
	// Group 5: short suffixes (last to avoid false positives)
	if stripped, ok := stripSuffixCI(key, "_jpy"); ok {
		if n, ok := asInt64(value); ok {
			sign, magnitude := signedMagnitude(n)
			return stripped, fmt.Sprintf("%s\u00a5%s", sign, formatWithCommas(magnitude)), true
		}
		return "", "", false
	}
	if stripped, ok := stripSuffixCI(key, "_ns"); ok {
		if isNumeric(value) {
			return stripped, plainScalar(value) + "ns", true
		}
		return "", "", false
	}
	if stripped, ok := stripSuffixCI(key, "_us"); ok {
		if isNumeric(value) {
			return stripped, plainScalar(value) + "\u03bcs", true
		}
		return "", "", false
	}
	if stripped, ok := stripSuffixCI(key, "_ms"); ok {
		if formatted, ok := formatMsValue(value); ok {
			return stripped, formatted, true
		}
		return "", "", false
	}
	if stripped, ok := stripSuffixCI(key, "_s"); ok {
		if isNumeric(value) {
			return stripped, plainScalar(value) + "s", true
		}
		return "", "", false
	}

	return "", "", false
}

// isRedacted reports whether a field already carries the redaction marker, i.e.
// redaction ran over it and hid the value.
func isRedacted(value any) bool {
	s, ok := value.(string)
	return ok && s == redactedMarker
}

// processObjectFields processes fields: strip keys, format values, detect collisions.
func processObjectFields(m map[string]any) []processedField {
	type entry struct {
		stripped    string
		original    string
		value       any
		formatted   string
		isFormatted bool
	}

	entries := make([]entry, 0, len(m))
	for k, v := range m {
		if stripped, ok := stripSuffixCI(k, "_secret"); ok {
			// Dropping _secret is the readable half of an actual redaction: the
			// marker has done its job once the value reads "***". When the value
			// was *not* redacted — policy Off, or a field outside trace under
			// TraceOnly — the suffix is the only thing telling a downstream
			// reader that api_key_secret=sk-live-xxx is a credential, so it stays.
			displayKey := k
			if isRedacted(v) {
				displayKey = stripped
			}
			entries = append(entries, entry{displayKey, k, v, "", false})
			continue
		}
		if stripped, formatted, ok := tryProcessField(k, v); ok {
			entries = append(entries, entry{stripped, k, v, formatted, true})
		} else {
			entries = append(entries, entry{k, k, v, "", false})
		}
	}

	// Detect collisions
	counts := make(map[string]int)
	for _, e := range entries {
		counts[e.stripped]++
	}

	// Resolve collisions: revert both key and formatted value
	result := make([]processedField, len(entries))
	for i, e := range entries {
		displayKey := e.stripped
		isFormatted := e.isFormatted
		formatted := e.formatted
		if counts[e.stripped] > 1 && e.original != e.stripped {
			displayKey = e.original
			isFormatted = false
			formatted = ""
		}
		result[i] = processedField{displayKey, e.value, formatted, isFormatted}
	}

	// Sort by display key (JCS order)
	sort.Slice(result, func(i, j int) bool {
		return jcsLess(result[i].key, result[j].key)
	})
	return result
}

// ═══════════════════════════════════════════
// Formatting Helpers
// ═══════════════════════════════════════════

// formatMsAsSeconds formats ms as seconds: 3 decimal places, trim trailing zeros, min 1 decimal.
func formatMsAsSeconds(ms float64) string {
	formatted := fmt.Sprintf("%.3f", ms/1000)
	trimmed := strings.TrimRight(formatted, "0")
	if strings.HasSuffix(trimmed, ".") {
		return trimmed + "0s"
	}
	return trimmed + "s"
}

// formatMsValue formats _ms value: < 1000 → {n}ms, ≥ 1000 → seconds.
func formatMsValue(value any) (string, bool) {
	n, ok := asFloat64(value)
	if !ok {
		return "", false
	}
	if math.Abs(n) >= 1000 {
		return formatMsAsSeconds(n), true
	}
	return plainScalar(value) + "ms", true
}

const minRFC3339Ms int64 = -62135596800000
const maxRFC3339Ms int64 = 253402300799999

func formatRFC3339Ms(ms int64) (string, bool) {
	if ms < minRFC3339Ms || ms > maxRFC3339Ms {
		return "", false
	}
	sec := ms / 1000
	rem := ms % 1000
	if rem < 0 {
		sec--
		rem += 1000
	}
	nsec := rem * 1_000_000
	t := time.Unix(sec, nsec).UTC()
	return t.Format("2006-01-02T15:04:05.000Z"), true
}

func formatBytesHuman(bytes uint64) string {
	const KiB = 1024.0
	const MiB = KiB * 1024
	const GiB = MiB * 1024
	const TiB = GiB * 1024

	b := float64(bytes)
	switch {
	case b >= TiB:
		return fmt.Sprintf("%.1fTiB", b/TiB)
	case b >= GiB:
		return fmt.Sprintf("%.1fGiB", b/GiB)
	case b >= MiB:
		return fmt.Sprintf("%.1fMiB", b/MiB)
	case b >= KiB:
		return fmt.Sprintf("%.1fKiB", b/KiB)
	default:
		return fmt.Sprintf("%dB", bytes)
	}
}

func formatWithCommas(n uint64) string {
	s := fmt.Sprintf("%d", n)
	if len(s) <= 3 {
		return s
	}
	var result strings.Builder
	for i, c := range s {
		if i > 0 && (len(s)-i)%3 == 0 {
			result.WriteByte(',')
		}
		result.WriteRune(c)
	}
	return result.String()
}

// extractCurrencyCode extracts code from _{code}_cents / _{CODE}_CENTS suffix.
func extractCurrencyCode(key string) string {
	var withoutCents string
	if strings.HasSuffix(key, "_cents") {
		withoutCents = key[:len(key)-6]
	} else if strings.HasSuffix(key, "_CENTS") {
		withoutCents = key[:len(key)-6]
	} else {
		return ""
	}
	return extractCurrencyCodeFromStem(withoutCents)
}

// extractCurrencyCodeMicro extracts code from _{code}_micro / _{CODE}_MICRO suffix.
func extractCurrencyCodeMicro(key string) string {
	var withoutMicro string
	if strings.HasSuffix(key, "_micro") {
		withoutMicro = key[:len(key)-6]
	} else if strings.HasSuffix(key, "_MICRO") {
		withoutMicro = key[:len(key)-6]
	} else {
		return ""
	}
	return extractCurrencyCodeFromStem(withoutMicro)
}

func extractCurrencyCodeFromStem(stem string) string {
	idx := strings.LastIndex(stem, "_")
	if idx < 0 {
		return ""
	}
	code := stem[idx+1:]
	if code == "" || len(code) < 3 || len(code) > 4 {
		return ""
	}
	for i := 0; i < len(code); i++ {
		c := code[i]
		if !((c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z')) {
			return ""
		}
	}
	return code
}

// ═══════════════════════════════════════════
// YAML Rendering (structure-preserving)
// ═══════════════════════════════════════════

func renderYamlRaw(value any, indent int, lines *[]string) {
	prefix := strings.Repeat("  ", indent)
	switch v := value.(type) {
	case map[string]any:
		for _, key := range sortedObjectKeys(v) {
			renderYamlFieldRaw(prefix, key, v[key], indent, lines)
		}
	case []any:
		renderYamlArrayRaw(v, indent, lines)
	default:
		*lines = append(*lines, fmt.Sprintf("%s%s", prefix, yamlScalar(value)))
	}
}

func renderYamlFieldRaw(prefix, key string, value any, indent int, lines *[]string) {
	switch v := value.(type) {
	case map[string]any:
		if len(v) > 0 {
			*lines = append(*lines, fmt.Sprintf("%s%s:", prefix, yamlKey(key)))
			renderYamlRaw(v, indent+1, lines)
		} else {
			*lines = append(*lines, fmt.Sprintf("%s%s: {}", prefix, yamlKey(key)))
		}
	case []any:
		if len(v) == 0 {
			*lines = append(*lines, fmt.Sprintf("%s%s: []", prefix, yamlKey(key)))
		} else {
			*lines = append(*lines, fmt.Sprintf("%s%s:", prefix, yamlKey(key)))
			renderYamlArrayRaw(v, indent+1, lines)
		}
	default:
		*lines = append(*lines, fmt.Sprintf("%s%s: %s", prefix, yamlKey(key), yamlScalar(value)))
	}
}

func renderYamlArrayRaw(arr []any, indent int, lines *[]string) {
	prefix := strings.Repeat("  ", indent)
	for _, item := range arr {
		switch v := item.(type) {
		case map[string]any:
			if len(v) > 0 {
				*lines = append(*lines, fmt.Sprintf("%s-", prefix))
				renderYamlRaw(v, indent+1, lines)
			} else {
				*lines = append(*lines, fmt.Sprintf("%s- {}", prefix))
			}
		case []any:
			if len(v) > 0 {
				*lines = append(*lines, fmt.Sprintf("%s-", prefix))
				renderYamlArrayRaw(v, indent+1, lines)
			} else {
				*lines = append(*lines, fmt.Sprintf("%s- []", prefix))
			}
		default:
			*lines = append(*lines, fmt.Sprintf("%s- %s", prefix, yamlScalar(item)))
		}
	}
}

func escapeYamlStr(s string) string {
	var escaped strings.Builder
	for _, character := range s {
		switch character {
		case '\\':
			escaped.WriteString(`\\`)
		case '"':
			escaped.WriteString(`\"`)
		case '\n':
			escaped.WriteString(`\n`)
		case '\r':
			escaped.WriteString(`\r`)
		case '\t':
			escaped.WriteString(`\t`)
		case '\b':
			escaped.WriteString(`\b`)
		case '\f':
			escaped.WriteString(`\f`)
		case '\v':
			escaped.WriteString(`\v`)
		case '\x00':
			escaped.WriteString(`\0`)
		default:
			if character <= '\x1f' || character >= '\x7f' && character <= '\x9f' ||
				character == '\u2028' || character == '\u2029' || character == '\ufffe' || character == '\uffff' {
				fmt.Fprintf(&escaped, `\u%04x`, character)
			} else {
				escaped.WriteRune(character)
			}
		}
	}
	return escaped.String()
}

func yamlKey(key string) string {
	if isSafeKey(key) && !isAmbiguousYamlKey(key) {
		return key
	}
	return `"` + escapeYamlStr(key) + `"`
}

var decimalYamlKey = regexp.MustCompile(`^[-+]?(?:[0-9]+\.?[0-9]*|\.[0-9]+)(?:[eE][-+]?[0-9]+)?$`)

func isAmbiguousYamlKey(key string) bool {
	switch strings.ToLower(key) {
	case "true", "false", "null", "~", ".nan", ".inf", "+.inf", "-.inf":
		return true
	}
	unsigned := key
	if strings.HasPrefix(key, "+") || strings.HasPrefix(key, "-") {
		unsigned = key[1:]
	}
	switch strings.ToLower(unsigned) {
	case "inf", "infinity", "nan":
		return true
	}
	return decimalYamlKey.MatchString(key)
}

func quoteLogfmtKey(key string) string {
	if isSafeKey(key) {
		return key
	}
	return quoteLogfmtValue(key)
}

func isSafeKey(key string) bool {
	if key == "" {
		return false
	}
	for i := 0; i < len(key); i++ {
		c := key[i]
		if !((c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || (c >= '0' && c <= '9') || c == '_' || c == '-' || c == '.') {
			return false
		}
	}
	return true
}

func yamlScalar(value any) string {
	switch v := value.(type) {
	case string:
		return fmt.Sprintf(`"%s"`, escapeYamlStr(v))
	case nil:
		return "null"
	case bool:
		if v {
			return "true"
		}
		return "false"
	case int:
		return strconv.Itoa(v)
	case int64:
		return strconv.FormatInt(v, 10)
	case float64:
		return formatFloatCanonical(v)
	case json.Number:
		return formatNumberLiteral(v.String())
	case map[string]any, []any:
		return fmt.Sprintf(`"%s"`, escapeYamlStr(embeddedJSON(value)))
	default:
		return fmt.Sprintf(`"<unsupported:%T>"`, value)
	}
}

// ═══════════════════════════════════════════
// Plain Rendering (logfmt)
// ═══════════════════════════════════════════

func collectPlainPairs(value any, prefix string, pairs *[][2]string) {
	m, ok := value.(map[string]any)
	if !ok {
		return
	}
	for _, pf := range processObjectFields(m) {
		fullKey := pf.key
		if prefix != "" {
			fullKey = prefix + "." + pf.key
		}
		if pf.isFormatted {
			*pairs = append(*pairs, [2]string{fullKey, pf.formatted})
		} else {
			switch v := pf.value.(type) {
			case map[string]any:
				if len(v) == 0 {
					*pairs = append(*pairs, [2]string{fullKey, "{}"})
					continue
				}
				collectPlainPairs(v, fullKey, pairs)
			case []any:
				if len(v) == 0 {
					*pairs = append(*pairs, [2]string{fullKey, "[]"})
					continue
				}
				parts := make([]string, len(v))
				for i, item := range v {
					parts[i] = plainScalar(item)
				}
				*pairs = append(*pairs, [2]string{fullKey, strings.Join(parts, ",")})
			case nil:
				*pairs = append(*pairs, [2]string{fullKey, ""})
			default:
				*pairs = append(*pairs, [2]string{fullKey, plainScalar(pf.value)})
			}
		}
	}
}

func collectPlainPairsRaw(value any, prefix string, pairs *[][2]string) {
	m, ok := value.(map[string]any)
	if !ok {
		return
	}
	for _, key := range sortedObjectKeys(m) {
		fullKey := key
		if prefix != "" {
			fullKey = prefix + "." + key
		}
		switch v := m[key].(type) {
		case map[string]any:
			if len(v) == 0 {
				*pairs = append(*pairs, [2]string{fullKey, "{}"})
				continue
			}
			collectPlainPairsRaw(v, fullKey, pairs)
		case []any:
			if len(v) == 0 {
				*pairs = append(*pairs, [2]string{fullKey, "[]"})
				continue
			}
			parts := make([]string, len(v))
			for i, item := range v {
				parts[i] = plainScalarRaw(item)
			}
			*pairs = append(*pairs, [2]string{fullKey, strings.Join(parts, ",")})
		case nil:
			*pairs = append(*pairs, [2]string{fullKey, ""})
		default:
			*pairs = append(*pairs, [2]string{fullKey, plainScalar(v)})
		}
	}
}

func plainScalar(value any) string {
	switch v := value.(type) {
	case string:
		return v
	case nil:
		return "null"
	case bool:
		if v {
			return "true"
		}
		return "false"
	case int:
		return strconv.Itoa(v)
	case int64:
		return strconv.FormatInt(v, 10)
	case float64:
		return formatFloatCanonical(v)
	case json.Number:
		return formatNumberLiteral(v.String())
	case map[string]any, []any:
		return embeddedJSON(value)
	default:
		return fmt.Sprintf("<unsupported:%T>", value)
	}
}

func plainScalarRaw(value any) string {
	switch value.(type) {
	case map[string]any, []any:
		return embeddedJSON(value)
	}
	return plainScalar(value)
}

func formatFloatCanonical(v float64) string {
	if math.IsInf(v, 0) || math.IsNaN(v) {
		return strconv.FormatFloat(v, 'g', -1, 64)
	}
	return formatNumberLiteral(strconv.FormatFloat(v, 'g', -1, 64))
}

// formatNumberLiteral renders a number's literal canonically for YAML/plain:
// a float literal whose value is an integer below 1e21 in magnitude renders
// as that integer ("3.0" -> "3", "-0.0" -> "-0"); anything else keeps its
// digits, placed by placeDecimalPoint. Native floats (via their shortest
// form) and decoded json.Number literals share it, and it works on the text
// so a digit is never lost to a float64 round trip.
func formatNumberLiteral(literal string) string {
	if integral, ok := integralFloatText(literal); ok {
		return integral
	}
	if placed, ok := placeDecimalPoint(literal); ok {
		return placed
	}
	return normalizeExponent(literal)
}

// placeDecimalPoint spells a non-integral float literal with the notation
// ECMAScript's Number#toString picks: positional when the value lies in
// [1e-6, 1e21), exponent form otherwise. strconv's shortest 'g' form switches
// below 1e-4 and from 1e6, so the choice is made here, on the digits as
// written. It declines integer literals and exponents beyond int64, which
// keep their spelling.
func placeDecimalPoint(literal string) (string, bool) {
	if !strings.ContainsAny(literal, ".eE") {
		return "", false
	}
	sign := ""
	unsigned := literal
	if strings.HasPrefix(literal, "-") {
		sign, unsigned = "-", literal[1:]
	}
	mantissa, exponentText := unsigned, "0"
	if e := strings.IndexAny(unsigned, "eE"); e >= 0 {
		mantissa, exponentText = unsigned[:e], unsigned[e+1:]
	}
	whole, fraction, _ := strings.Cut(mantissa, ".")
	digits := whole + fraction
	significant := strings.TrimLeft(digits, "0")
	if significant == "" {
		return "", false
	}
	exponent, err := strconv.ParseInt(exponentText, 10, 64)
	if err != nil {
		return "", false
	}
	// point: how many significant digits precede the decimal point.
	shift := int64(len(whole) - (len(digits) - len(significant)))
	if (shift > 0 && exponent > math.MaxInt64-shift) || (shift < 0 && exponent < math.MinInt64-shift) {
		return "", false
	}
	point := shift + exponent
	var text string
	switch {
	case point >= 1 && point <= 21:
		split := min(int(point), len(significant))
		integer, rest := significant[:split], significant[split:]
		if rest == "" {
			return "", false
		}
		text = integer + "." + rest
	case point >= -5 && point <= 0:
		text = "0." + strings.Repeat("0", int(-point)) + significant
	default:
		if point == math.MinInt64 {
			return "", false
		}
		scale := point - 1
		marker, magnitude := "+", strconv.FormatUint(uint64(scale), 10)
		if scale < 0 {
			marker, magnitude = "-", strconv.FormatUint(uint64(-(scale+1))+1, 10)
		}
		rest := ""
		if len(significant) > 1 {
			rest = "." + significant[1:]
		}
		text = significant[:1] + rest + "e" + marker + magnitude
	}
	return sign + text, true
}

func integralFloatText(literal string) (string, bool) {
	if !strings.ContainsAny(literal, ".eE") {
		return "", false
	}
	negative := strings.HasPrefix(literal, "-")
	unsigned := strings.TrimPrefix(literal, "-")
	mantissa, exponentText := unsigned, "0"
	if e := strings.IndexAny(unsigned, "eE"); e >= 0 {
		mantissa, exponentText = unsigned[:e], unsigned[e+1:]
	}
	whole, fraction, _ := strings.Cut(mantissa, ".")
	digits := whole + fraction
	if strings.Trim(digits, "0") == "" {
		if negative {
			return "-0", true
		}
		return "0", true
	}
	exponent, err := strconv.Atoi(exponentText)
	if err != nil {
		return "", false
	}
	point := len(whole) + exponent
	split := min(max(point, 0), len(digits))
	if strings.Trim(digits[split:], "0") != "" {
		return "", false
	}
	padding := min(max(point-len(digits), 0), 22)
	integer := strings.TrimLeft(digits[:split]+strings.Repeat("0", padding), "0")
	if len(integer) > 21 {
		return "", false
	}
	if integer == "" {
		integer = "0"
	}
	if negative {
		return "-" + integer, true
	}
	return integer, true
}

func normalizeExponent(s string) string {
	e := strings.IndexAny(s, "eE")
	if e < 0 {
		return s
	}
	mantissa := s[:e]
	exp := s[e+1:]
	// An unsigned exponent is positive; spell it like FormatFloat does (e+23).
	sign := "+"
	if strings.HasPrefix(exp, "+") || strings.HasPrefix(exp, "-") {
		sign = exp[:1]
		exp = exp[1:]
	}
	exp = strings.TrimLeft(exp, "0")
	if exp == "" {
		exp = "0"
	}
	return mantissa + "e" + sign + exp
}

func isPlainControl(r rune) bool {
	return r < 0x20 || r >= 0x7f && r <= 0x9f || r == '\u2028' || r == '\u2029'
}

func quoteLogfmtValue(value string) string {
	if strings.IndexFunc(value, func(r rune) bool {
		return isPlainControl(r) || strings.ContainsRune(" \u00a0=\"\\", r)
	}) < 0 {
		return value
	}
	return "\"" + escapePlainText(value, true) + "\""
}

func escapePlainText(value string, escapeQuotes bool) string {
	var escaped strings.Builder
	escaped.Grow(len(value))
	for _, r := range value {
		switch {
		case escapeQuotes && (r == '"' || r == '\\'):
			escaped.WriteByte('\\')
			escaped.WriteRune(r)
		case isPlainControl(r):
			fmt.Fprintf(&escaped, "\\u{%04x}", r)
		default:
			escaped.WriteRune(r)
		}
	}
	return escaped.String()
}

// embeddedJSON writes a container nested inside a Plain array (or in a YAML
// scalar position) as compact JSON with sorted keys. Its number leaves take
// the canonical number form, the same text the value prints as a scalar, so a
// nested 1.0 reads 1 and a decoded 1e5 reads 100000 in every SDK rather than
// in each runtime's own JSON spelling.
func embeddedJSON(value any) string {
	var out strings.Builder
	writeEmbeddedJSON(value, &out)
	return out.String()
}

func writeEmbeddedJSON(value any, out *strings.Builder) {
	switch v := value.(type) {
	case map[string]any:
		out.WriteByte('{')
		for i, key := range sortedObjectKeys(v) {
			if i > 0 {
				out.WriteByte(',')
			}
			writeJSONString(key, out)
			out.WriteByte(':')
			writeEmbeddedJSON(v[key], out)
		}
		out.WriteByte('}')
	case []any:
		out.WriteByte('[')
		for i, item := range v {
			if i > 0 {
				out.WriteByte(',')
			}
			writeEmbeddedJSON(item, out)
		}
		out.WriteByte(']')
	case string:
		writeJSONString(v, out)
	case nil, bool, int, int64, float64, json.Number:
		out.WriteString(plainScalar(v))
	default:
		b, err := marshalUnescaped(v)
		if err != nil {
			out.WriteString(fmt.Sprintf("%q", fmt.Sprintf("<unsupported:%T>", value)))
			return
		}
		out.Write(b)
	}
}

func writeJSONString(text string, out *strings.Builder) {
	// Marshaling a string cannot fail.
	b, _ := marshalUnescaped(text)
	out.Write(b)
}

// ═══════════════════════════════════════════
// Utilities
// ═══════════════════════════════════════════

func asInt64(value any) (int64, bool) {
	switch v := value.(type) {
	case int:
		return int64(v), true
	case int64:
		return v, true
	case float64:
		// A native float is read through its shortest decimal spelling, the
		// text the canonical number form prints, so 2^60 counts as
		// 1152921504606847000 exactly as a decoded literal of that spelling
		// does in every SDK. Converting the binary value instead would give
		// ...846976 here and not in Rust, which cannot tell the two apart.
		// The text path also refuses anything outside int64 rather than
		// saturating.
		return asInt64(nativeFloatNumber(v))
	case json.Number:
		if n, err := v.Int64(); err == nil {
			return n, true
		}
		// Check exact digits before conversion: float64 could round a fraction
		// into an integer or change the amount by one currency unit.
		if text, ok := integralFloatText(string(v)); ok {
			n, err := strconv.ParseInt(text, 10, 64)
			return n, err == nil
		}
	}
	return 0, false
}

// nativeFloatNumber spells a native float as the decimal literal the
// canonical number form starts from. A non-finite float gets a spelling no
// integer check accepts.
func nativeFloatNumber(v float64) json.Number {
	if math.IsInf(v, 0) || math.IsNaN(v) {
		return json.Number("NaN")
	}
	return json.Number(strconv.FormatFloat(v, 'g', -1, 64))
}

// asUint64 accepts the full unsigned 64-bit range that `_bytes` covers.
func asUint64(value any) (uint64, bool) {
	switch v := value.(type) {
	case uint64:
		return v, true
	case float64:
		// Read through the shortest spelling, as asInt64 does.
		return asUint64(nativeFloatNumber(v))
	case json.Number:
		if n, err := strconv.ParseUint(string(v), 10, 64); err == nil {
			return n, true
		}
		if text, ok := integralFloatText(string(v)); ok {
			if text == "-0" {
				return 0, true
			}
			n, err := strconv.ParseUint(text, 10, 64)
			return n, err == nil
		}
	}
	if n, ok := asInt64(value); ok && n >= 0 {
		return uint64(n), true
	}
	return 0, false
}

func signedMagnitude(value int64) (string, uint64) {
	if value < 0 {
		return "-", uint64(-(value + 1)) + 1
	}
	return "", uint64(value)
}

// decimalIntText returns the exact digits of an integer-valued number or
// decimal integer string, of any magnitude. Bitcoin amounts and _epoch_ns
// only append a unit or divide, so unlike money suffixes they are not bounded
// by int64: an integer literal keeps its digits, and a float counts when its
// value is an integer below 1e21 (the canonical number form's integer range).
// A numeric -0 is zero.
func decimalIntText(value any) (string, bool) {
	var literal string
	switch v := value.(type) {
	case string:
		return v, isDecimalIntegerString(v)
	case int:
		return strconv.Itoa(v), true
	case int64:
		return strconv.FormatInt(v, 10), true
	case uint64:
		return strconv.FormatUint(v, 10), true
	case float64:
		if math.IsInf(v, 0) || math.IsNaN(v) {
			return "", false
		}
		literal = strconv.FormatFloat(v, 'g', -1, 64)
	case json.Number:
		literal = string(v)
	default:
		return "", false
	}
	integer := literal
	if strings.ContainsAny(literal, ".eE") {
		text, ok := integralFloatText(literal)
		if !ok {
			return "", false
		}
		integer = text
	}
	if integer == "-0" {
		integer = "0"
	}
	return integer, true
}

// epochNsToMs floor-divides an integer nanosecond count of any size to
// milliseconds. A count beyond int64 nanoseconds is still a representable
// instant (int64 ns ends in 2262), so the division runs on big integers.
func epochNsToMs(value any) (int64, bool) {
	text, ok := decimalIntText(value)
	if !ok {
		return 0, false
	}
	ns, ok := new(big.Int).SetString(text, 10)
	if !ok {
		return 0, false
	}
	// Euclidean division floors for a positive divisor.
	ms := new(big.Int).Div(ns, big.NewInt(1_000_000))
	if !ms.IsInt64() {
		return 0, false
	}
	return ms.Int64(), true
}

// isNumeric reports whether a value is a number of any kind. Appending a unit
// does no arithmetic, so a decoded literal beyond float64's range qualifies.
func isNumeric(value any) bool {
	switch value.(type) {
	case int, int64, uint64, float64, json.Number:
		return true
	}
	return false
}

func isDecimalIntegerString(s string) bool {
	if strings.HasPrefix(s, "-") {
		s = strings.TrimPrefix(s, "-")
	}
	if s == "" {
		return false
	}
	for _, r := range s {
		if r < '0' || r > '9' {
			return false
		}
	}
	return true
}

func asFloat64(value any) (float64, bool) {
	switch v := value.(type) {
	case int:
		return float64(v), true
	case int64:
		return float64(v), true
	case float64:
		return v, true
	case json.Number:
		if n, err := v.Float64(); err == nil {
			return n, true
		}
	}
	return 0, false
}

// normalize converts a Go value through JSON round-trip to get map[string]any.
func normalize(value any) any {
	switch value.(type) {
	case map[string]any, []any, string, float64, bool, nil, json.Number:
		return value
	}
	b, err := json.Marshal(value)
	if err != nil {
		return value
	}
	// UseNumber so large integers (>2^53) inside structs/uint64 survive the
	// round-trip instead of collapsing to a lossy float64.
	dec := json.NewDecoder(bytes.NewReader(b))
	dec.UseNumber()
	var result any
	if err := dec.Decode(&result); err != nil {
		return value
	}
	return result
}

// sanitizeForJSON converts values into JSON-safe data while preserving map/array structure.
func sanitizeForJSON(value any) any {
	return sanitizeForJSONWithVisited(value, map[visitKey]struct{}{}, 0)
}

type visitKey struct {
	kind reflect.Kind
	ptr  uintptr
}

func sanitizeForJSONWithVisited(value any, visited map[visitKey]struct{}, depth int) any {
	if depth >= maxDepth {
		return maxDepthMarker
	}
	switch v := value.(type) {
	case string:
		return strings.ToValidUTF8(v, "\ufffd")
	case error:
		return strings.ToValidUTF8(v.Error(), "\ufffd")
	case float32:
		if math.IsNaN(float64(v)) || math.IsInf(float64(v), 0) {
			return "<unsupported:number>"
		}
	case float64:
		if math.IsNaN(v) || math.IsInf(v, 0) {
			return "<unsupported:number>"
		}
	case json.Number:
		return v
	case time.Time:
		utc := v.UTC()
		if utc.Year() < 1 || utc.Year() > 9999 {
			return "<unsupported:time.Time>"
		}
		return utc.Format(time.RFC3339Nano)
	case map[string]any:
		rv := reflect.ValueOf(v)
		key := visitKey{kind: rv.Kind(), ptr: rv.Pointer()}
		if key.ptr != 0 {
			if _, seen := visited[key]; seen {
				return "<unsupported:circular>"
			}
			visited[key] = struct{}{}
			defer delete(visited, key)
		}

		out := make(map[string]any, len(v))
		for _, k := range sortedObjectKeys(v) {
			out[strings.ToValidUTF8(k, "\ufffd")] = sanitizeForJSONWithVisited(v[k], visited, depth+1)
		}
		return out
	case []any:
		if len(v) > 0 {
			rv := reflect.ValueOf(v)
			key := visitKey{kind: rv.Kind(), ptr: rv.Pointer()}
			if _, seen := visited[key]; seen {
				return "<unsupported:circular>"
			}
			visited[key] = struct{}{}
			defer delete(visited, key)
		}

		out := make([]any, len(v))
		for i, item := range v {
			out[i] = sanitizeForJSONWithVisited(item, visited, depth+1)
		}
		return out
	}

	if value == nil {
		return nil
	}
	return sanitizeReflect(reflect.ValueOf(value), visited, depth)
}

// jcsLess compares two strings by UTF-16 code unit order per RFC 8785.
func jcsLess(a, b string) bool {
	ua := utf16.Encode([]rune(a))
	ub := utf16.Encode([]rune(b))
	for i := 0; i < len(ua) && i < len(ub); i++ {
		if ua[i] != ub[i] {
			return ua[i] < ub[i]
		}
	}
	return len(ua) < len(ub)
}

func sortedObjectKeys(m map[string]any) []string {
	keys := make([]string, 0, len(m))
	for key := range m {
		keys = append(keys, key)
	}
	sort.Slice(keys, func(i, j int) bool {
		return jcsLess(keys[i], keys[j])
	})
	return keys
}
