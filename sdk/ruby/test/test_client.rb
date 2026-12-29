# frozen_string_literal: true

# Unit tests for the Ruby SDK using an in-process fake NDJSON helper on a temp
# Unix socket, or on Windows a named pipe served in-process through
# Nanosandbox::WinPipe::Listener (mirrors sdk/python/tests/test_client.py).
#
# Also loads the other unit test files (pipe name, identity check decision,
# runtime lookup, live helper endpoint), so `ruby sdk/ruby/test/test_client.rb`
# runs the whole unit suite on every OS.

require "minitest/autorun"
require "socket"
require "tmpdir"
require "fileutils"
require "json"
require "base64"
require "thread"
require "timeout"

$LOAD_PATH.unshift(File.expand_path("../lib", __dir__))
require "nanosandbox"
require_relative "test_winpipe"
require_relative "test_runtime"
require_relative "test_windows_helper"
require_relative "test_live_support"

include Nanosandbox

class FakeHelper
  attr_reader :path, :requests
  attr_accessor :protocol, :capabilities

  def initialize
    @dir = Dir.mktmpdir("nanosb-rb-")
    @path = File.join(@dir, "helper.sock")
    # Windows: a named pipe + endpoint file, like nanosb-runtime serves.
    @server = Nanosandbox.windows? ? WinPipe::Listener.new(@path) : UNIXServer.new(@path)
    @protocol = PROTOCOL_MAX
    @capabilities = %w[lifecycle exec fs logs metrics]
    @queue = []
    @requests = []
    @lock = Mutex.new
    @stop = false
    @thread = Thread.new { serve }
  end

  def push(obj)
    @lock.synchronize { @queue << JSON.generate(obj) }
  end

  def pop
    @lock.synchronize { @queue.shift }
  end

  def last_request
    @lock.synchronize { @requests.last }
  end

  # Raises what broke the helper itself: a test that failed did so for that.
  def close
    @stop = true
    begin
      @server.close
      FileUtils.remove_entry(@dir) if File.directory?(@dir)
    rescue IOError
      nil
    end
    raise @broken if @broken
  end

  private

  def serve
    loop do
      break if @stop

      conn = begin
        @server.accept
      rescue IOError, Errno::EBADF
        break
      end
      Thread.new(conn) { |c| handle(c) }
    end
  end

  def streaming?(req)
    return true if %w[exec_stream attach metrics_stream].include?(req["type"])

    req["type"] == "logs" && req["follow"]
  end

  def terminal?(line)
    obj = JSON.parse(line)
    return %w[exit error].include?(obj["event"]) if obj["type"] == "guest"
    return obj["event"] == "done" if obj["type"] == "event"

    false
  rescue JSON::ParserError
    false
  end

  def handle(conn)
    while (line = conn.gets)
      req = JSON.parse(line)
      @lock.synchronize { @requests << req }
      if req["type"] == "hello"
        conn.write(JSON.generate(
                     "type" => "hello_ok", "protocol" => @protocol,
                     "helper_version" => "test",
                     "capabilities" => @capabilities || %w[lifecycle exec fs logs metrics]
                   ) + "\n")
        next
      end
      scripted = pop || JSON.generate("type" => "error", "code" => "internal", "message" => "no script")
      conn.write(scripted + "\n")
      next unless streaming?(req) && !terminal?(scripted)

      loop do
        item = pop
        break if item.nil?

        conn.write(item + "\n")
        break if terminal?(item)
      end
    end
  rescue IOError, SystemCallError
    nil # the client has gone
  rescue StandardError => e
    @broken = e
  ensure
    conn.close
  end
end

class AttachTest < Minitest::Test
  OK = { "type" => "ok", "version" => "1" }.freeze
  EXIT = { "type" => "guest", "event" => "exit", "code" => 0 }.freeze

  def setup
    @helper = FakeHelper.new
  end

  def teardown
    @session&.close
    @helper.close
  end

  def stdout(data)
    { "type" => "guest", "event" => "stdout", "data" => data }
  end

  # An attach session whose helper sends `frames` after the ack.
  def attach_with(*frames)
    [OK, *frames].each { |f| @helper.push(f) }
    @session = SandboxClient.connect(@helper.path).sandbox("a").attach_session
  end

  def test_output_before_an_ack_is_kept
    s = attach_with(stdout("one"), stdout("two"), OK, stdout("three"), OK, stdout("four"), EXIT)
    s.send_input("x")
    s.resize(80, 24)
    assert_equal %w[one two three four], Array.new(4) { s.read_events&.fetch("data") }
    assert_nil s.read_events
    assert_nil s.read_events # still the end
  end

  def test_an_end_before_an_ack_is_kept
    s = attach_with(stdout("last"), EXIT)
    err = assert_raises(NanosbError) { s.send_input("x") }
    assert_equal "transport", err.code
    assert_equal "last", s.read_events["data"]
    assert_nil s.read_events
    assert_nil s.read_events
    assert_raises(NanosbError) { s.resize(80, 24) }
  end

  def test_an_error_that_answers_input_is_raised
    s = attach_with(stdout("kept"), "type" => "error", "code" => "io", "message" => "no pty")
    err = assert_raises(NanosbError) { s.resize(80, 24) }
    assert_equal "io", err.code
    assert_equal "kept", s.read_events["data"]
    assert_ended s
  end

  def test_an_error_met_while_reading_ends_the_session
    s = attach_with(stdout("kept"), "type" => "error", "code" => "io", "message" => "gone")
    assert_equal "kept", s.read_events["data"]
    assert_equal "io", assert_raises(NanosbError) { s.read_events }.code
    assert_ended s
  end

  # The helper sends nothing more after an error and keeps the connection
  # open: a further read must not wait for it.
  def assert_ended(session)
    Timeout.timeout(5) { 2.times { assert_nil session.read_events } }
  end
end

# One thread reads an attach session while another writes to it.
class AttachConcurrentTest < Minitest::Test
  INPUTS = 2000
  FAILURE = JSON.generate("type" => "error", "code" => "io", "message" => "gone") + "\n"

  # A console that prints each input before it is acked and, for every third
  # input, once more after. "exit" ends it; "end" and "fail" end it, with an
  # exit or an error, in place of the ack. After a resize to one column it waits
  # until the next input comes in, sends an error and hangs up. After one to two it
  # says half a line.
  def echo_console(conn)
    ok = JSON.generate("type" => "ok", "version" => "1") + "\n"
    n = 0
    while (line = conn.gets)
      req = JSON.parse(line)
      out = JSON.generate("type" => "guest", "event" => "stdout", "data" => req["data"]) + "\n"
      answer = ok
      if req["type"] == "hello"
        answer = JSON.generate("type" => "hello_ok", "protocol" => "1.1.0", "capabilities" => ["exec"]) + "\n"
      elsif req["data"] == "exit"
        answer = ok + JSON.generate("type" => "guest", "event" => "exit", "code" => 0) + "\n"
      elsif req["data"] == "end"
        answer = JSON.generate("type" => "guest", "event" => "exit", "code" => 0) + "\n"
      elsif req["data"] == "fail"
        answer = FAILURE
      elsif req["cols"] == 1
        conn.write(ok)
        conn.wait_readable # the first bytes of an input
        conn.write(FAILURE)
        break
      elsif req["cols"] == 2
        answer = ok + FAILURE[0, 9]
      elsif req["type"] == "attach_input"
        answer = out + ok
        answer += out if (n % 3).zero?
        n += 1
      end
      conn.write(answer)
    end
  rescue IOError, SystemCallError
    nil
  rescue StandardError => e
    @broken = e # before the client sees the end of it
  ensure
    conn.close
  end

  # A server at `path`, and a session of a client on it.
  def serve(path)
    Nanosandbox.windows? ? WinPipe::Listener.new(path) : UNIXServer.new(path)
  end

  def connect(path)
    SandboxClient.connect(path).sandbox("a").attach_session
  end

  def setup
    @broken = nil
    @dir = Dir.mktmpdir("nanosb-rb-")
    path = File.join(@dir, "helper.sock")
    @server = serve(path)
    server = @server
    Thread.new do
      loop { Thread.new(server.accept) { |c| echo_console(c) } }
    rescue IOError, SystemCallError
      nil
    end
    @session = connect(path)
    @threads = []
  end

  def teardown
    @threads.each(&:kill)
    @session.close
    @server.close
    FileUtils.remove_entry(@dir)
    helper_works
  end

  # A fault of the fake helper is what a test fails with, not what came of it.
  def helper_works
    flunk "the fake helper broke: #{@broken.full_message(highlight: false)}" if @broken
  end

  def background(&block)
    thread = Thread.new(&block)
    thread.report_on_exception = false
    @threads << thread
    thread
  end

  # Reads to the end in a thread; its value is the output.
  def reader
    session = @session
    thread = background do
      got = []
      while (ev = session.read_events)
        got << ev["data"]
      end
      got
    end
    sleep 0.1 # it waits for a frame now
    thread
  end

  # The value of `thread`, or what it raised.
  def result(thread)
    Timeout.timeout(30) { thread.value }
  rescue Timeout::Error
    flunk "the session is stuck"
  rescue StandardError => e
    e
  ensure
    helper_works
  end

  def test_close_wakes_a_blocked_reader
    r = reader
    result(background { @session.close })
    assert_kind_of StandardError, result(r)
  end

  def test_the_end_while_reader_and_writer_wait
    r = reader
    assert_equal "transport", result(background { @session.send_input("end") }).code
    assert_equal [], result(r)
  end

  def test_an_error_while_reader_and_writer_wait
    r = reader
    assert_equal "io", result(background { @session.send_input("fail") }).code
    assert_equal [], result(r), "the error was given out twice"
  end

  def test_an_error_during_a_send_that_fails_is_not_lost
    [false, true].each do |reads| # somebody else
      r = reader if reads
      @session.resize(1, 24)
      got = result(background { @session.send_input("x" * (16 << 20)) })
      assert_kind_of NanosbError, got
      assert_equal "io", got.code
      assert_equal [], result(r || background { @session.read_events.to_a }), "the error was given out twice"
      teardown
      setup
    end
  end

  # A send fails, and the connection does not end: with and without somebody who
  # reads. One that fails for another reason fails at once.
  def test_a_reason_that_never_comes_is_not_waited_for
    [[Errno::ETIMEDOUT, 0], [Errno::EPIPE, 0.5]].each do |error, least|
      [false, true].each do |reads|
        r = reader if reads
        @session.instance_variable_get(:@conn).define_singleton_method(:send_msg) { |_| raise error }
        began = Process.clock_gettime(Process::CLOCK_MONOTONIC)
        assert_kind_of error, result(background { @session.send_input("x") })
        took = Process.clock_gettime(Process::CLOCK_MONOTONIC) - began
        assert_includes least..(least + 5), took
        @session.close
        assert_kind_of StandardError, result(r) if reads
        teardown
        setup
      end
    end
  end

  # Nor is the rest of a line, with and without somebody who reads.
  def test_a_reason_that_never_ends_is_not_waited_for
    [false, true].each do |reads|
      reader if reads
      @session.resize(2, 24)
      @session.instance_variable_get(:@conn).define_singleton_method(:send_msg) { |_| raise Errno::EPIPE }
      began = Process.clock_gettime(Process::CLOCK_MONOTONIC)
      assert_kind_of Errno::EPIPE, result(background { @session.send_input("x") })
      assert_operator Process.clock_gettime(Process::CLOCK_MONOTONIC) - began, :<, 5
      teardown
      setup
    end
  end

  # Also with another writer: no frame of it comes between them.
  def test_a_large_input_goes_in_frames
    text = (0...40_000).map { |i| "#{i}\u20ac" }.join
    r = reader
    writers = [background { @session.send_input(text) }, background { 20.times { @session.send_input("other") } }]
    writers.each { |w| refute_kind_of StandardError, result(w) }
    @session.send_input("exit")
    frames = result(r).reject { |d| d == "other" }
    frames = frames.each_with_index.reject { |d, i| i.positive? && d == frames[i - 1] }.map(&:first)
    assert_operator frames.size, :>, 3
    assert_operator frames.map(&:bytesize).max, :<=, 64 * 1024
    assert frames.join == text, "the input is damaged"
  end

  def test_two_writers
    r = reader
    writers = %w[a b].map { |name| background { 500.times { |i| @session.send_input("#{name}#{i}") } } }
    assert_equal [500, 500], (writers.map { |w| result(w) })
    @session.send_input("exit")
    want = %w[a b].flat_map { |name| Array.new(500) { |i| "#{name}#{i}" } }
    assert_equal [], want - result(r)
  end

  def test_reads_and_writes_at_the_same_time
    r = reader
    writer = background do
      INPUTS.times do |i|
        @session.send_input(i.to_s)
        @session.resize(80, 24) if (i % 10).zero?
      end
      @session.send_input("exit")
    end
    assert_equal "ok", result(writer)["type"]
    want = Array.new(INPUTS) { |i| (i % 3).zero? ? [i.to_s] * 2 : [i.to_s] }.flatten
    assert want == result(r), "the output is not whole or not in order"
  end
end

# The same with WinPipe::PipeStream at both ends, off Windows: its own logic over
# sockets that stand in for the pipe's handles. It has fewer methods than a socket.
class AttachOverPipeStreamTest < AttachConcurrentTest
  W = Nanosandbox::WinPipe

  # The calls of the Win32 layer on a socket.
  class SocketApi
    def zeroed(size)
      Fiddle::Pointer.malloc(size, Fiddle::RUBY_FREE)
    end

    def read(sock, mem, len, timeout, stop)
      over(sock, :read, timeout, stop, W::ERROR_BROKEN_PIPE) do
        data = sock.read_nonblock(len)
        mem[0, data.bytesize] = data
        data.bytesize
      end
    end

    def write(sock, mem, len, timeout, stop)
      over(sock, :write, timeout, stop, W::ERROR_NO_DATA) { sock.write_nonblock(mem[0, len]) }
    end

    def over(sock, way, timeout, stop, gone)
      ends = timeout && now + timeout
      loop do
        return [0, W::ERROR_OPERATION_ABORTED, :stopped] if stop.call
        return [0, W::ERROR_OPERATION_ABORTED, :interrupted] if Thread.pending_interrupt?
        return [0, W::ERROR_OPERATION_ABORTED, :timeout] if ends && now > ends

        begin
          way == :read ? IO.select([sock], nil, nil, 0.02) : IO.select(nil, [sock], nil, 0.02)
          return [yield, 0, :done]
        rescue IO::WaitReadable, IO::WaitWritable
          next
        rescue EOFError, SystemCallError
          return [0, gone, :failed]
        end
      end
    end

    def now
      Process.clock_gettime(Process::CLOCK_MONOTONIC)
    end

    def cancel_io(_sock); end

    def close_handle(sock)
      sock.close
    end
  end

  Listener = Struct.new(:server) do
    def accept
      W::PipeStream.new(server.accept, "test", SocketApi.new)
    end

    def close
      server.close
    end
  end

  def setup
    skip "the real pipe is tested" if Nanosandbox.windows?
    begin
      require "fiddle"
    rescue LoadError
      skip "fiddle is not available"
    end
    super
  end

  def teardown
    super if @session
  end

  def serve(path)
    Listener.new(super)
  end

  def connect(path)
    session = super
    conn = session.instance_variable_get(:@conn)
    conn.instance_variable_set(:@sock, W::PipeStream.new(conn.sock, "test", SocketApi.new))
    session
  end
end

class ClientTest < Minitest::Test
  def setup
    @helper = FakeHelper.new
  end

  def teardown
    @helper.close
  end

  def test_handshake_and_capabilities
    client = SandboxClient.connect(@helper.path)
    assert_includes client.capabilities, "lifecycle"
    assert client.supports("exec")
    assert_equal "1.1.0", client.protocol_version
    assert_equal "test", client.helper_version
  end

  def test_long_non_ascii_text_is_kept
    # Whatever a read's size, one half has a character across its end.
    text = "\u00e9" * 60_000 + "a" + "\u00e9" * 60_000
    @helper.push("type" => "fs_content", "content" => text)
    client = SandboxClient.connect(@helper.path)
    assert client.sandbox("a").fs_read_to_string("/tmp/a") == text
  end

  def test_hello_offers_protocol_range
    SandboxClient.connect(@helper.path)
    hello = @helper.requests.find { |r| r["type"] == "hello" }
    assert_equal "1.0.0", hello["protocol_min"]
    assert_equal "1.1.0", hello["protocol_max"]
    assert_equal Nanosandbox::VERSION, hello["sdk_version"]
    assert_equal CLIENT_NAME, hello["client"]
    assert_equal true, hello["accept_unknown_capabilities"]
  end

  def test_unknown_capability_is_tolerated
    @helper.capabilities = %w[lifecycle shared_volumes added_later]
    client = SandboxClient.connect(@helper.path)
    assert client.supports("shared_volumes")
    assert client.supports("lifecycle")
  end

  def test_hello_accepts_1_0_0
    @helper.protocol = "1.0.0"
    client = SandboxClient.connect(@helper.path)
    assert_equal "1.0.0", client.protocol_version
  end

  def test_hello_rejects_unknown_protocol
    %w[2.0.0 1.2.0 0.9.0].each do |version|
      @helper.protocol = version
      err = assert_raises(NanosbError) { SandboxClient.connect(@helper.path) }
      assert_equal "incompatible_version", err.code
      assert_includes err.message, version
    end
  end

  def test_missing_endpoint_is_enoent
    Dir.mktmpdir("nanosb-rb-missing-") do |dir|
      assert_raises(Errno::ENOENT) { SandboxClient.connect(File.join(dir, "helper.sock")) }
    end
  end

  # A blocked read must not stall a write on the same connection (on Windows
  # that is what overlapped I/O is for).
  def test_write_while_another_thread_reads
    @helper.push("type" => "guest", "event" => "stdout", "data" => "x")
    conn = Conn.new(@helper.path)
    begin
      reader = Thread.new { conn.recv }
      sleep 0.3 # let the reader block
      assert reader.alive?
      conn.send_msg("type" => "ping")
      assert reader.join(5), "reader stayed blocked after the write"
      assert_equal "x", reader.value["data"]
    ensure
      conn.close
    end
  end

  def test_close_wakes_blocked_reader
    conn = Conn.new(@helper.path)
    reader = Thread.new do
      begin
        conn.recv
        :returned
      rescue NanosbError, IOError => e
        e.class
      end
    end
    sleep 0.3
    conn.close
    assert reader.join(5), "reader stayed blocked after close"
    refute_equal :returned, reader.value
  end

  def test_wait_readable_times_out_then_sees_data
    @helper.push("type" => "pong", "version" => "1")
    conn = Conn.new(@helper.path)
    begin
      started = Time.now
      refute conn.wait_readable(0.2)
      assert_operator Time.now - started, :>=, 0.15
      conn.send_msg("type" => "ping")
      assert conn.wait_readable(5)
      assert_equal "pong", conn.recv["type"]
    ensure
      conn.close
    end
  end

  def test_large_frame_round_trip
    data = "z" * (300 * 1024)
    @helper.push("type" => "fs_data", "data_base64" => Base64.strict_encode64(data), "eof" => true)
    client = SandboxClient.connect(@helper.path)
    box = client.sandbox("a")
    assert_equal data, box.fs_read("/big")
    @helper.push("type" => "ok", "version" => "1")
    box.fs_write("/big", data)
    req = @helper.requests.reverse.find { |r| r["type"] == "fs_write" }
    assert_equal data, Base64.decode64(req["data_base64"])
  end

  def test_ping
    @helper.push("type" => "pong", "version" => "9")
    client = SandboxClient.connect(@helper.path)
    assert_equal "9", client.ping
  end

  def test_exec
    @helper.push("type" => "exec_result", "exit_code" => 0, "stdout" => "hi\n",
                 "stderr" => "", "duration_ms" => 1)
    client = SandboxClient.connect(@helper.path)
    out = client.sandbox("a").exec("echo", ["hi"])
    assert_equal "hi\n", out["stdout"]
  end

  def test_error_is_typed
    @helper.push("type" => "error", "code" => "not_found", "message" => "nope")
    client = SandboxClient.connect(@helper.path)
    err = assert_raises(NanosbError) { client.get("missing") }
    assert err.is_not_found?
  end

  def test_fs_write_then_read
    @helper.push("type" => "ok", "version" => "1")
    @helper.push("type" => "fs_data", "data_base64" => Base64.strict_encode64("hello"), "eof" => true)
    client = SandboxClient.connect(@helper.path)
    box = client.sandbox("a")
    box.fs_write("/tmp/x", "hello")
    assert_equal "hello", box.fs_read("/tmp/x")
  end

  def test_exec_stream
    @helper.push("type" => "ok", "version" => "1")
    @helper.push("type" => "guest", "event" => "stdout", "data" => "a")
    @helper.push("type" => "guest", "event" => "exit", "code" => 0)
    client = SandboxClient.connect(@helper.path)
    events = []
    code = client.sandbox("a").exec_stream({ "command" => "x" }) { |ev| events << ev }
    assert_equal 0, code
    assert_equal "a", events.first["data"]
  end

  def test_wait_returns_hash
    @helper.push("type" => "wait", "exit_code" => 137, "exited_at_ms" => 1234, "state" => "stopped")
    client = SandboxClient.connect(@helper.path)
    result = client.sandbox("a").wait(30)
    assert_equal 137, result[:exit_code]
    assert_equal 1234, result[:exited_at_ms]
    assert_equal "stopped", result[:state]
  end

  def test_kill_with_sends_signal
    @helper.push("type" => "ok", "version" => "1")
    client = SandboxClient.connect(@helper.path)
    client.sandbox("a").kill_with(15)
    req = @helper.requests.find { |r| r["type"] == "kill" }
    assert_equal 15, req["signal"]
  end

  def test_restart_sends_restart
    @helper.push("type" => "ok", "version" => "1")
    client = SandboxClient.connect(@helper.path)
    client.sandbox("a").restart
    req = @helper.requests.find { |r| r["type"] == "restart" }
    assert_equal "a", req["name"]
  end

  def test_start_sends_the_environment_to_a_helper_that_takes_it
    e = assert_raises(NanosbError) { SandboxClient.connect(@helper.path).sandbox("a").start("K" => "v") }
    assert_equal "unsupported", e.code
    @helper.capabilities = %w[lifecycle start_env]
    sandbox = SandboxClient.connect(@helper.path).sandbox("a")
    %w[start restart].each do |verb|
      @helper.push("type" => "ok", "version" => "1")
      sandbox.public_send(verb, "K" => "v")
      req = @helper.requests.find { |r| r["type"] == verb }
      assert_equal({ "K" => "v" }, req["env"])
    end
  end

  # The helper reads `timeout_secs` as an unsigned integer and refuses 30.0.
  def test_wait_sends_whole_seconds
    client = SandboxClient.connect(@helper.path)
    sent = [
      ->(box) { box.wait_until_stopped },
      ->(box) { box.wait_until_stopped(5) },
      ->(box) { box.wait(0.2) }
    ].map do |call|
      @helper.push("type" => "wait", "exit_code" => 0, "exited_at_ms" => 1, "state" => "stopped")
      call.call(client.sandbox("a"))
      @helper.requests.last["timeout_secs"]
    end
    assert_equal [30, 5, 1], sent
    assert(sent.all? { |secs| secs.is_a?(Integer) }, sent.inspect)
  end

  def test_wait_error_raises
    @helper.push("type" => "error", "code" => "not_found", "message" => "nope")
    client = SandboxClient.connect(@helper.path)
    err = assert_raises(NanosbError) { client.sandbox("a").wait }
    assert err.is_not_found?
  end

  def test_builder
    spec = SandboxBuilder.new("alpine")
                         .with_name("demo")
                         .with_resources(2, 512)
                         .publish_tcp(8080, 80)
                         .with_label("team", "sdk")
                         .build
    assert_equal "demo", spec["name"]
    assert_equal "tcp", spec["network"]["publish"][0]["protocol"]
    assert_equal "sdk", spec["labels"]["team"]
  end

  def test_volume_builder
    assert_equal({ "name" => "data" }, VolumeBuilder.new("data").build)
    assert_equal({ "name" => "data", "dir" => "/tmp/data", "quota_bytes" => 1024 },
                 VolumeBuilder.new("data").with_dir("/tmp/data").volume_quota(1024).build)
  end

  def test_shared_volume_builder
    assert_equal({ "name" => "home", "quota_bytes" => 1 << 30, "managed" => true },
                 VolumeBuilder.shared("home", 1 << 30).build)
  end

  def test_builder_mount_volume
    spec = SandboxBuilder.new("alpine")
                         .mount_volume("home", "/home/developer")
                         .mount_volume("data", "/data", true)
                         .build
    assert_equal [
      { "volume" => "home", "guest_path" => "/home/developer", "readonly" => false },
      { "volume" => "data", "guest_path" => "/data", "readonly" => true }
    ], spec["mounts"]
  end

  def test_host_volume_calls_send_no_sandbox_name
    home = { "type" => "volume", "name" => "home", "used_bytes" => 0, "managed" => true }
    client = SandboxClient.connect(@helper.path)

    spec = VolumeBuilder.shared("home", 1 << 30).build
    @helper.push(home)
    assert_equal home, client.volume_create(spec)
    assert_equal({ "type" => "volume_create", "volume" => spec }, @helper.last_request)

    @helper.push("type" => "volumes", "volumes" => [home])
    assert_equal [home], client.volume_list
    assert_equal({ "type" => "volume_list" }, @helper.last_request)

    @helper.push(home)
    assert_equal home, client.volume_get("home")
    assert_equal({ "type" => "volume_get", "volume" => "home" }, @helper.last_request)

    @helper.push("type" => "ok", "version" => "1")
    client.volume_remove("home")
    assert_equal({ "type" => "volume_remove", "volume" => "home" }, @helper.last_request)
  end

  def test_shared_volume_versions
    v1 = { "id" => "v1", "volume" => "home", "created_at_ms" => 1000, "reason" => "manual", "disk_bytes" => 1 }
    v2 = { "id" => "v2", "volume" => "home", "created_at_ms" => 2000, "reason" => "stop", "disk_bytes" => 1 }
    client = SandboxClient.connect(@helper.path)

    @helper.push({ "type" => "volume_checkpoint" }.merge(v1))
    assert_equal "v1", client.volume_checkpoint("home")["id"]
    assert_equal({ "type" => "volume_checkpoint", "volume" => "home" }, @helper.last_request)

    @helper.push("type" => "volume_checkpoints", "checkpoints" => [v2, v1])
    assert_equal [v2, v1], client.volume_checkpoints("home")
    assert_equal({ "type" => "volume_checkpoints", "volume" => "home" }, @helper.last_request)

    @helper.push("type" => "volume", "name" => "home", "used_bytes" => 0)
    assert_equal "home", client.volume_restore("home", "v1")["name"]
    assert_equal({ "type" => "volume_restore", "volume" => "home", "checkpoint" => "v1" },
                 @helper.last_request)

    @helper.push("type" => "volume", "name" => "home 2", "used_bytes" => 0)
    assert_equal "home 2", client.volume_copy("home", "home 2")["name"]
    assert_equal({ "type" => "volume_copy", "volume" => "home", "new_name" => "home 2" },
                 @helper.last_request)
  end

  def test_restore_of_a_volume_in_use_is_invalid_state
    @helper.push("type" => "error", "code" => "invalid_state", "message" => "in use")
    client = SandboxClient.connect(@helper.path)
    err = assert_raises(NanosbError) { client.volume_restore("home", "v1") }
    assert_equal "invalid_state", err.code
  end
end
