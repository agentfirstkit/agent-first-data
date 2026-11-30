// Command closedreader is the Go closed-reader probe: write a large raw payload
// to the process stdout, then finish with an error event and the intended exit
// code 3. tests/closed_reader_e2e.sh pipes it into `head -c 10` and expects
// exit 0: a reader that stopped reading is not a failure of the command.
package main

import (
	"bytes"
	"os"

	afdata "github.com/agentfirstkit/agent-first-data/go"
)

func main() {
	emitter := afdata.NewCliEmitterFromOutputTo(afdata.OutputToSplit, afdata.OutputFormatJson)
	_ = emitter.WriteRaw(bytes.Repeat([]byte("x"), 2*1024*1024))
	event, err := afdata.NewJSONError("probe", "intended failure").Build()
	if err != nil {
		os.Exit(1)
	}
	os.Exit(emitter.Finish(event, 3))
}
