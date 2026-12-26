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

$LOAD_PATH.unshift(File.expand_path("../lib", __dir__))
require "nanosandbox"
require_relative "test_winpipe"
require_relative "test_runtime"
require_relative "test_windows_helper"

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
                     "capabilities" => @capabilities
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
