// sandbox.go — a handle bound to one sandbox: lifecycle, execution, and
// observability verbs. Filesystem / storage / secrets / snapshots verbs live
// in `sandbox_fs.go` to keep this file focused.
package nanosandbox

import (
	"math"
	"os"
	"sync"
	"time"
	"unicode/utf8"
)

// Sandbox is a handle bound to one sandbox.
type Sandbox struct {
	Client *SandboxClient
	Name   string
}

// Name returns the sandbox name.
func (b *Sandbox) GetName() string {
	return b.Name
}

// State returns the sandbox lifecycle state.
func (b *Sandbox) State() (string, error) {
	req := JsonObjectValue()
	req.Set("type", JsonStringValue("status"))
	req.Set("name", JsonStringValue(b.Name))
	resp, err := b.Client.Call(req)
	if err != nil {
		return "", err
	}
	st, _ := resp.Str("state")
	return st, nil
}

// Info fetches the sandbox's full info.
func (b *Sandbox) Info() (JsonValue, error) {
	return b.Client.Get(b.Name)
}

// Start starts the sandbox.
func (b *Sandbox) Start() error {
	req := JsonObjectValue()
	req.Set("type", JsonStringValue("start"))
	req.Set("name", JsonStringValue(b.Name))
	_, err := b.Client.Call(req)
	return err
}

// StartWithEnv starts the stopped sandbox with env. The values of its
// environment are saved nowhere: what the helper can't find again is named in
// the invalid_state error of Start, and has to be given here.
func (b *Sandbox) StartWithEnv(env map[string]string) error {
	return b.startWithEnv("start", env)
}

func (b *Sandbox) startWithEnv(verb string, env map[string]string) error {
	if !b.Client.Supports("start_env") {
		return &NanosbError{Code: "unsupported", Message: "this helper would start the sandbox without the environment it is given; update the runtime"}
	}
	vars := JsonObjectValue()
	for k, v := range env {
		vars.Set(k, JsonStringValue(v))
	}
	req := JsonObjectValue()
	req.Set("type", JsonStringValue(verb))
	req.Set("name", JsonStringValue(b.Name))
	req.Set("env", vars)
	_, err := b.Client.Call(req)
	return err
}

// Stop stops the sandbox.
func (b *Sandbox) Stop(force bool) error {
	req := JsonObjectValue()
	req.Set("type", JsonStringValue("stop"))
	req.Set("name", JsonStringValue(b.Name))
	req.Set("force", JsonBoolValue(force))
	_, err := b.Client.Call(req)
	return err
}

// Kill kills the sandbox.
func (b *Sandbox) Kill() error {
	req := JsonObjectValue()
	req.Set("type", JsonStringValue("kill"))
	req.Set("name", JsonStringValue(b.Name))
	_, err := b.Client.Call(req)
	return err
}

// Remove removes the sandbox.
func (b *Sandbox) Remove(force bool) error {
	req := JsonObjectValue()
	req.Set("type", JsonStringValue("remove"))
	req.Set("name", JsonStringValue(b.Name))
	req.Set("force", JsonBoolValue(force))
	_, err := b.Client.Call(req)
	return err
}

// Pause pauses the sandbox.
func (b *Sandbox) Pause() error {
	req := JsonObjectValue()
	req.Set("type", JsonStringValue("pause"))
	req.Set("name", JsonStringValue(b.Name))
	_, err := b.Client.Call(req)
	return err
}

// Resume resumes the sandbox.
func (b *Sandbox) Resume() error {
	req := JsonObjectValue()
	req.Set("type", JsonStringValue("resume"))
	req.Set("name", JsonStringValue(b.Name))
	_, err := b.Client.Call(req)
	return err
}

// Touch refreshes the sandbox's idle timer.
func (b *Sandbox) Touch() error {
	req := JsonObjectValue()
	req.Set("type", JsonStringValue("touch"))
	req.Set("name", JsonStringValue(b.Name))
	_, err := b.Client.Call(req)
	return err
}

// Drain drains the sandbox.
func (b *Sandbox) Drain() error {
	req := JsonObjectValue()
	req.Set("type", JsonStringValue("drain"))
	req.Set("name", JsonStringValue(b.Name))
	_, err := b.Client.Call(req)
	return err
}

// Modify applies a modification spec to the live sandbox.
func (b *Sandbox) Modify(spec JsonValue) error {
	req := JsonObjectValue()
	req.Set("type", JsonStringValue("modify"))
	req.Set("name", JsonStringValue(b.Name))
	req.Set("spec", spec)
	_, err := b.Client.Call(req)
	return err
}

// WaitResult is the outcome of a blocking wait: the exit code, the wall-clock
// time the sandbox exited (ms since epoch), and the terminal lifecycle state.
type WaitResult struct {
	ExitCode   int
	ExitedAtMs uint64
	State      string
}

// Wait blocks until the sandbox reaches a terminal state, returning the exit
// code, exit timestamp, and state. A nil timeoutSecs waits indefinitely; a
// non-nil value bounds the wait. An error response is surfaced as an error.
func (b *Sandbox) Wait(timeoutSecs *float64) (WaitResult, error) {
	req := JsonObjectValue()
	req.Set("type", JsonStringValue("wait"))
	req.Set("name", JsonStringValue(b.Name))
	if timeoutSecs != nil {
		// The wire carries whole seconds; never wait shorter than asked.
		req.Set("timeout_secs", JsonNumberValue(math.Ceil(*timeoutSecs)))
	}
	resp, err := b.Client.Call(req)
	if err != nil {
		return WaitResult{}, err
	}
	code, _ := resp.Int("exit_code")
	at, _ := resp.Int("exited_at_ms")
	state, _ := resp.Str("state")
	return WaitResult{ExitCode: int(code), ExitedAtMs: uint64(at), State: state}, nil
}

// KillWith kills the sandbox with the given signal.
func (b *Sandbox) KillWith(signal int) error {
	req := JsonObjectValue()
	req.Set("type", JsonStringValue("kill"))
	req.Set("name", JsonStringValue(b.Name))
	req.Set("signal", JsonIntValue(int64(signal)))
	_, err := b.Client.Call(req)
	return err
}

// Restart re-boots the sandbox.
func (b *Sandbox) Restart() error {
	req := JsonObjectValue()
	req.Set("type", JsonStringValue("restart"))
	req.Set("name", JsonStringValue(b.Name))
	_, err := b.Client.Call(req)
	return err
}

// RestartWithEnv is Restart of a stopped sandbox, with env as in StartWithEnv.
func (b *Sandbox) RestartWithEnv(env map[string]string) error {
	return b.startWithEnv("restart", env)
}

// WaitUntilStopped polls the sandbox state until it is stopped.
func (b *Sandbox) WaitUntilStopped(timeoutSecs float64) (string, error) {
	res, err := b.Wait(&timeoutSecs)
	if err != nil {
		return "", err
	}
	return res.State, nil
}

// Exec runs a buffered command and returns the exec result.
func (b *Sandbox) Exec(command string, args []string) (JsonValue, error) {
	req := JsonObjectValue()
	req.Set("type", JsonStringValue("exec"))
	req.Set("name", JsonStringValue(b.Name))
	req.Set("command", JsonStringValue(command))
	argsArr := JsonArrayValue()
	for _, a := range args {
		argsArr.Append(JsonStringValue(a))
	}
	req.Set("args", argsArr)
	return b.Client.Call(req)
}

// ExecWith runs a buffered command from a request object.
func (b *Sandbox) ExecWith(request JsonValue) (JsonValue, error) {
	req := request
	req.Set("type", JsonStringValue("exec"))
	req.Set("name", JsonStringValue(b.Name))
	if !req.Has("args") {
		req.Set("args", JsonArrayValue())
	}
	return b.Client.Call(req)
}

// Shell runs a shell script and returns the buffered result.
func (b *Sandbox) Shell(script string) (JsonValue, error) {
	req := JsonObjectValue()
	req.Set("type", JsonStringValue("shell"))
	req.Set("name", JsonStringValue(b.Name))
	req.Set("script", JsonStringValue(script))
	return b.Client.Call(req)
}

// ExecStream streams a command's output to onEvent until the exit event,
// returning the exit code.
func (b *Sandbox) ExecStream(request JsonValue, onEvent func(JsonValue)) (int, error) {
	req := request
	req.Set("type", JsonStringValue("exec_stream"))
	req.Set("name", JsonStringValue(b.Name))
	if !req.Has("args") {
		req.Set("args", JsonArrayValue())
	}
	conn := NewConn(b.Client.Socket)
	err := conn.Open()
	if err != nil {
		return -1, err
	}
	code := -1
	serr := conn.Send(req)
	if serr == nil {
		ack, aerr := conn.Recv()
		if aerr != nil {
			err = aerr
		} else if ackType(ack) == "error" {
			err = errorFrom(ack)
		} else {
			for {
				resp, rerr := conn.nextFrame()
				if rerr != nil {
					err = rerr
					break
				}
				if ackType(resp) != "guest" {
					continue
				}
				ev, _ := resp.Str("event")
				if ev == "exit" {
					codeVal, _ := resp.Int("code")
					code = int(codeVal)
					onEvent(resp)
					break
				}
				if ev == "error" {
					onEvent(resp)
					msg, _ := resp.Str("message")
					err = &NanosbError{Code: "internal", Message: msg}
					break
				}
				onEvent(resp)
			}
		}
	} else {
		err = serr
	}
	conn.Close()
	return code, err
}

// ShellStream streams a shell script's output to onEvent.
func (b *Sandbox) ShellStream(script string, onEvent func(JsonValue)) (int, error) {
	req := JsonObjectValue()
	req.Set("command", JsonStringValue(script))
	req.Set("shell", JsonBoolValue(true))
	return b.ExecStream(req, onEvent)
}

// Attach attaches to the sandbox console, delivering guest events to onEvent
// until the exit/error event.
func (b *Sandbox) Attach(onEvent func(JsonValue)) error {
	conn := NewConn(b.Client.Socket)
	err := conn.Open()
	if err != nil {
		return err
	}
	req := JsonObjectValue()
	req.Set("type", JsonStringValue("attach"))
	req.Set("name", JsonStringValue(b.Name))
	serr := conn.Send(req)
	if serr == nil {
		ack, aerr := conn.Recv()
		if aerr != nil {
			err = aerr
		} else if ackType(ack) == "error" {
			err = errorFrom(ack)
		} else {
			for {
				resp, rerr := conn.nextFrame()
				if rerr != nil {
					err = rerr
					break
				}
				if ackType(resp) != "guest" {
					continue
				}
				onEvent(resp)
				ev, _ := resp.Str("event")
				if ev == "exit" || ev == "error" {
					break
				}
			}
		}
	} else {
		err = serr
	}
	conn.Close()
	return err
}

// AttachSession opens a live attach session for driving console input/resize
// and reading guest events on the same connection.
func (b *Sandbox) AttachSession() (*AttachSession, error) {
	conn := NewConn(b.Client.Socket)
	err := conn.Open()
	if err != nil {
		return nil, err
	}
	req := JsonObjectValue()
	req.Set("type", JsonStringValue("attach"))
	req.Set("name", JsonStringValue(b.Name))
	serr := conn.Send(req)
	if serr != nil {
		conn.Close()
		return nil, serr
	}
	ack, aerr := conn.Recv()
	if aerr != nil {
		conn.Close()
		return nil, aerr
	}
	if ackType(ack) == "error" {
		conn.Close()
		return nil, errorFrom(ack)
	}
	return &AttachSession{Conn: conn}, nil
}

// Metrics returns a resource usage snapshot.
func (b *Sandbox) Metrics() (JsonValue, error) {
	req := JsonObjectValue()
	req.Set("type", JsonStringValue("metrics"))
	req.Set("name", JsonStringValue(b.Name))
	return b.Client.Call(req)
}

// MetricsStream streams metrics samples to onEvent until the done event.
func (b *Sandbox) MetricsStream(intervalMs int, onEvent func(JsonValue)) error {
	req := JsonObjectValue()
	req.Set("type", JsonStringValue("metrics_stream"))
	req.Set("name", JsonStringValue(b.Name))
	if intervalMs > 0 {
		req.Set("interval_ms", JsonIntValue(int64(intervalMs)))
	}
	return b.streamEvents(req, "metrics", onEvent)
}

// Logs returns buffered log lines.
func (b *Sandbox) Logs(tail int) ([]JsonValue, error) {
	return b.LogsWith(tail, -1, "")
}

// LogsWith returns buffered log lines with tail/cursor/source filters.
func (b *Sandbox) LogsWith(tail, cursor int, source string) ([]JsonValue, error) {
	req := JsonObjectValue()
	req.Set("type", JsonStringValue("logs"))
	req.Set("name", JsonStringValue(b.Name))
	req.Set("follow", JsonBoolValue(false))
	if tail > 0 {
		req.Set("tail", JsonIntValue(int64(tail)))
	}
	if cursor >= 0 {
		req.Set("cursor", JsonIntValue(int64(cursor)))
	}
	if source != "" {
		req.Set("source", JsonStringValue(source))
	}
	resp, err := b.Client.Call(req)
	if err != nil {
		return nil, err
	}
	lines, _ := resp.GetArr("lines")
	return lines, nil
}

// LogsFollow streams log lines to onLine until the done event.
func (b *Sandbox) LogsFollow(onLine func(JsonValue), tail int) error {
	return b.LogsFollowWith(onLine, tail, -1, "")
}

// LogsFollowWith streams log lines with tail/cursor/source filters.
func (b *Sandbox) LogsFollowWith(onLine func(JsonValue), tail, cursor int, source string) error {
	req := JsonObjectValue()
	req.Set("type", JsonStringValue("logs"))
	req.Set("name", JsonStringValue(b.Name))
	req.Set("follow", JsonBoolValue(true))
	if tail > 0 {
		req.Set("tail", JsonIntValue(int64(tail)))
	}
	if cursor >= 0 {
		req.Set("cursor", JsonIntValue(int64(cursor)))
	}
	if source != "" {
		req.Set("source", JsonStringValue(source))
	}
	return b.streamEvents(req, "log", onLine)
}

// streamEvents drives a generic event stream: opening ack, then event frames
// until the done frame, delivering matching events to onEvent.
func (b *Sandbox) streamEvents(req JsonValue, eventName string, onEvent func(JsonValue)) error {
	conn := NewConn(b.Client.Socket)
	err := conn.Open()
	if err != nil {
		return err
	}
	serr := conn.Send(req)
	if serr == nil {
		ack, aerr := conn.Recv()
		if aerr != nil {
			err = aerr
		} else if ackType(ack) == "error" {
			err = errorFrom(ack)
		} else {
			for {
				resp, rerr := conn.nextFrame()
				if rerr != nil {
					err = rerr
					break
				}
				if ackType(resp) != "event" {
					continue
				}
				ev, _ := resp.Str("event")
				if ev == "done" {
					break
				}
				if ev == eventName {
					onEvent(resp)
				}
			}
		}
	} else {
		err = serr
	}
	conn.Close()
	return err
}

// AttachSession is a live attach session: drive console input/resize and read
// guest events on the same connection. ReadEvents returns a null value once
// the stream ends.
//
// One goroutine can read while another writes. Whoever waits reads the
// connection, one at a time, and hands each frame to where it belongs.
type AttachSession struct {
	Conn *Conn

	typing  sync.Mutex // held for a whole input: no other comes between its frames
	sending sync.Mutex // requests go out in the order they are counted
	mu      sync.Mutex // guards everything below
	changed *sync.Cond // a frame has come, or the connection can be read
	reading bool       // someone reads the connection
	pending []JsonValue
	ended   bool
	sent    int // requests sent
	acked   int // requests acked (acks come in request order)
	// failure is the error frame that ended the stream, until it is returned:
	// by the request that waited for its ack, else by ReadEvents.
	failure        error
	answersRequest bool
}

// SendInput writes bytes to the guest console.
func (s *AttachSession) SendInput(data []byte) error {
	s.typing.Lock()
	defer s.typing.Unlock()
	for {
		n := inputFrame(data)
		req := JsonObjectValue()
		req.Set("type", JsonStringValue("attach_input"))
		req.Set("data", JsonStringValue(string(data[:n])))
		if err := s.control(req); err != nil {
			return err
		}
		if data = data[n:]; len(data) == 0 {
			return nil
		}
	}
}

// inputChunk is the most text of one attach_input frame: the helper refuses a
// frame that is too long.
const inputChunk = 64 * 1024

// inputFrame returns how much of data goes in the next frame. No character is
// cut.
func inputFrame(data []byte) int {
	if len(data) <= inputChunk {
		return len(data)
	}
	for n := inputChunk; n > inputChunk-utf8.UTFMax; n-- {
		if utf8.RuneStart(data[n]) {
			return n
		}
	}
	return inputChunk // no text
}

// Resize resizes the guest console.
func (s *AttachSession) Resize(cols, rows int) error {
	req := JsonObjectValue()
	req.Set("type", JsonStringValue("attach_resize"))
	req.Set("cols", JsonIntValue(int64(cols)))
	req.Set("rows", JsonIntValue(int64(rows)))
	return s.control(req)
}

// control sends a request and waits for its ack. The helper sends console
// output whenever there is some, so also before the ack: it is kept for
// ReadEvents.
func (s *AttachSession) control(req JsonValue) error {
	request, err := s.sendRequest(req)
	if err != nil {
		return err
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if err := s.await(func() bool { return s.acked >= request }); err != nil {
		return err
	}
	if s.acked >= request {
		return nil
	}
	if s.failure != nil && s.answersRequest {
		return s.takeFailure()
	}
	return errAttachEnded
}

var errAttachEnded = &NanosbError{Code: "transport", Message: "attach stream ended before the ack"}

// sendRequest sends a request and returns its number.
func (s *AttachSession) sendRequest(req JsonValue) (int, error) {
	s.sending.Lock()
	defer s.sending.Unlock()
	s.mu.Lock()
	ended := s.ended
	if !ended {
		s.sent++
	}
	request := s.sent
	s.mu.Unlock()
	if ended {
		return 0, errAttachEnded
	}
	if err := s.Conn.Send(req); err != nil {
		s.mu.Lock()
		defer s.mu.Unlock()
		// A helper that hung up may have said why: that is read first, by
		// whoever reads.
		if hungUp(err) {
			_ = s.awaitUntil(func() bool { return false }, time.Now().Add(hangUpWait))
		}
		s.sent--
		if s.failure != nil && s.answersRequest {
			return 0, s.takeFailure()
		}
		return 0, err
	}
	return request, nil
}

// await waits until done or the end of the stream, reading the connection
// while nobody else does. Called with mu held.
func (s *AttachSession) await(done func() bool) error {
	return s.awaitUntil(done, time.Time{})
}

// hangUpWait is how long what the helper said before it hung up is waited for:
// it is there already, or never comes.
const hangUpWait = time.Second

// awaitUntil is await with a limit, if there is one.
func (s *AttachSession) awaitUntil(done func() bool, limit time.Time) error {
	if s.changed == nil {
		s.changed = sync.NewCond(&s.mu)
	}
	if !limit.IsZero() {
		wake := time.AfterFunc(time.Until(limit), func() {
			// (The lock: not between the look at the clock and the wait.)
			s.mu.Lock()
			defer s.mu.Unlock()
			s.changed.Broadcast()
		})
		defer wake.Stop()
	}
	for !done() && !s.ended {
		if !limit.IsZero() && !time.Now().Before(limit) {
			return os.ErrDeadlineExceeded
		}
		if s.reading {
			s.changed.Wait()
			continue
		}
		s.reading = true
		s.mu.Unlock()
		if !limit.IsZero() {
			s.Conn.Sock.SetReadDeadline(limit)
		}
		frame, err := s.Conn.Recv()
		if !limit.IsZero() {
			s.Conn.Sock.SetReadDeadline(time.Time{})
		}
		s.mu.Lock()
		s.reading = false
		s.changed.Broadcast()
		if err != nil {
			return err
		}
		s.take(frame)
	}
	return nil
}

// take keeps one frame. Called with mu held.
func (s *AttachSession) take(frame JsonValue) {
	switch ackType(frame) {
	case "ok":
		s.acked++
	case "error":
		s.ended = true
		s.failure = errorFrom(frame)
		s.answersRequest = s.sent > s.acked
	case "guest":
		if IsTerminalFrame(frame) {
			s.ended = true
		} else {
			s.pending = append(s.pending, frame)
		}
	}
}

func (s *AttachSession) takeFailure() error {
	err := s.failure
	s.failure = nil
	return err
}

// ReadEvents returns the next guest event, or a null value at stream end.
func (s *AttachSession) ReadEvents() (JsonValue, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	if err := s.await(func() bool { return len(s.pending) > 0 }); err != nil {
		return JsonNullValue(), err
	}
	if len(s.pending) > 0 {
		ev := s.pending[0]
		s.pending = s.pending[1:]
		return ev, nil
	}
	if s.failure != nil && !s.answersRequest {
		return JsonNullValue(), s.takeFailure()
	}
	return JsonNullValue(), nil
}

// Close closes the attach session connection.
func (s *AttachSession) Close() {
	s.Conn.Close()
}

func ackType(v JsonValue) string {
	t, _ := v.Str("type")
	return t
}

func errorFrom(v JsonValue) error {
	code, _ := v.Str("code")
	msg, _ := v.Str("message")
	if code == "" {
		code = "internal"
	}
	return &NanosbError{Code: code, Message: msg}
}
