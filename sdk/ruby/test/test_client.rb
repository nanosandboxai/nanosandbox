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

include Nanosandbox

class FakeHelper
  attr_reader :path, :requests
  attr_accessor :protocol

  def initialize
    @dir = Dir.mktmpdir("nanosb-rb-")
    @path = File.join(@dir, "helper.sock")
    # Windows: a named pipe + endpoint file, like nanosb-runtime serves.
    @server = Nanosandbox.windows? ? WinPipe::Listener.new(@path) : UNIXServer.new(@path)
    @protocol = PROTOCOL_MAX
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

  def close
    @stop = true
    @server.close
    FileUtils.remove_entry(@dir) if File.directory?(@dir)
  rescue IOError
    nil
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
                     "capabilities" => %w[lifecycle exec fs logs metrics]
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

  # A console that prints each input before it is acked and, for every third
  # input, once more after. "exit" ends it.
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
      elsif req["type"] == "attach_input"
        answer = out + ok
        answer += out if (n % 3).zero?
        n += 1
      end
      conn.write(answer)
    end
  rescue IOError, SystemCallError
    nil
  ensure
    conn.close
  end

  def test_reads_and_writes_at_the_same_time
    dir = Dir.mktmpdir("nanosb-rb-")
    path = File.join(dir, "helper.sock")
    server = Nanosandbox.windows? ? WinPipe::Listener.new(path) : UNIXServer.new(path)
    Thread.new do
      loop { Thread.new(server.accept) { |c| echo_console(c) } }
    rescue IOError, SystemCallError
      nil
    end
    session = SandboxClient.connect(path).sandbox("a").attach_session
    writer = Thread.new do
      INPUTS.times do |i|
        session.send_input(i.to_s)
        session.resize(80, 24) if (i % 10).zero?
      end
      session.send_input("exit")
    end
    reader = Thread.new do
      got = []
      while (ev = session.read_events)
        got << ev["data"]
      end
      got
    end
    [writer, reader].each { |t| t.report_on_exception = false }
    Timeout.timeout(30) { [writer, reader].each(&:join) }
    want = Array.new(INPUTS) { |i| (i % 3).zero? ? [i.to_s] * 2 : [i.to_s] }.flatten
    assert want == reader.value, "the output is not whole or not in order"
  ensure
    [writer, reader].compact.each(&:kill)
    session&.close
    server&.close
    FileUtils.remove_entry(dir)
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
end