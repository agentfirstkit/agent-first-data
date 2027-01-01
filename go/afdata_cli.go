package afdata

import (
	"errors"
	"fmt"
	"io"
	"os"
	"os/signal"
	"slices"
	"strings"
	"syscall"
)

// ═══════════════════════════════════════════
// Public API: CLI Helpers
// ═══════════════════════════════════════════

// OutputFormat represents the output format for CLI and pipe/MCP modes.
type OutputFormat string

const (
	OutputFormatJSON  OutputFormat = "json"
	OutputFormatYAML  OutputFormat = "yaml"
	OutputFormatPlain OutputFormat = "plain"
)

// ParseOutputFormat parses an --output value: json, yaml, or plain.
// It returns a value-safe error suitable for BuildCliError on unknown values.
func ParseOutputFormat(value string) (OutputFormat, error) {
	switch value {
	case "json":
		return OutputFormatJSON, nil
	case "yaml":
		return OutputFormatYAML, nil
	case "plain":
		return OutputFormatPlain, nil
	default:
		return "", errors.New("invalid --output: expected json, yaml, or plain")
	}
}

// LogFilters represents parsed log filter entries with enabled/prefix matching.
type LogFilters struct {
	filters []string
}

// NewLogFilters normalizes entries into a LogFilters: each is trimmed (ASCII
// whitespace) and lowercased (ASCII letters), duplicates are dropped in
// first-seen order, and empty entries are removed. Event names are identifiers,
// so the rule is the ASCII one in every SDK: Unicode case mapping and
// whitespace sets differ between runtimes, and a filter must select the same
// events whichever SDK parsed it. The zero LogFilters is the empty set.
func NewLogFilters(entries []string) LogFilters {
	var out []string
	for _, entry := range entries {
		s := asciiLower(strings.Trim(entry, asciiWhitespace))
		if s == "" {
			continue
		}
		duplicate := slices.Contains(out, s)
		if !duplicate {
			out = append(out, s)
		}
	}
	return LogFilters{filters: out}
}

// asciiWhitespace is what trimming an identifier removes. Languages disagree
// about what else is whitespace.
const asciiWhitespace = " \t\n\f\r"

// asciiLower lowercases ASCII letters only, leaving every other byte intact.
func asciiLower(text string) string {
	out := []byte(text)
	for i, c := range out {
		if c >= 'A' && c <= 'Z' {
			out[i] = c + ('a' - 'A')
		}
	}
	return string(out)
}

// Enabled returns true if the event is enabled by the filters.
// An empty filter list returns false (filtering is opt-in); the single wildcard
// word "all" returns true ("*" is not special); otherwise the event is
// prefix-matched (ASCII-lowercased) against each filter, so a mistyped filter matches
// nothing and silently emits no output.
func (lf LogFilters) Enabled(event string) bool {
	if len(lf.filters) == 0 {
		return false
	}
	lower := asciiLower(event)
	for _, filter := range lf.filters {
		if filter == "all" {
			return true
		}
		if strings.HasPrefix(lower, filter) {
			return true
		}
	}
	return false
}

// IsEmpty returns true if no filters are set.
func (lf LogFilters) IsEmpty() bool {
	return len(lf.filters) == 0
}

// Values returns the underlying slice of filter values.
func (lf LogFilters) Values() []string {
	return append([]string(nil), lf.filters...)
}

// Render renders a value as a string in the given format, redacted by redactor:
// the single value × format × redactor → string entry point. Pass a zero
// Redactor{} to redact by suffixes alone.
//
// Every format keeps original keys and values after redaction. Plain is the
// redacted JSON on one line, as path=value pairs.
func Render(value any, format OutputFormat, redactor Redactor) string {
	if event, ok := value.(Event); ok {
		value = event.Value()
	}
	switch format {
	case OutputFormatYAML:
		return renderYaml(value, redactor)
	case OutputFormatPlain:
		return renderPlain(value, redactor)
	default:
		return renderJSON(value, redactor)
	}
}

// OutputTo selects where a CliEmitter sends its events, as chosen by the
// --output-to flag (see the spec's CLI Event Framing):
//
//   - OutputToSplit (the default) sends data and result to stdout, and
//     error/progress/log to stderr. A shell capture or pipe then never mistakes
//     a failure for output. Order holds within each stream, not between them.
//   - OutputToStdout / OutputToStderr merge every event, including error, onto
//     that one stream, for a reader that needs the order of everything and
//     branches on kind.
type OutputTo string

const (
	// OutputToSplit sends data and result → stdout, error/progress/log → stderr.
	OutputToSplit OutputTo = "split"
	// OutputToStdout sends every event onto stdout, in the order emitted.
	OutputToStdout OutputTo = "stdout"
	// OutputToStderr sends every event onto stderr, in the order emitted.
	OutputToStderr OutputTo = "stderr"
)

// ParseOutputTo parses an --output-to value: split (default), stdout, or stderr.
// It returns a value-safe error suitable for BuildCliError on unknown values.
func ParseOutputTo(value string) (OutputTo, error) {
	switch value {
	case "split":
		return OutputToSplit, nil
	case "stdout":
		return OutputToStdout, nil
	case "stderr":
		return OutputToStderr, nil
	default:
		return "", errors.New("invalid --output-to: expected split, stdout, or stderr")
	}
}

// CliEmitter is a stateful emitter for structured CLI executions.
//
// Every command emits the same stream — any number of log, progress and data,
// then one result or error — and an emitter says where it goes. A split emitter
// (NewCliEmitterSplit) writes data, result and raw bytes to the output writer
// and error/progress/log to the diagnostic writer. A merged one
// (NewCliEmitterMerged) writes every event to its one writer, in the order
// emitted. NewCliEmitterFromOutputTo builds either from a parsed OutputTo
// selector, wired to the process streams. WithRedactor sets how it redacts.
//
// An error, progress or log event whose reader has gone is dropped: nobody is
// there to be told, and that changes neither the output nor the outcome. Every
// other failed write is returned and remembered, so whoever owns the process
// exit settles it once with ExitCode. A failed output write ends all writing; a
// failed diagnostic write ends only the diagnostics.
type CliEmitter struct {
	writer            io.Writer
	diagnostic        io.Writer
	format            OutputFormat
	redactor          Redactor
	terminalEmitted   bool
	errorEmitted      bool
	outputFailure     error
	diagnosticFailure error
	failureReported   bool
	// processStderr is where a merged emitter reports a failed write, when that
	// is distinct from its writer. Tests also set it.
	processStderr io.Writer
}

// emitWriteError marks an emit failure that happened while writing, as
// opposed to an event the emitter refused.
type emitWriteError struct{ err error }

func (e *emitWriteError) Error() string { return fmt.Sprintf("failed to write CLI event: %v", e.err) }
func (e *emitWriteError) Unwrap() error { return e.err }

// NewCliEmitterMerged creates an emitter that writes every event, including
// error, to writer, in the order emitted.
func NewCliEmitterMerged(writer io.Writer, format OutputFormat) *CliEmitter {
	return &CliEmitter{writer: writer, format: format}
}

// NewCliEmitterSplit creates an emitter that writes data, result and raw bytes
// to output, and error/progress/log to diagnostic.
func NewCliEmitterSplit(output, diagnostic io.Writer, format OutputFormat) *CliEmitter {
	return &CliEmitter{writer: output, diagnostic: diagnostic, format: format}
}

// NewCliEmitterFromOutputTo is the emitter a parsed OutputTo selector asks for,
// wired to the process streams: OutputToSplit sends data and result to stdout
// and the rest to stderr; OutputToStdout and OutputToStderr merge every event
// onto that stream.
//
// Because it owns the process streams it also makes a closed reader an
// ordinary write error: by default the Go runtime kills a process that writes
// to a closed stdout or stderr pipe with SIGPIPE, before any code can settle an
// exit status, so this constructor ignores SIGPIPE for the process and the
// write fails with EPIPE, which ExitCode treats as success.
func NewCliEmitterFromOutputTo(selector OutputTo, format OutputFormat) *CliEmitter {
	signal.Ignore(syscall.SIGPIPE)
	switch selector {
	case OutputToStdout:
		emitter := NewCliEmitterMerged(os.Stdout, format)
		emitter.processStderr = os.Stderr
		return emitter
	case OutputToStderr:
		return NewCliEmitterMerged(os.Stderr, format)
	default: // OutputToSplit
		return NewCliEmitterSplit(os.Stdout, os.Stderr, format)
	}
}

// WithRedactor redacts every event with redactor. It sees the whole event, so
// its routes start at the payload's name, such as "result".
func (e *CliEmitter) WithRedactor(redactor Redactor) *CliEmitter {
	e.redactor = redactor
	return e
}

// Emit accepts a typed Event and writes it as one line, routed by kind. An event
// with no place in the stream any more is refused with a *Violation.
func (e *CliEmitter) Emit(event Event) error {
	return e.writeEvent(event.Value())
}

// EmitValidatedValue accepts untyped JSON and validates it before emitting.
// Use only when dynamic JSON must be accepted. Prefer the typed Emit() for normal use.
func (e *CliEmitter) EmitValidatedValue(value any) error {
	return e.writeEvent(value)
}

// writeEvent enforces terminal-lifecycle ordering, then renders and writes the
// event to the stream selected by kind. A split emitter has a diagnostic writer:
// data and result stay on the output writer, and error/progress/log, which are
// about the run, go to the diagnostic writer. A merged one keeps every event on
// its single writer. Routing follows kind, not exit code.
func (e *CliEmitter) writeEvent(event any) error {
	if err := ValidateProtocolEvent(event); err != nil {
		return err
	}
	envelope := event.(map[string]any)
	kind := envelope["kind"].(string)
	terminal := kind == "result" || kind == "error"
	if err := e.ensureOpen(terminal); err != nil {
		return err
	}
	if e.outputFailure != nil {
		return &emitWriteError{err: e.outputFailure}
	}
	aboutRun := kind != "data" && kind != "result"
	sink, failure := e.writer, &e.outputFailure
	if aboutRun && e.diagnostic != nil {
		sink, failure = e.diagnostic, &e.diagnosticFailure
	}
	err := *failure
	if err == nil {
		err = writeAndFlush(sink, []byte(Render(envelope, e.format, e.redactor)+"\n"))
	}
	// A terminal event that failed to write still ends the command: the
	// caller's outcome is now an output failure, not a second attempt.
	if terminal {
		e.errorEmitted = kind == "error"
		e.terminalEmitted = true
	}
	if err == nil {
		return nil
	}
	// Nobody is there to be told. The output may still have its reader, and an
	// error is no less one for going unread.
	if aboutRun && isClosedReader(err) {
		return nil
	}
	*failure = err
	return &emitWriteError{err: err}
}

// ensureOpen refuses what the stream has no place for once its terminal event
// is out.
func (e *CliEmitter) ensureOpen(terminal bool) error {
	switch {
	case !e.terminalEmitted:
		return nil
	case terminal:
		return &Violation{"stream_duplicate_terminal", "", "duplicate terminal event"}
	default:
		return &Violation{"stream_non_terminal_after_terminal", "", "non-terminal output after terminal event"}
	}
}

// writeAndFlush writes data and flushes the writer when it can flush.
func writeAndFlush(w io.Writer, data []byte) error {
	written, err := w.Write(data)
	if err != nil {
		return err
	}
	if written != len(data) {
		return io.ErrShortWrite
	}
	if f, ok := w.(interface{ Flush() error }); ok {
		return f.Flush()
	}
	return nil
}

// WriteRaw writes bytes that are not an event to the output writer, unchanged.
//
// Not everything a CLI emits is an event: a Markdown reference, a sourceable
// script or a raw-output command's own bytes are consumed by `>` or `source`,
// so a protocol envelope would be wrong. They still go through the emitter, so
// the routing and the exit policy for a failed write are the ones every event
// gets.
func (e *CliEmitter) WriteRaw(data []byte) error {
	if err := e.ensureOpen(false); err != nil {
		return err
	}
	if e.outputFailure != nil {
		return &emitWriteError{err: e.outputFailure}
	}
	if err := writeAndFlush(e.writer, data); err != nil {
		e.outputFailure = err
		return &emitWriteError{err: err}
	}
	return nil
}

// FinishRaw writes the final raw bytes and settles the process exit code.
func (e *CliEmitter) FinishRaw(data []byte) int {
	err := e.WriteRaw(data)
	e.terminalEmitted = true
	if err != nil {
		return e.ExitCode(1)
	}
	return e.ExitCode(0)
}

// EmitResult emits a result event with the given payload.
func (e *CliEmitter) EmitResult(payload any) error {
	event := NewJSONResult(payload).Build()
	return e.Emit(event)
}

// EmitError emits an error event with the given code and message.
func (e *CliEmitter) EmitError(code string, message string) error {
	event, err := NewJSONError(code, message).Build()
	if err != nil {
		return err
	}
	return e.Emit(event)
}

// EmitData emits a data event with the given payload.
func (e *CliEmitter) EmitData(payload any) error {
	return e.Emit(NewJSONData(payload).Build())
}

// EmitProgress emits a progress event with the given message.
func (e *CliEmitter) EmitProgress(message string) error {
	event := NewJSONProgress(map[string]any{"message": message}).Build()
	return e.Emit(event)
}

// EmitLog emits a log event with the given level and message.
func (e *CliEmitter) EmitLog(level LogLevel, message string) error {
	payload := map[string]any{"level": string(level), "message": message}
	event := NewJSONLog(payload).Build()
	return e.Emit(event)
}

// Finish emits event (routed by kind exactly like Emit) as the terminal event
// and resolves the process exit code: ExitCode(successCode) when the event was
// written or only its write failed, 1 (through ExitCode) when the emitter
// refused the event (a protocol violation or a second terminal event).
func (e *CliEmitter) Finish(event Event, successCode int) int {
	err := e.Emit(event)
	var writeErr *emitWriteError
	if err == nil || errors.As(err, &writeErr) {
		return e.ExitCode(successCode)
	}
	return e.ExitCode(1)
}

// ExitCode is the exit code a command that meant to exit intended must use,
// given everything this emitter has written.
//
// No failed write: intended. A closed reader (EPIPE, or on Windows
// ERROR_BROKEN_PIPE or ERROR_NO_DATA; `tool | head`): 0, silently — reading part of the output is not a failure.
// A closed reader of the diagnostics counts as no failed write: it says nothing
// about the output or the outcome.
// Any other failed write: 1, after reporting output_write_failed once as an
// error event, on the diagnostic writer of a split emitter, or on the process's
// stderr when NewCliEmitterFromOutputTo merged onto stdout. A merged emitter over
// a writer of the caller's own has nowhere to report and leaves only the code.
// That report is best effort. A library must not call os.Exit itself: return
// this to the caller.
func (e *CliEmitter) ExitCode(intended int) int {
	failure := e.outputFailure
	if failure == nil {
		failure = e.diagnosticFailure
	}
	switch {
	case failure == nil:
		if intended != 0 || e.errorEmitted {
			return 1
		}
		return 0
	case isClosedReader(failure):
		return 0
	}
	if !e.failureReported {
		e.failureReported = true
		e.reportOutputWriteFailed()
	}
	return 1
}

func (e *CliEmitter) reportOutputWriteFailed() {
	if e.diagnosticFailure != nil {
		return
	}
	event, err := NewJSONError("output_write_failed", "could not write command output").Build()
	if err != nil {
		return
	}
	sink := e.diagnostic
	if sink == nil {
		sink = e.processStderr
	}
	if sink == nil {
		return
	}
	_ = writeAndFlush(sink, []byte(Render(event.Value(), e.format, Redactor{})+"\n"))
}

// FinishResult builds a result event for payload, emits it to the primary
// (stdout) sink, and returns the exit code: 0 on success or a broken-pipe
// shutdown, 1 on any other write failure.
//
// Errors — simple or rich — go through the error builder instead: build the
// event with NewJSONError(code, message).Hint(...).Retryable(...).Build() (the
// builder is the error "type") and pass it to Finish(event, exitCode).
func (e *CliEmitter) FinishResult(payload any) int {
	return e.Finish(NewJSONResult(payload).Build(), 0)
}

// BuildCliVersion builds a standard CLI version event: a protocol-v1 result
// whose payload is {code:"version", name, version}, plus display_name and build
// only when non-empty. name is the short/bin identity (e.g. "afdata");
// displayName is an optional human-facing product name (e.g. "Agent-First
// Data"); build is an opaque caller-supplied identifier (a git commit SHA, for
// example) whose meaning is entirely up to the caller. Passing "" for
// displayName or build means absent: the field is omitted from the payload.
func BuildCliVersion(name, displayName, version, build string) Event {
	result := map[string]any{
		"code":    "version",
		"name":    name,
		"version": version,
	}
	if displayName != "" {
		result["display_name"] = displayName
	}
	if build != "" {
		result["build"] = build
	}
	return NewJSONResult(result).Build()
}
