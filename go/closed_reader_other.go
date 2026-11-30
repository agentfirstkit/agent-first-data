//go:build !windows

package afdata

import (
	"errors"
	"syscall"
)

// isClosedReader reports whether err means the reading end of the output
// stream has gone away, which a CLI treats as success.
func isClosedReader(err error) bool {
	return errors.Is(err, syscall.EPIPE)
}
