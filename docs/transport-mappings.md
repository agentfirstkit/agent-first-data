# AFDATA recommended transport mappings

The same AFDATA event can travel over a command line, HTTP, MCP or SSE. This page
recommends how to map it to each.

These mappings are recommendations. A tool can be AFDATA-core compliant without
implementing any specific transport, and hosts may choose another reasonable
mapping when their protocol requires it.

## CLI

The [specification](../spec/agent-first-data.md#cli-event-framing) defines the
command line itself: framing, the order of events, and which stream each kind
goes to.

If the stream closes before a terminal event is read, classify the run as
transport interruption with unknown business result. A CLI whose reader has gone
away ends without a panic, traceback, or stack diagnostic.

## HTTP

HTTP response bodies may use an AFDATA envelope.

Recommended status mapping:

- `result`: an appropriate `2xx`
- accepted asynchronous work: `202` with a `result` body that says what was
  accepted and where its outcome will be, such as a job id. The body is all the
  caller gets back from this request, so it is never `progress`, which a caller
  may drop.
- `error`: an appropriate `4xx` or `5xx`

AFDATA does not define a global mapping from `error.code` to HTTP status, and
does not require RFC 9457 Problem Details.

## MCP

For MCP tools, place the final AFDATA envelope in
`CallToolResult.structuredContent`.

Recommended result mapping:

- `result`: `isError: false`, or omit `isError`
- `error`: `isError: true`

Keep `content` short and human-readable. JSON-RPC protocol errors are distinct
from tool execution errors. Intermediate progress should use MCP native
progress notifications rather than synthetic final envelopes. A tool result is
one value, so collect `data` payloads into the final `result`.

## SSE

Each `data:` frame carries one complete AFDATA envelope.

The stream closes after a terminal `result` or `error`. Repeating the kind in
the SSE `event:` field is not required.

The HTTP `200` after connection establishment only means the stream is open.
The final business state is determined by the terminal `data.kind`.

If the connection closes before any terminal event is received, classify the
outcome as transport interruption with unknown business result.

## Explicitly out of scope

AFDATA transport recommendations do not define:

- transport-specific `SafeValue`
- MCP annotations or tasks
- HTTP Problem Details
- SSE event IDs, replay, or exactly-once delivery
- server log structure
- server process lifecycle; a server shutdown may either let active requests
  return a tool-defined error such as `server_shutting_down`, or interrupt the
  transport before a terminal event is available
