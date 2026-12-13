# frozen_string_literal: true

# Windows endpoint unit tests that run on every OS: the pipe-name mapping
# (all of sdk/conformance/windows-endpoint-vectors.json), relative-path
# resolution, the Unicode lowercase rules, and the decision of the server
# identity check (docs/protocol/protocol.md section 2.1).

require "minitest/autorun"
require "json"

$LOAD_PATH.unshift(File.expand_path("../lib", __dir__))
require "nanosandbox"

class WinPipeNameTest < Minitest::Test
  W = Nanosandbox::WinPipe
  VECTORS_FILE = File.expand_path("../../conformance/windows-endpoint-vectors.json", __dir__)

  def vectors
    JSON.parse(File.read(VECTORS_FILE, mode: "rb").force_encoding(Encoding::UTF_8))["vectors"]
  end

  def test_all_vectors
    list = vectors
    assert_operator list.length, :>=, 15
    list.each do |v|
      assert_equal v["normalized"], W.normalize_endpoint_path(v["path"]), "normalized #{v['path']}"
      assert_equal v["pipe"], W.pipe_name(v["path"]), "pipe #{v['path']}"
    end
  end

  def test_vectors_in_other_encodings_and_pathname
    require "pathname"
    v = vectors.first
    assert_equal v["pipe"], W.pipe_name(Pathname.new(v["path"]))
    assert_equal v["pipe"], W.pipe_name(v["path"].dup.force_encoding(Encoding::BINARY))
    latin = "D:\\Donn\u00E9es\\helper.sock"
    assert_equal W.pipe_name(latin), W.pipe_name(latin.encode(Encoding::ISO_8859_1))
  end

  def test_reference_pipes
    assert_equal "\\\\.\\pipe\\nanosb-535010f17aeef87b",
                 W.pipe_name("C:\\Users\\alice\\.nanosandbox\\helper.sock")
    assert_equal "\\\\.\\pipe\\nanosb-c8d731b7e0d01b9d",
                 W.pipe_name("\\\\?\\UNC\\fileserver\\share\\nanosb\\helper.sock")
  end

  def test_absolute
    assert W.absolute?("C:\\x")
    assert W.absolute?("c:/x")
    assert W.absolute?("\\\\server\\share\\x")
    assert W.absolute?("//server/share/x")
    assert W.absolute?("\\\\?\\C:\\x")
    assert W.absolute?("\\\\.\\pipe\\x")
    refute W.absolute?("helper.sock")
    refute W.absolute?(".\\x")
    refute W.absolute?("\\x")
    refute W.absolute?("C:x")
    refute W.absolute?("/tmp/x")
  end

  def test_relative_paths_resolve_against_cwd
    cwd = "C:\\Users\\alice\\.nanosandbox"
    expected = W.pipe_name("C:\\Users\\alice\\.nanosandbox\\helper.sock")
    assert_equal expected, W.pipe_name("helper.sock", cwd)
    assert_equal expected, W.pipe_name(".\\helper.sock", cwd)
    assert_equal expected, W.pipe_name("sub\\..\\helper.sock", cwd)
    assert_equal expected, W.pipe_name("C:helper.sock", cwd)
    assert_equal expected, W.pipe_name("\\Users\\alice\\.nanosandbox\\helper.sock", cwd)
    assert_equal expected, W.pipe_name("helper.sock", "C:/Users/alice/.nanosandbox/")
    assert_equal W.pipe_name("D:\\helper.sock"), W.pipe_name("D:helper.sock", cwd)
    assert_equal W.pipe_name("\\\\srv\\share\\helper.sock"),
                 W.pipe_name("\\helper.sock", "\\\\srv\\share\\dir")
    assert_equal "c:\\helper.sock", W.normalize_endpoint_path("..\\..\\..\\..\\helper.sock", cwd)
  end

  def test_absolute_paths_are_not_collapsed
    assert_equal "c:\\a\\..\\b\\.\\helper.sock", W.normalize_endpoint_path("C:\\a\\..\\b\\.\\helper.sock")
  end

  def test_unicode_downcase
    assert_equal "i\u0307stanbul", W.unicode_downcase("\u0130STANBUL")
    assert_equal "\u03BF\u03B4\u03BF\u03C2", W.unicode_downcase("\u039F\u0394\u039F\u03A3")
    assert_equal "\u03C3", W.unicode_downcase("\u03A3")
    assert_equal "\u03C3\u03BF\u03C6\u03BF\u03C3.sock", W.unicode_downcase("\u03A3\u039F\u03A6\u039F\u03A3.sock")
    assert_equal "\u03BF\u03C2.", W.unicode_downcase("\u039F\u03A3.")
    assert_equal "a\u03C2'", W.unicode_downcase("A\u03A3'")      # ' is case-ignorable
    assert_equal "a'\u03C2", W.unicode_downcase("A'\u03A3")      # skipped before, too
    assert_equal "a\u03C3'b", W.unicode_downcase("A\u03A3'B")    # followed by a cased letter
    assert_equal "\u03C3\u03C2", W.unicode_downcase("\u03A3\u03A3")
    assert_equal "stra\u00DFe", W.unicode_downcase("STRA\u00DFE")
  end
end

class WinPipeJudgeTest < Minitest::Test
  W = Nanosandbox::WinPipe
  PIPE = "\\\\.\\pipe\\nanosb-0000000000000000"
  EQ = ->(a, b) { a == b }

  def never
    -> { flunk "owner must not be consulted" }
  end

  def test_same_token_user_accepts
    assert W.judge_server(:me, :me, nil, never, PIPE, EQ)
  end

  def test_other_token_user_rejects_without_owner_lookup
    err = assert_raises(Errno::EACCES) { W.judge_server(:me, :other, nil, never, PIPE, EQ) }
    assert_includes err.message, PIPE
    assert_includes err.message, "another user"
  end

  def test_access_denied_falls_back_to_owner
    denied = W::Win32Error.new("OpenProcess", W::ERROR_ACCESS_DENIED)
    assert W.judge_server(:me, nil, denied, -> { :me }, PIPE, EQ)
    assert W.judge_server(:me, nil, W::ERROR_ACCESS_DENIED, -> { :me }, PIPE, EQ)
    err = assert_raises(Errno::EACCES) { W.judge_server(:me, nil, denied, -> { :other }, PIPE, EQ) }
    assert_includes err.message, PIPE
  end

  def test_owner_lookup_failure_rejects
    denied = W::Win32Error.new("OpenProcess", W::ERROR_ACCESS_DENIED)
    failing = -> { raise W::Win32Error.new("GetSecurityInfo", 1) }
    err = assert_raises(Errno::EACCES) { W.judge_server(:me, nil, denied, failing, PIPE, EQ) }
    assert_includes err.message, PIPE
    assert_includes err.message, "cannot verify"
  end

  def test_other_errors_reject
    [W::Win32Error.new("GetNamedPipeServerProcessId", 87), 6, W::ERROR_PIPE_BUSY].each do |e|
      err = assert_raises(Errno::EACCES) { W.judge_server(:me, :me, e, never, PIPE, EQ) }
      assert_includes err.message, PIPE
    end
  end
end

# PipeStream's buffering, EOF/timeout mapping, write chunking and handle
# accounting, against a scripted stand-in for the Win32 layer (the real one
# needs Windows; this logic runs on every OS).
class PipeStreamLogicTest < Minitest::Test
  W = Nanosandbox::WinPipe

  class ScriptedApi
    attr_reader :writes, :closed_handles, :cancelled

    def initialize(reads)
      @reads = reads
      @writes = []
      @closed_handles = []
      @cancelled = []
    end

    def zeroed(size)
      mem = Fiddle::Pointer.malloc(size, Fiddle::RUBY_FREE)
      mem[0, size] = "\0" * size
      mem
    end

    # Each scripted read: a String (data), or [bytes, error, state].
    def read(_handle, mem, len, _timeout, _stop)
      item = @reads.shift
      return [0, W::ERROR_BROKEN_PIPE, :failed] if item.nil?
      return item if item.is_a?(Array)

      raise "scripted chunk larger than the buffer" if item.bytesize > len

      mem[0, item.bytesize] = item
      [item.bytesize, 0, :done]
    end

    def write(_handle, mem, len, _timeout, _stop)
      @writes << mem[0, len]
      [len, 0, :done]
    end

    def cancel_io(handle)
      @cancelled << handle
    end

    def close_handle(handle)
      @closed_handles << handle
    end
  end

  def setup
    require "fiddle"
  rescue LoadError
    skip "fiddle is not available"
  end

  def stream(reads)
    api = ScriptedApi.new(reads)
    [W::PipeStream.new(42, "\\\\.\\pipe\\nanosb-test", api), api]
  end

  def test_gets_joins_and_splits_chunks
    s, = stream(["ab", "c\nd", "\n{\"x\":\"é\"}\n"])
    assert_equal "abc\n", s.gets
    assert_equal "d\n", s.gets
    line = s.gets
    assert_equal Encoding::UTF_8, line.encoding
    assert_equal "é", JSON.parse(line)["x"]
    assert_nil s.gets
    assert_nil s.gets
  end

  def test_partial_line_at_eof
    s, = stream(["tail", [0, 0, :done]])
    assert_equal "tail", s.gets
    assert_nil s.gets
    assert_raises(EOFError) { s.readline }
  end

  def test_eof_errors_end_the_stream
    [W::ERROR_BROKEN_PIPE, W::ERROR_PIPE_NOT_CONNECTED, W::ERROR_NO_DATA].each do |code|
      s, = stream([[0, code, :done]])
      assert_nil s.gets
    end
  end

  def test_wait_readable_timeout_keeps_stream_usable
    s, = stream([[0, W::ERROR_OPERATION_ABORTED, :timeout], "late\n"])
    assert_nil s.wait_readable(0.01)
    assert_same s, s.wait_readable(1)
    assert_same s, s.wait_readable(1) # buffered data: no read
    assert_equal "late\n", s.gets
  end

  def test_cancelled_read_with_data_keeps_the_data
    s, api = stream([])
    api.define_singleton_method(:read) do |_h, mem, _len, _t, _stop|
      mem[0, 3] = "ok\n"
      [3, W::ERROR_OPERATION_ABORTED, :timeout]
    end
    assert_same s, s.wait_readable(0.01)
    assert_equal "ok\n", s.gets
  end

  def test_interrupted_read_is_not_eof
    s, = stream([[0, W::ERROR_OPERATION_ABORTED, :interrupted], "x\n"])
    assert_same s, s.wait_readable(1)
    assert_equal "x\n", s.gets
  end

  # Thread#raise (and Timeout) during a read is deferred until the read has
  # completed, so no data is lost and no buffer is freed under the kernel.
  def test_thread_raise_is_deferred_until_the_read_completes
    s, api = stream([])
    api.define_singleton_method(:read) do |_h, mem, _len, _t, _stop|
      sleep 0.3
      mem[0, 2] = "x\n"
      [2, 0, :done]
    end
    reader = Thread.new do
      Thread.current.report_on_exception = false
      s.gets
    end
    sleep 0.1
    reader.raise(RuntimeError, "boom")
    started = Time.now
    assert_raises(RuntimeError) { reader.join }
    assert_operator Time.now - started, :>=, 0.1
    api.singleton_class.send(:remove_method, :read) # back to the script (empty: EOF)
    assert_equal "x\n", s.gets
  end

  def test_unexpected_read_error_raises
    s, = stream([[0, 87, :done]])
    err = assert_raises(W::Win32Error) { s.gets }
    assert_equal 87, err.code
  end

  def test_write_is_chunked_and_complete
    s, api = stream([])
    data = "x" * (150 * 1024)
    assert_equal data.bytesize + 1, s.write(data, "\n", "")
    assert(api.writes.all? { |w| w.bytesize <= W::PIPE_BUFFER })
    assert_equal data + "\n", api.writes.join
    assert_same s, (s << "y")
  end

  def test_write_to_closed_peer_is_epipe
    s, api = stream([])
    api.define_singleton_method(:write) { |*_| [0, W::ERROR_NO_DATA, :failed] }
    assert_raises(Errno::EPIPE) { s.write("a") }
  end

  def test_close_releases_handle_once
    s, api = stream(["a\n"])
    refute s.closed?
    s.close
    s.close
    assert s.closed?
    assert_equal [42], api.closed_handles
    assert_empty api.cancelled
    assert_nil s.gets
    assert_raises(IOError) { s.write("x") }
  end

  def test_close_during_read_cancels_and_reader_closes_handle
    s, api = stream([])
    api.define_singleton_method(:read) do |_h, _mem, _len, _t, _stop|
      s.close # another thread closing while this read is in flight
      [0, W::ERROR_OPERATION_ABORTED, :done]
    end
    assert_nil s.gets
    assert_equal [42], api.cancelled
    assert_equal [42], api.closed_handles
  end
end
