package afdata

import (
	"bytes"
	"encoding/json"
	"errors"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"runtime"
	"strings"
	"testing"
)

const guideFragment = `package main

import (
	"fmt"

	afdata "github.com/agentfirstkit/agent-first-data/go"
)

func main() {
`

// buildGuideExamples compiles every example of the guide as it is printed.
func buildGuideExamples(t *testing.T) []string {
	t.Helper()
	guide, err := os.ReadFile("README.md")
	if err != nil {
		t.Fatal(err)
	}
	text := strings.ReplaceAll(string(guide), "\r\n", "\n")
	var programs []string
	for _, match := range regexp.MustCompile("(?ms)^```go\n(.*?)^```").FindAllStringSubmatch(text, -1) {
		source := match[1]
		if !strings.HasPrefix(source, "package ") {
			source = guideFragment + source + "}\n"
		}
		file := filepath.Join(t.TempDir(), "main.go")
		if err := os.WriteFile(file, []byte(source), 0o600); err != nil {
			t.Fatal(err)
		}
		program := strings.TrimSuffix(file, ".go")
		if runtime.GOOS == "windows" {
			program += ".exe"
		}
		if out, err := exec.Command("go", "build", "-o", program, file).CombinedOutput(); err != nil {
			t.Fatalf("%v\n%s\n%s", err, out, source)
		}
		programs = append(programs, program)
	}
	return programs
}

func TestGuideExamples(t *testing.T) {
	programs := buildGuideExamples(t)
	if len(programs) != 3 {
		t.Fatalf("found %d examples", len(programs))
	}
	run := func(program string, args ...string) (stdout, stderr string, code int) {
		t.Helper()
		var out, diagnostics bytes.Buffer
		command := exec.Command(program, args...)
		command.Stdout, command.Stderr = &out, &diagnostics
		err := command.Run()
		var exit *exec.ExitError
		if err != nil && !errors.As(err, &exit) {
			t.Fatal(err)
		}
		return out.String(), diagnostics.String(), command.ProcessState.ExitCode()
	}
	for _, program := range []string{programs[0], programs[2]} {
		stdout, stderr, code := run(program)
		if code != 0 || stderr != "" || !strings.Contains(stdout, `"***"`) {
			t.Fatalf("exit %d\n%s%s", code, stdout, stderr)
		}
	}
	for _, want := range []struct {
		args []string
		code string
		exit int
	}{{[]string{"README.md"}, "", 0}, {nil, "cli_error", 2}, {[]string{"absent"}, "file_unreadable", 1}} {
		stdout, stderr, exit := run(programs[1], want.args...)
		line, other := stdout, stderr
		if want.exit != 0 {
			line, other = stderr, stdout
		}
		var event struct {
			Error struct{ Code string }
		}
		if err := json.Unmarshal([]byte(line), &event); err != nil {
			t.Fatalf("%v: %q", err, line)
		}
		if exit != want.exit || other != "" || event.Error.Code != want.code {
			t.Fatalf("%v: exit %d\n%s%s", want.args, exit, stdout, stderr)
		}
	}
}
