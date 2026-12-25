// Command closedreader is the Go closed-reader probe, run by
// tests/closed_reader_e2e.sh. Without an argument it writes a large raw payload
// to the process stdout, then finishes with an error event and the intended
// exit code 3. With "diagnostics" it sends progress to stderr first, then one
// data event to stdout, then the same ending.
package main

import (
	"bytes"
	"os"

	afdata "github.com/agentfirstkit/agent-first-data/go"
)

func main() {
	emitter := afdata.NewCliEmitterFromOutputTo(afdata.OutputToSplit, afdata.OutputFormatJSON)
	if len(os.Args) > 1 && os.Args[1] == "diagnostics" {
		_ = emitter.EmitProgress("one")
		_ = emitter.EmitProgress("two")
		_ = emitter.EmitData("kept")
	} else {
		_ = emitter.WriteRaw(bytes.Repeat([]byte("x"), 2*1024*1024))
	}
	event, err := afdata.NewJSONError("probe", "intended failure").Build()
	if err != nil {
		os.Exit(1)
	}
	os.Exit(emitter.Finish(event, 3))
}
