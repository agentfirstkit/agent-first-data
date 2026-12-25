// Package afdata implements Agent-First Data (AFDATA) output formatting
// and protocol templates.
//
// It builds, validates and decodes protocol v1 events, redacts values, URLs,
// prose and command lines by field name, renders a value as JSON, YAML or plain
// (Render), checks the string formats that suffixes name, and writes a
// command's events and exit code (CliEmitter).
package afdata

import (
	"bytes"
	"encoding/json"
	"fmt"
	"maps"
	"math"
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

// Event represents an SDK-built protocol v1 event envelope.
type Event struct {
	envelope map[string]any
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
	builder := NewJSONError("cli_error", message).Retryable(false)
	if hint != "" {
		builder.Hint(hint)
	}
	event, err := builder.Build()
	if err == nil {
		return event
	}
	return newEvent("error", map[string]any{
		"code":      "cli_error",
		"message":   "unspecified error",
		"retryable": false,
	}, nil)
}

// newEvent assembles one envelope. An unset or empty trace is left out: it says
// nothing, and its presence would suggest that execution context was recorded.
func newEvent(kind string, payload any, trace map[string]any) Event {
	envelope := map[string]any{"kind": kind, kind: payload}
	if len(trace) > 0 {
		envelope["trace"] = trace
	}
	return Event{envelope: envelope}
}

// eventTrace is the trace every builder carries, and its timestamp.
type eventTrace struct {
	members map[string]any
	epochMs *int64
}

func (t *eventTrace) stamp(epochMs int64) { t.epochMs = &epochMs }

// object returns the trace to send. The timestamp replaces a member of the
// same name, and the caller's map is not modified.
func (t *eventTrace) object() map[string]any {
	if t.epochMs == nil {
		return t.members
	}
	stamped := make(map[string]any, len(t.members)+1)
	maps.Copy(stamped, t.members)
	stamped["timestamp_epoch_ms"] = *t.epochMs
	return stamped
}

// ═════════════════════════════════════════════
// JSON Event Builder
// ═════════════════════════════════════════════

// EventBuilder constructs a result, data, progress or log event from a
// payload of any JSON value and an optional trace. An error event has required
// fields and a builder of its own, ErrorBuilder.
type EventBuilder struct {
	kind    string
	payload any
	trace   eventTrace
}

// NewJSONResult creates a builder for a result event.
func NewJSONResult(result any) *EventBuilder {
	return &EventBuilder{kind: "result", payload: result}
}

// NewJSONData creates a builder for a data event, one part of the output the
// caller asked for, delivered before the terminal event.
//
// An event whose loss would cost the caller something it needs is data; one
// that only says how the work is going is progress (NewJSONProgress). Output
// that fits in one event stays a single result (NewJSONResult).
func NewJSONData(payload any) *EventBuilder {
	return &EventBuilder{kind: "data", payload: payload}
}

// NewJSONProgress creates a builder for a progress event.
func NewJSONProgress(payload any) *EventBuilder {
	return &EventBuilder{kind: "progress", payload: payload}
}

// NewJSONLog creates a builder for a log event.
func NewJSONLog(payload any) *EventBuilder {
	return &EventBuilder{kind: "log", payload: payload}
}

// Trace sets the trace object. A nil or empty map means no trace.
func (b *EventBuilder) Trace(trace map[string]any) *EventBuilder {
	b.trace.members = trace
	return b
}

// TimestampNow records the current time as trace.timestamp_epoch_ms.
func (b *EventBuilder) TimestampNow() *EventBuilder {
	return b.TimestampEpochMs(time.Now().UnixMilli())
}

// TimestampEpochMs records when the event happened as trace.timestamp_epoch_ms,
// in milliseconds since the Unix epoch. It replaces a member of that name given
// to Trace, whichever is called first.
func (b *EventBuilder) TimestampEpochMs(epochMs int64) *EventBuilder {
	b.trace.stamp(epochMs)
	return b
}

// Build constructs the Event. This builder cannot fail.
func (b *EventBuilder) Build() Event {
	return newEvent(b.kind, b.payload, b.trace.object())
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

// ErrorBuilder constructs error events with optional hint, retryable, fields, and trace.
type ErrorBuilder struct {
	code      string
	message   string
	retryable *bool
	hint      string
	fields    map[string]any
	trace     eventTrace
	// violation is the first call that could not be honoured, for Build.
	violation *Violation
}

// NewJSONError creates a builder for an error event.
// code and message must be non-empty strings.
func NewJSONError(code string, message string) *ErrorBuilder {
	return &ErrorBuilder{
		code:    code,
		message: message,
		fields:  make(map[string]any),
	}
}

func (b *ErrorBuilder) refuse(violation *Violation) *ErrorBuilder {
	if b.violation == nil {
		b.violation = violation
	}
	return b
}

// Retryable says whether repeating the same call can succeed. Left unsaid, the
// event does not carry the field.
func (b *ErrorBuilder) Retryable(retryable bool) *ErrorBuilder {
	b.retryable = &retryable
	return b
}

// Hint sets the optional hint string. An empty string leaves it unset.
func (b *ErrorBuilder) Hint(text string) *ErrorBuilder {
	if text != "" {
		b.hint = text
	}
	return b
}

// Field adds a single extension field.
// Reserved field names (code, message, hint, retryable) are recorded as errors,
// returned at Build() time.
func (b *ErrorBuilder) Field(name string, value any) *ErrorBuilder {
	if isReservedErrorField(name) {
		return b.refuse(&Violation{"error_field_reserved", "/error/" + name, "extension field " + quoted(name) + " is reserved"})
	}
	b.fields[name] = value
	return b
}

// Fields merges extension fields from a map, or from a struct serialized via
// its json tags. A nil map adds nothing; a value that does not serialize to an
// object, and a reserved field name, are errors returned at Build() time.
func (b *ErrorBuilder) Fields(value any) *ErrorBuilder {
	if rv := reflect.ValueOf(value); rv.Kind() == reflect.Map && rv.IsNil() {
		return b
	}
	obj, err := marshalToObject(value)
	if err != nil || obj == nil {
		return b.refuse(&Violation{"error_not_object", "/error", "error fields must serialize to a JSON object"})
	}
	for _, name := range sortedObjectKeys(obj) {
		b.Field(name, obj[name])
	}
	return b
}

// Trace sets the trace object. A nil or empty map means no trace.
func (b *ErrorBuilder) Trace(trace map[string]any) *ErrorBuilder {
	b.trace.members = trace
	return b
}

// TimestampNow records the current time as trace.timestamp_epoch_ms.
func (b *ErrorBuilder) TimestampNow() *ErrorBuilder {
	return b.TimestampEpochMs(time.Now().UnixMilli())
}

// TimestampEpochMs records when the event happened as trace.timestamp_epoch_ms,
// in milliseconds since the Unix epoch. It replaces a member of that name given
// to Trace, whichever is called first.
func (b *ErrorBuilder) TimestampEpochMs(epochMs int64) *ErrorBuilder {
	b.trace.stamp(epochMs)
	return b
}

// Build constructs the Event. A non-nil error is a *Violation: the first call
// that could not be honoured, else what ValidateProtocolEvent finds.
func (b *ErrorBuilder) Build() (Event, error) {
	if b.violation != nil {
		return Event{}, b.violation
	}

	errorPayload := make(map[string]any)
	maps.Copy(errorPayload, b.fields)
	errorPayload["code"] = b.code
	errorPayload["message"] = b.message
	if b.retryable != nil {
		errorPayload["retryable"] = *b.retryable
	}
	if b.hint != "" {
		errorPayload["hint"] = b.hint
	}

	event := newEvent("error", errorPayload, b.trace.object())
	if err := ValidateProtocolEvent(event.envelope); err != nil {
		return Event{}, err
	}
	return event, nil
}

func isReservedErrorField(name string) bool {
	return name == "code" || name == "message" || name == "hint" || name == "retryable"
}

// Violation is one way an event or stream breaks protocol v1.
//
// RuleID is a stable, machine-readable contract. The full set:
// event_not_object, kind_invalid, kind_unsupported, payload_missing,
// unexpected_field, trace_not_object, error_not_object, error_code_invalid,
// error_message_invalid, error_hint_invalid, error_retryable_invalid,
// stream_non_terminal_after_terminal, stream_duplicate_terminal and
// stream_missing_terminal, and error_field_reserved from ErrorBuilder. The
// builders, the decoder and the emitter refuse an event with these same rules.
type Violation struct {
	RuleID string
	// Pointer is the JSON Pointer of the offending location; "" is the whole
	// event, or the whole stream.
	Pointer string
	// Message describes the violation for a person.
	Message string
}

// Error returns the violation's message.
func (v *Violation) Error() string { return v.Message }

// Violations is every violation found in a stream, in order.
// errors.As reaches the individual *Violation values.
type Violations []*Violation

// Error lists each violation with its pointer.
func (vs Violations) Error() string {
	parts := make([]string, len(vs))
	for i, v := range vs {
		if v.Pointer == "" {
			parts[i] = v.Message
		} else {
			parts[i] = v.Pointer + ": " + v.Message
		}
	}
	return strings.Join(parts, "; ")
}

// Unwrap returns the violations as errors.
func (vs Violations) Unwrap() []error {
	errs := make([]error, len(vs))
	for i, v := range vs {
		errs[i] = v
	}
	return errs
}

// ValidateProtocolEvent validates one protocol v1 event envelope.
//
// A non-nil error is a *Violation describing the first rule broken.
func ValidateProtocolEvent(event any) error {
	if v := checkProtocolEvent(event); v != nil {
		return v
	}
	return nil
}

func checkProtocolEvent(event any) *Violation {
	obj, ok := event.(map[string]any)
	if !ok {
		return &Violation{"event_not_object", "", "event must be a JSON object"}
	}
	kind, ok := obj["kind"].(string)
	if !ok {
		return &Violation{"kind_invalid", "/kind", "event.kind must be one of result, error, data, progress, log"}
	}
	switch kind {
	case "result", "error", "data", "progress", "log":
	default:
		return &Violation{"kind_unsupported", "/kind", "unsupported event kind " + quoted(kind)}
	}
	if _, ok := obj[kind]; !ok {
		return &Violation{"payload_missing", "/" + kind, "event payload field " + quoted(kind) + " is required"}
	}
	keys := make([]string, 0, len(obj))
	for key := range obj {
		keys = append(keys, key)
	}
	sort.Strings(keys)
	for _, key := range keys {
		if key != "kind" && key != kind && key != "trace" {
			pointer := "/" + strings.ReplaceAll(strings.ReplaceAll(key, "~", "~0"), "/", "~1")
			return &Violation{"unexpected_field", pointer, "unexpected top-level field " + quoted(key)}
		}
	}
	if trace, ok := obj["trace"]; ok {
		if _, ok := trace.(map[string]any); !ok {
			return &Violation{"trace_not_object", "/trace", "event.trace must be a JSON object when present"}
		}
	}
	if kind == "error" {
		return checkErrorPayload(obj["error"])
	}
	return nil
}

func checkErrorPayload(value any) *Violation {
	errorPayload, ok := value.(map[string]any)
	if !ok {
		return &Violation{"error_not_object", "/error", "event.error must be a JSON object"}
	}
	if code, ok := errorPayload["code"].(string); !ok || code == "" {
		return &Violation{"error_code_invalid", "/error/code", "event.error.code must be a non-empty string"}
	}
	if message, ok := errorPayload["message"].(string); !ok || message == "" {
		return &Violation{"error_message_invalid", "/error/message", "event.error.message must be a non-empty string"}
	}
	if hint, ok := errorPayload["hint"]; ok {
		if _, ok := hint.(string); !ok {
			return &Violation{"error_hint_invalid", "/error/hint", "event.error.hint must be a string when present"}
		}
	}
	// Absent is "unknown"; a value of the wrong type is not.
	retryable, present := errorPayload["retryable"]
	if _, isBool := retryable.(bool); present && !isBool {
		return &Violation{"error_retryable_invalid", "/error/retryable", "event.error.retryable must be a boolean when present"}
	}
	return nil
}

// ValidateProtocolStream validates one structured CLI execution's event stream:
// (log | progress | data)* -> exactly one (result | error) -> end.
//
// A non-nil error is a Violations holding every violation in the
// stream; a per-event pointer is prefixed with the event's index.
func ValidateProtocolStream(events []any) error {
	var violations Violations
	terminalSeen := false
	for idx, event := range events {
		at := "/" + strconv.Itoa(idx)
		if v := checkProtocolEvent(event); v != nil {
			v.Pointer = at + v.Pointer
			violations = append(violations, v)
		}
		obj, _ := event.(map[string]any)
		switch obj["kind"] {
		case "log", "progress", "data":
			if terminalSeen {
				violations = append(violations, &Violation{"stream_non_terminal_after_terminal", at, "non-terminal event after terminal"})
			}
		case "result", "error":
			if terminalSeen {
				violations = append(violations, &Violation{"stream_duplicate_terminal", at, "duplicate terminal event"})
			}
			terminalSeen = true
		}
	}
	if !terminalSeen {
		violations = append(violations, &Violation{"stream_missing_terminal", "", "event stream must contain exactly one terminal result or error"})
	}
	if len(violations) == 0 {
		return nil
	}
	return violations
}

// ═══════════════════════════════════════════
// Public API: Output Formatters
// ═══════════════════════════════════════════

// Redactor configures redaction: extra field names, and the regions whose names
// are not read. Redaction has no off switch; data whose names follow somebody
// else's convention is marked with ForeignAt, and an empty route there marks the
// whole value.
// The zero value applies default full redaction with no extra names.
type Redactor struct {
	// SecretNames are field names to redact in addition to _secret suffixes.
	// Matching is exact field-name equality at any nesting level. The same list
	// also matches URL query-parameter names inside _url fields (see URL).
	SecretNames []string
	// URLNames are exact legacy field names whose string leaves receive
	// URL-aware redaction in addition to _url/_URL fields.
	URLNames []string
	// RevealAt names the secret fields to reveal, each by its route: the ones a
	// caller asked to be handed. Steps are spelled as for ValueAt, from the root
	// of the value being redacted, which for an event is the event itself.
	//
	// The exception belongs to that place, not to the name: the same name
	// anywhere else stays masked. What the field holds is redacted by its own
	// names, and a secret field above it still masks it unless that one is
	// revealed too. A route that leads nowhere reveals nothing. URL and Argv
	// have no routes, so they never use this exception.
	RevealAt [][]*string
	// ForeignAt marks values as foreign: data carried here, whose names were
	// chosen elsewhere and declare nothing under this convention — the rows of
	// a query, a schema's own definitions, another program's document. Each
	// route marks one region; its steps are spelled as for ValueAt, and an
	// empty route marks the whole value.
	//
	// Names inside a region are not read, so nothing below it is redacted.
	// Names on the route to it, its own key included, are this value's and keep
	// their meaning: a secret one masks the whole region, and a URL one scrubs
	// its strings.
	//
	// A route that leads nowhere marks nothing. URL and Argv take no regions.
	ForeignAt [][]*string
}

// Value returns a JSON-safe copy of v with the redactor's redaction applied.
func (r Redactor) Value(v any) any {
	return r.ValueAt(nil, v)
}

// ValueAt redacts value as the node found at path inside a larger value: the
// result is exactly what that node looks like in Value of the whole. Non-nil
// path entries are object keys, and nil enters an array element.
//
// Taking a node out of its document drops the names above it, and those names
// are what redaction reads, so path carries them back: a secret key on it masks
// the node whole (except that the secret field itself stays null when null), a
// URL key scrubs every string the node holds, and a ForeignAt region leaves
// what is inside it as it is.
func (r Redactor) ValueAt(path []*string, value any) any {
	shown := sanitizeForJSON(value)
	node := r.newWalk()
	for i, step := range path {
		if node.isTooDeep() {
			break
		}
		if step != nil && node.masksKey(*step) {
			// The null exemption belongs to the secret field itself. A node
			// below one was inside a value the whole render hides.
			if i+1 < len(path) || shown != nil {
				return redactedMarker
			}
			return nil
		}
		node = node.child(step)
	}
	return node.redact(shown)
}

// IsSecretPath reports whether the node at path is secret by name: some object
// key on the route, outside any ForeignAt region, is secret and not revealed.
// A URL field on the route does not count.
func (r Redactor) IsSecretPath(path []*string) bool {
	node := r.newWalk()
	for _, step := range path {
		if step != nil && node.masksKey(*step) {
			return true
		}
		node = node.child(step)
	}
	return false
}

// routesAhead is what is left, at one node, of each marked route that agrees
// with the steps taken to get there.
type routesAhead [][]*string

// startHere reports whether a route ends at the node itself.
func (f routesAhead) startHere() bool {
	for _, route := range f {
		if len(route) == 0 {
			return true
		}
	}
	return false
}

// endAt reports whether a route ends at the member key.
func (f routesAhead) endAt(key string) bool {
	for _, route := range f {
		if len(route) == 1 && route[0] != nil && *route[0] == key {
			return true
		}
	}
	return false
}

// enter returns the routes ahead of an object member, or, for a nil key, of an
// array element.
func (f routesAhead) enter(key *string) routesAhead {
	var ahead routesAhead
	for _, route := range f {
		if len(route) == 0 || (route[0] == nil) != (key == nil) {
			continue
		}
		if key == nil || *route[0] == *key {
			ahead = append(ahead, route[1:])
		}
	}
	return ahead
}

// redactionWalk is the structured walk standing at one node, with everything
// the names above it decided. Redacting a whole value and judging a node by its
// route are the same walk, so the two cannot disagree.
type redactionWalk struct {
	context redactionContext
	regions routesAhead
	reveal  routesAhead
	depth   int
	// inURL is set below a URL field: strings are scrubbed.
	inURL bool
	// foreign is set in a foreign region: names are not read.
	foreign bool
}

func (r Redactor) newWalk() redactionWalk {
	regions := routesAhead(r.ForeignAt)
	return redactionWalk{
		context: newRedactionContext(r),
		regions: regions,
		reveal:  routesAhead(r.RevealAt),
		foreign: regions.startHere(),
	}
}

func (w redactionWalk) masksKey(key string) bool {
	return !w.foreign && w.context.isSecretKey(key) && !w.reveal.endAt(key)
}

func (w redactionWalk) child(key *string) redactionWalk {
	next := w
	next.regions = w.regions.enter(key)
	next.reveal = w.reveal.enter(key)
	next.foreign = w.foreign || next.regions.startHere()
	next.depth = w.depth + 1
	next.inURL = w.inURL || (!w.foreign && key != nil && w.context.isURLKey(*key))
	return next
}

// isSettled reports whether nothing at or below this node can change.
func (w redactionWalk) isSettled() bool { return w.foreign && !w.inURL }

func (w redactionWalk) isTooDeep() bool { return w.depth >= maxDepth && !w.isSettled() }

// redact returns the (possibly replaced) value. Containers are mutated in
// place. No string outside a URL field is scanned.
func (w redactionWalk) redact(value any) any {
	if w.isSettled() {
		return value
	}
	if w.isTooDeep() {
		return maxDepthMarker
	}
	switch v := value.(type) {
	case map[string]any:
		for key, item := range v {
			key := key
			if !w.masksKey(key) {
				v[key] = w.child(&key).redact(item)
			} else if item != nil {
				// A null secret is an absent secret. Masking it would
				// manufacture the appearance of a configured credential —
				// readers cannot tell "***"-because-set from
				// "***"-because-null. Redaction hides a value that exists;
				// it does not invent one.
				v[key] = redactedMarker
			}
		}
	case []any:
		element := w.child(nil)
		for i, item := range v {
			v[i] = element.redact(item)
		}
	case string:
		if w.inURL {
			return redactURLFieldValue(v, w.context)
		}
	}
	return value
}

// URL redacts secret components of a single URL string.
//
// A query parameter is redacted iff its (form-decoded) name ends in
// _secret in any name style, or matches an exact entry in SecretNames. A
// fragment written
// in the same k=v&k=v shape — how an OAuth implicit-flow response carries its
// token — is redacted by that same rule; any other fragment passes through
// byte-for-byte. The userinfo password (scheme://user:pass@host) is always
// redacted as a structural rule.
// Only the secret spans are replaced with "***"; every other byte is preserved.
// A string that is not a single, whitespace-free, scheme-prefixed URL (including
// a URL embedded in surrounding prose) is returned unchanged.
//
// No ForeignAt region applies to it.
func (r Redactor) URL(rawURL string) string {
	context := newRedactionContext(r)
	if redacted, ok := redactURLInStr(rawURL, context); ok {
		return redacted
	}
	return rawURL
}

// URLsInText redacts complete scheme-prefixed URL spans embedded in prose.
// Surrounding text is never scanned for secret-looking names or values.
func (r Redactor) URLsInText(text string) string {
	return redactURLsInTextWithContext(text, newRedactionContext(r))
}

// Argv redacts a command line by the names of its long flags, as the fields of
// the same names are redacted.
//
// The value of a secret flag (--api-key-secret, or an exact SecretNames entry)
// is replaced by "***". The value of a URL flag (--proxy-url, or an exact
// URLNames entry) is scrubbed as a URL field is. Both hold for --flag=value and
// --flag value. Everything else is preserved byte-for-byte.
//
// Free text is deliberately never scanned: a bare api_key_secret=sk-live
// positional, or a secret-looking token after a non-secret flag, is left alone.
// AFDATA decides sensitivity from the field name, and argv is no exception —
// rename the flag rather than pattern-matching values.
//
// The token after a secret flag is masked whatever it looks like: a command
// line does not say whether the flag took a value, and a secret may begin with
// a dash. After a URL flag, a token that starts with "--" is read as the next
// flag, because no URL starts that way.
//
// Only long (--) flags are recognized, matching the convention's
// long-flags-only rule.
//
// No ForeignAt region applies to args.
func (r Redactor) Argv(args []string) []string {
	out := make([]string, 0, len(args))
	context := newRedactionContext(r)
	// What the flag before this token says of its value.
	valueOf := unprotected
	for _, arg := range args {
		previous := valueOf
		valueOf = unprotected
		flag, isFlag := strings.CutPrefix(arg, "--")
		switch {
		case previous == protectedSecret:
			// The token may itself be a protected flag, when the one before it
			// took no value; the token after it is then a value too.
			if isFlag {
				valueOf = protectedFlag(flag, context)
			}
			arg = redactedMarker
		case isFlag:
			name, value, inline := strings.Cut(flag, "=")
			if !inline {
				valueOf = protectedFlag(flag, context)
				break
			}
			switch protectedFlag(name, context) {
			case protectedSecret:
				arg = "--" + name + "=" + redactedMarker
			case protectedURL:
				arg = "--" + name + "=" + redactURLFieldValue(value, context)
			}
		case previous == protectedURL:
			arg = redactURLFieldValue(arg, context)
		}
		out = append(out, arg)
	}
	return out
}

// protection is how the value under a name is protected.
type protection int

const (
	unprotected protection = iota
	// protectedSecret hides the value whole.
	protectedSecret
	// protectedURL scrubs the credentials a URL carries.
	protectedURL
)

// protectedFlag reports what a long flag's name says of its value, in its
// kebab-case spelling or the snake_case field spelling the convention is defined
// in.
func protectedFlag(name string, context redactionContext) protection {
	field := strings.ReplaceAll(name, "-", "_")
	switch {
	case context.isSecretKey(field) || context.isSecretKey(name):
		return protectedSecret
	case context.isURLKey(field) || context.isURLKey(name):
		return protectedURL
	}
	return unprotected
}

// renderJSON formats value as single-line JSON, redacted by redactor.
// Original keys and values are preserved after redaction.
func renderJSON(value any, redactor Redactor) string {
	return marshalOutputJSON(redactor.Value(value))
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

// renderYaml formats value as multi-line YAML, redacted by redactor.
// Structure-preserving: like JSON, original keys, scalar types, and numeric
// semantics are kept after redaction; secrets are still redacted.
func renderYaml(value any, redactor Redactor) string {
	lines := []string{"---"}
	v := redactor.Value(value)
	renderYamlRaw(v, 0, &lines)
	return strings.Join(lines, "\n")
}

// renderPlain is the redacted JSON on one line: path=value pairs sorted by
// path.
//
// Nonempty objects flatten into dotted paths. Everything else, arrays and empty
// objects included, is its compact JSON, so a value reads back with its type. A
// root that is not a nonempty object has no path and is written alone.
func renderPlain(value any, redactor Redactor) string {
	var pairs [][2]string
	collectPlainPairs(redactor.Value(value), "", &pairs)
	sort.Slice(pairs, func(i, j int) bool {
		return jcsLess(pairs[i][0], pairs[j][0])
	})
	parts := make([]string, len(pairs))
	for i, p := range pairs {
		if p[0] == "" {
			parts[i] = p[1]
		} else {
			parts[i] = p[0] + "=" + p[1]
		}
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
// For extra secret names, use Redactor.Argv.
//
// Intended for CLIs that record their own invocation — startup diagnostics,
// audit trails, crash reports — where writing argv verbatim would put a
// credential in the log.
func RedactArgv(args []string) []string {
	return Redactor{}.Argv(args)
}

// NormalizeUTCOffset normalizes a fixed UTC offset string to AFDATA canonical form.
// It returns "UTC" for zero offset, or ±HH:MM for non-zero offsets. ASCII
// whitespace around the offset is ignored. This helper handles fixed offsets
// only; IANA timezone names and DST rules are out of scope.
func NormalizeUTCOffset(s string) (string, bool) {
	s = strings.Trim(s, asciiWhitespace)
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
	return redactionContext{secretNames: names, urlNames: urlNames}
}

func (c redactionContext) isURLKey(key string) bool {
	if hasSuffix(key, suffixURL) {
		return true
	}
	if len(c.urlNames) == 0 {
		return false
	}
	_, ok := c.urlNames[key]
	return ok
}

func (c redactionContext) isSecretKey(key string) bool {
	if hasSuffix(key, suffixSecret) {
		return true
	}
	if len(c.secretNames) == 0 {
		return false
	}
	_, ok := c.secretNames[key]
	return ok
}

const maxDepth = 256
const maxDepthMarker = "<afdata:max-depth>"

// ═══════════════════════════════════════════
// URL Secret Redaction
// ═══════════════════════════════════════════

// redactURLFieldValue redacts the string value of a URL field. Whitespace around
// the value is no part of the URL: it is set aside and written back as it was.
// A value that cannot be read becomes the marker alone, whitespace and all.
func redactURLFieldValue(s string, context redactionContext) string {
	fromStart := strings.TrimLeftFunc(s, isSpanTerminatorWhitespace)
	inner := strings.TrimRightFunc(fromStart, isSpanTerminatorWhitespace)
	redacted := redactURLReference(inner, context)
	if redacted == redactedMarker && inner != redactedMarker {
		return redactedMarker
	}
	return s[:len(s)-len(fromStart)] + redacted + fromStart[len(inner):]
}

// redactURLReference redacts a URL field value without its surrounding
// whitespace: an absolute URL, a mailto address, or a relative reference. It
// returns the marker when the value is none of these.
func redactURLReference(s string, context redactionContext) string {
	if strings.IndexFunc(s, isSpanTerminatorWhitespace) >= 0 {
		return redactedMarker
	}
	if redacted, ok := redactURLInStr(s, context); ok {
		return redacted
	}
	if !isMailtoAddress(s) && (strings.Contains(s, "@") || strings.Contains(s, "://")) {
		return redactedMarker
	}
	return redactReferenceTail(s, context, 0)
}

// isMailtoAddress reports whether s is a mailto URL naming an address, whose
// "@" is therefore no credential sigil: nothing between "mailto:" and the first
// '?' or '#' looks like userinfo or an authority.
func isMailtoAddress(s string) bool {
	const scheme = "mailto:"
	if len(s) < len(scheme) || !strings.EqualFold(s[:len(scheme)], scheme) {
		return false
	}
	address := s[len(scheme):]
	if end := strings.IndexAny(address, "?#"); end >= 0 {
		address = address[:end]
	}
	return !strings.Contains(address, ":") && !strings.Contains(address, "//")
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
	before, after, ok := strings.Cut(s, "://")
	if !ok {
		return "", false
	}
	scheme := before
	rest := after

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
		before, after, ok0 := strings.Cut(segment, "=")
		if !ok0 {
			continue
		}
		rawKey := before
		// Form-decode the name (`+` → space, percent-decode) for the check.
		name := formDecodeName(segment)
		if context.isSecretKey(name) {
			segments[i] = rawKey + "=" + redactedMarker
			continue
		}
		// A redirect target carries its own parameters: redact a nested URL
		// in place, or the whole value when it arrived encoded.
		rawValue := after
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
	before, _, ok := strings.Cut(segment, "=")
	rawKey := segment
	if ok {
		rawKey = before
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
// YAML Rendering (structure-preserving)
// ═══════════════════════════════════════════

func renderYamlRaw(value any, indent int, lines *[]string) {
	prefix := strings.Repeat("  ", indent)
	switch v := value.(type) {
	case map[string]any:
		if len(v) == 0 {
			*lines = append(*lines, prefix+"{}")
		}
		for _, key := range sortedObjectKeys(v) {
			renderYamlFieldRaw(prefix, key, v[key], indent, lines)
		}
	case []any:
		if len(v) == 0 {
			*lines = append(*lines, prefix+"[]")
		}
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

// radixYamlKey is a YAML 1.2 hexadecimal or octal integer.
var radixYamlKey = regexp.MustCompile(`^(?:0x[0-9a-fA-F]+|0o[0-7]+)$`)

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
	return decimalYamlKey.MatchString(key) || radixYamlKey.MatchString(key)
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
	default:
		// The callers write containers themselves; the rest is spelled as in JSON.
		return compactJSON(value)
	}
}

// ═══════════════════════════════════════════
// Plain Rendering
// ═══════════════════════════════════════════

func collectPlainPairs(value any, path string, pairs *[][2]string) {
	object, ok := value.(map[string]any)
	if !ok || len(object) == 0 {
		*pairs = append(*pairs, [2]string{path, compactJSON(value)})
		return
	}
	for key, child := range object {
		childPath := plainSegment(key)
		if path != "" {
			childPath = path + "." + childPath
		}
		collectPlainPairs(child, childPath, pairs)
	}
}

// plainSegment spells a key as one path segment: bare when it is ASCII letters,
// digits, '_' and '-', and a JSON string otherwise, so {"a.b":1} and
// {"a":{"b":1}} differ.
func plainSegment(key string) string {
	if isSafeKey(key) && !strings.Contains(key, ".") {
		return key
	}
	return compactJSON(key)
}

func formatFloatCanonical(v float64) string {
	if math.IsInf(v, 0) || math.IsNaN(v) {
		return strconv.FormatFloat(v, 'g', -1, 64)
	}
	return formatNumberLiteral(strconv.FormatFloat(v, 'g', -1, 64))
}

// formatNumberLiteral renders a number's literal canonically for YAML and Plain:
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

// compactJSON writes compact JSON with sorted keys and every number in the
// canonical form, so a nested 1.0 reads 1 and a decoded 1e5 reads 100000 in
// every SDK rather than in each runtime's own JSON spelling.
func compactJSON(value any) string {
	var out strings.Builder
	writeCompactJSON(value, &out)
	return out.String()
}

func writeCompactJSON(value any, out *strings.Builder) {
	switch v := value.(type) {
	case map[string]any:
		out.WriteByte('{')
		for i, key := range sortedObjectKeys(v) {
			if i > 0 {
				out.WriteByte(',')
			}
			writeJSONString(key, out)
			out.WriteByte(':')
			writeCompactJSON(v[key], out)
		}
		out.WriteByte('}')
	case []any:
		out.WriteByte('[')
		for i, item := range v {
			if i > 0 {
				out.WriteByte(',')
			}
			writeCompactJSON(item, out)
		}
		out.WriteByte(']')
	case string:
		writeJSONString(v, out)
	case float64:
		out.WriteString(formatFloatCanonical(v))
	case json.Number:
		out.WriteString(formatNumberLiteral(v.String()))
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
	out.WriteString(quoted(text))
}

// quoted returns text as a JSON string, which is how a message quotes a name:
// the same in every SDK, and as the name stands in the document.
func quoted(text string) string {
	// Marshaling a string cannot fail.
	b, _ := marshalUnescaped(text)
	return string(b)
}

// ═══════════════════════════════════════════
// Utilities
// ═══════════════════════════════════════════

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
