package nanosandbox

import "syscall"

// ERROR_BROKEN_PIPE, ERROR_NO_DATA and ERROR_PIPE_NOT_CONNECTED.
var pipeGone = []error{syscall.Errno(109), syscall.Errno(232), syscall.Errno(233)}
