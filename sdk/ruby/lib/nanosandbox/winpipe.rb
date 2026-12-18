# frozen_string_literal: true

# Windows named-pipe transport (docs/protocol/protocol.md section 2.1).
#
# On Windows an endpoint path (`helper.sock`, the `--socket` of
# `nanosb-runtime serve`, the path printed by `nanosb-conformance`) names a
# named pipe instead of a Unix socket. This file
#
# * maps an endpoint path to its pipe name (`WinPipe.pipe_name`; pure Ruby,
#   usable and tested on every OS),
# * holds the decision of the server identity check (`WinPipe.judge_server`;
#   pure Ruby, tested on every OS),
# * dials the pipe with overlapped I/O through Fiddle (kernel32/advapi32) and
#   checks that the server runs as the same Windows user before any byte is
#   written (`WinPipe.connect`), and
# * wraps the handle in `WinPipe::PipeStream`, an IO-like object with the
#   subset of methods the SDK uses on a Unix socket (`gets`, `write`,
#   `wait_readable`, `close`, `closed?`).
#
# `WinPipe::Listener` is the server side, used by the SDK's own tests (an
# in-process fake helper) on Windows.
#
# Fiddle is loaded lazily, on the first Win32 call: requiring this file on
# macOS/Linux only defines the pure functions.

require "digest"

module Nanosandbox
  module WinPipe
    PIPE_PREFIX = "\\\\.\\pipe\\nanosb-"

    # How long `connect` waits while every pipe instance is busy (spec 2.1).
    CONNECT_BUSY_WAIT_SECS = 5.0

    # Win32 constants.
    GENERIC_READ = 0x80000000
    GENERIC_WRITE = 0x40000000
    OPEN_EXISTING = 3
    FILE_FLAG_OVERLAPPED = 0x40000000
    FILE_FLAG_FIRST_PIPE_INSTANCE = 0x00080000
    SECURITY_SQOS_PRESENT = 0x00100000
    SECURITY_IDENTIFICATION = 0x00010000 # SecurityIdentification << 16
    PIPE_ACCESS_DUPLEX = 0x00000003
    PIPE_TYPE_BYTE = 0x00000000
    PIPE_READMODE_BYTE = 0x00000000
    PIPE_WAIT = 0x00000000
    PIPE_REJECT_REMOTE_CLIENTS = 0x00000008
    PIPE_UNLIMITED_INSTANCES = 255
    PIPE_BUFFER = 64 * 1024
    INFINITE = 0xFFFFFFFF
    WAIT_OBJECT_0 = 0x00000000
    WAIT_TIMEOUT = 0x00000102

    ERROR_FILE_NOT_FOUND = 2
    ERROR_PATH_NOT_FOUND = 3
    ERROR_ACCESS_DENIED = 5
    ERROR_BROKEN_PIPE = 109
    ERROR_PIPE_BUSY = 231
    ERROR_NO_DATA = 232
    ERROR_PIPE_NOT_CONNECTED = 233
    ERROR_PIPE_CONNECTED = 535
    ERROR_OPERATION_ABORTED = 995
    ERROR_IO_PENDING = 997

    PROCESS_QUERY_LIMITED_INFORMATION = 0x1000
    TOKEN_QUERY = 0x0008
    TOKEN_USER_CLASS = 1 # TOKEN_INFORMATION_CLASS::TokenUser
    SE_KERNEL_OBJECT = 6
    OWNER_SECURITY_INFORMATION = 0x00000001

    EOF_ERRORS = [ERROR_BROKEN_PIPE, ERROR_PIPE_NOT_CONNECTED, ERROR_NO_DATA].freeze

    # A failed Win32 call; `code` is the GetLastError value.
    class Win32Error < IOError
      attr_reader :code

      def initialize(what, code)
        @code = code
        super("#{what} failed (Win32 error #{code})")
      end
    end

    # ----------------------------------------------------------------------
    # Pipe name (pure Ruby, every OS)
    # ----------------------------------------------------------------------

    CASED = /\p{Cased}/.freeze
    CASE_IGNORABLE = /\p{Case_Ignorable}/.freeze
    CAPITAL_SIGMA = "\u03A3"

    module_function

    # Endpoint path as a UTF-8 String (Pathname and other encodings accepted;
    # invalid bytes become U+FFFD like Rust's to_string_lossy).
    def path_text(path)
      s = path.respond_to?(:to_path) ? path.to_path : path.to_s
      s = s.dup
      if s.encoding == Encoding::BINARY || s.encoding == Encoding::US_ASCII
        s.force_encoding(Encoding::UTF_8)
      elsif s.encoding != Encoding::UTF_8
        s = s.encode(Encoding::UTF_8, invalid: :replace, undef: :replace, replace: "\uFFFD")
      end
      s.scrub("\uFFFD")
    end

    # Spec 2.1 step 1: after reading `/` as `\`, a path is absolute when it
    # starts with `\\` (UNC, `\\?\`, `\\.\`) or with an ASCII drive letter,
    # `:` and a separator.
    def absolute?(path)
      s = path.tr("/", "\\")
      return true if s.start_with?("\\\\")

      !(s =~ /\A[A-Za-z]:\\/).nil?
    end

    # Resolves a relative path against `cwd` the way GetFullPathNameW does
    # (`helper.sock` joins cwd, `\x` takes the root of cwd, `C:x` joins cwd
    # when it is on drive C, `.`/`..` are collapsed). Pure: works on any OS.
    def full_path(path, cwd)
      s = path.tr("/", "\\")
      base = cwd.tr("/", "\\")
      base_drive = base[/\A[A-Za-z]:/]
      joined =
        if s.start_with?("\\")
          root_of(base) + s.sub(/\A\\+/, "")
        elsif (m = /\A([A-Za-z]):(.*)\z/m.match(s))
          if base_drive && base_drive.casecmp(m[1] + ":").zero?
            base + "\\" + m[2]
          else
            m[1] + ":\\" + m[2]
          end
        else
          base + "\\" + s
        end
      collapse_dots(joined)
    end

    # `C:\`, `\\server\share\` or `\` (the root a path is relative to).
    def root_of(path)
      if (m = /\A\\\\[^\\]+\\[^\\]+\\?/.match(path))
        root = m[0]
        root.end_with?("\\") ? root : root + "\\"
      elsif (m = /\A[A-Za-z]:/.match(path))
        m[0] + "\\"
      else
        "\\"
      end
    end

    def collapse_dots(path)
      root = root_of(path)
      rest = path.start_with?(root) ? path[root.length..-1] : path.sub(/\A\\+/, "")
      parts = []
      rest.split("\\").each do |c|
        next if c.empty? || c == "."

        if c == ".."
          parts.pop
        else
          parts << c
        end
      end
      root + parts.join("\\")
    end

    # Unicode default *full* lowercase mapping, as Rust's `str::to_lowercase`.
    # Ruby's String#downcase already does the full mapping (U+0130 becomes
    # `i` + U+0307) but not the context-dependent final sigma (Ruby 2.6 to
    # 3.x document it as unsupported), so capital sigma is mapped here: final
    # `ς` when preceded by a cased letter and not followed by one (skipping
    # case-ignorable characters), else `σ`.
    def unicode_downcase(str)
      chars = str.each_char.to_a
      out = +""
      chars.each_with_index do |c, i|
        out << if c == CAPITAL_SIGMA
                 final_sigma?(chars, i) ? "\u03C2" : "\u03C3"
               else
                 c.downcase
               end
      end
      out
    end

    def final_sigma?(chars, idx)
      before = idx - 1
      before -= 1 while before >= 0 && CASE_IGNORABLE.match?(chars[before])
      return false unless before >= 0 && CASED.match?(chars[before])

      after = idx + 1
      after += 1 while after < chars.length && CASE_IGNORABLE.match?(chars[after])
      !(after < chars.length && CASED.match?(chars[after]))
    end

    # The string whose SHA-256 names the pipe (spec 2.1 steps 1-4).
    #
    # Absolute paths are used verbatim (no `.`/`..` collapsing); relative
    # paths are resolved against `cwd` (default: the current directory).
    def normalize_endpoint_path(path, cwd = nil)
      s = path_text(path)
      s = full_path(s, path_text(cwd || Dir.pwd)) unless absolute?(s)
      s = s.tr("/", "\\")
      if s.start_with?("\\\\?\\UNC\\")
        s = "\\\\" + s["\\\\?\\UNC\\".length..-1]
      elsif s.start_with?("\\\\?\\")
        s = s["\\\\?\\".length..-1]
      end
      unicode_downcase(s)
    end

    # The named pipe `\\.\pipe\nanosb-<h>` for an endpoint path, where `<h>`
    # is the first 16 hex characters of the SHA-256 of the UTF-8 normalised
    # path. Pure Ruby: works on every OS. `cwd` overrides the directory a
    # relative path is resolved against.
    def pipe_name(path, cwd = nil)
      norm = normalize_endpoint_path(path, cwd)
      PIPE_PREFIX + Digest::SHA256.hexdigest(norm.b)[0, 16]
    end

    # ----------------------------------------------------------------------
    # Server identity check: the decision (pure Ruby, every OS)
    # ----------------------------------------------------------------------

    # The decision of the identity check (spec 2.1 steps 1-3), free of OS
    # calls:
    #
    # 1. the server token lookup succeeded (`token_error` nil): accept iff
    #    `token_user` equals `me`;
    # 2. it failed with ERROR_ACCESS_DENIED: accept iff the pipe owner
    #    (`owner.call`) equals `me`;
    # 3. anything else, or a failing `owner.call`, rejects.
    #
    # `token_error` is nil, an Integer Win32 code or an exception with `code`.
    # Rejection raises Errno::EACCES naming `pipe`.
    def judge_server(me, token_user, token_error, owner, pipe, equal)
      if token_error.nil?
        raise foreign_server(pipe) unless equal.call(me, token_user)

        return true
      end
      code = token_error.is_a?(Integer) ? token_error : (token_error.respond_to?(:code) ? token_error.code : nil)
      raise unverified_server(pipe, token_error) unless code == ERROR_ACCESS_DENIED

      sid = begin
        owner.call
      rescue Win32Error, SystemCallError => e
        raise unverified_server(pipe, e)
      end
      raise foreign_server(pipe) unless equal.call(me, sid)

      true
    end

    def foreign_server(pipe)
      Errno::EACCES.new("named pipe #{pipe} is served by another user")
    end

    def unverified_server(pipe, why)
      why = why.is_a?(Integer) ? "Win32 error #{why}" : why.message
      Errno::EACCES.new("cannot verify the server of named pipe #{pipe}: #{why}")
    end

    # ----------------------------------------------------------------------
    # Win32 (Windows only; Fiddle loaded on first use)
    # ----------------------------------------------------------------------

    API_LOCK = Mutex.new

    def api
      API_LOCK.synchronize { @api ||= Api.new }
    end

    # Dials the named pipe of endpoint `path` (spec 2.1):
    #
    # * no file at `path` -> Errno::ENOENT, without opening the pipe;
    # * opens with FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT |
    #   SECURITY_IDENTIFICATION; while every instance is busy
    #   (ERROR_PIPE_BUSY) waits with WaitNamedPipeW for up to
    #   `busy_wait_secs` in total, then Errno::ETIMEDOUT;
    # * verifies the server runs as the current user before returning
    #   (otherwise Errno::EACCES naming the pipe).
    def connect(path, busy_wait_secs = CONNECT_BUSY_WAIT_SECS)
      p = path_text(path)
      raise Errno::ENOENT, p unless File.exist?(p)

      name = pipe_name(p)
      a = api
      handle = a.open_client(name, busy_wait_secs)
      begin
        a.verify_server_user(handle, name)
      rescue Exception # rubocop:disable Lint/RescueException
        a.close_handle(handle)
        raise
      end
      PipeStream.new(handle, name, a)
    end

    # Fiddle bindings. 64-bit safe: handles are TYPE_UINTPTR_T, pointers
    # TYPE_VOIDP, DWORDs unsigned int.
    class Api
      def initialize
        require "fiddle"
        @ptr = Fiddle::SIZEOF_VOIDP
        @invalid_handle = (1 << (8 * @ptr)) - 1 # (HANDLE)-1 as uintptr
        # OVERLAPPED: Internal, InternalHigh (ULONG_PTR), Offset, OffsetHigh
        # (DWORD; a union with PVOID Pointer), hEvent (HANDLE).
        @ov_event = 2 * @ptr + 8
        @ov_size = 3 * @ptr + 8
        k32 = Fiddle::Handle.new("kernel32")
        adv = Fiddle::Handle.new("advapi32")
        h = Fiddle::TYPE_UINTPTR_T
        v = Fiddle::TYPE_VOIDP
        d = -Fiddle::TYPE_INT # DWORD (unsigned)
        b = Fiddle::TYPE_INT  # BOOL
        i = Fiddle::TYPE_INT
        # Calls that can block release the GVL; the rest keep it, so the
        # GetLastError value Fiddle records right after the call is exact.
        @CreateFileW = fn(k32, "CreateFileW", [v, d, d, v, d, d, h], h)
        @ReadFile = fn(k32, "ReadFile", [h, v, d, v, v], b)
        @WriteFile = fn(k32, "WriteFile", [h, v, d, v, v], b)
        @GetOverlappedResult = fn(k32, "GetOverlappedResult", [h, v, v, b], b)
        @CancelIoEx = fn(k32, "CancelIoEx", [h, v], b)
        @CloseHandle = fn(k32, "CloseHandle", [h], b)
        @CreateEventW = fn(k32, "CreateEventW", [v, b, b, v], h)
        @WaitForSingleObject = fn(k32, "WaitForSingleObject", [h, d], d, blocking: true)
        @WaitNamedPipeW = fn(k32, "WaitNamedPipeW", [v, d], b, blocking: true)
        @GetNamedPipeServerProcessId = fn(k32, "GetNamedPipeServerProcessId", [h, v], b)
        @OpenProcess = fn(k32, "OpenProcess", [d, b, d], h)
        @GetCurrentProcess = fn(k32, "GetCurrentProcess", [], h)
        @LocalFree = fn(k32, "LocalFree", [h], h)
        @CreateNamedPipeW = fn(k32, "CreateNamedPipeW", [v, d, d, d, d, d, d, v], h)
        @ConnectNamedPipe = fn(k32, "ConnectNamedPipe", [h, v], b)
        @OpenProcessToken = fn(adv, "OpenProcessToken", [h, d, v], b)
        @GetTokenInformation = fn(adv, "GetTokenInformation", [h, i, v, d, v], b)
        @EqualSid = fn(adv, "EqualSid", [v, v], b)
        @GetSecurityInfo = fn(adv, "GetSecurityInfo", [h, i, d, v, v, v, v, v], d)
      end

      attr_reader :invalid_handle

      def fn(lib, name, args, ret, blocking: false)
        abi = Fiddle::Function::DEFAULT
        abi = Fiddle::Function::STDCALL if @ptr == 4 && defined?(Fiddle::Function::STDCALL)
        addr = lib[name]
        return Fiddle::Function.new(addr, args, ret, abi) if blocking

        begin
          Fiddle::Function.new(addr, args, ret, abi, need_gvl: true)
        rescue ArgumentError # Fiddle < 1.0.1 has no need_gvl
          Fiddle::Function.new(addr, args, ret, abi)
        end
      end

      def last_error
        Fiddle.win32_last_error.to_i
      end

      # Zero-filled native memory, freed by the GC.
      def zeroed(size)
        mem = Fiddle::Pointer.malloc(size, Fiddle::RUBY_FREE)
        mem[0, size] = "\0" * size
        mem
      end

      def wide(str)
        (str + "\0").encode(Encoding::UTF_16LE)
      end

      def read_ptr(mem, offset = 0)
        mem[offset, @ptr].unpack1("J")
      end

      def read_dword(mem, offset = 0)
        mem[offset, 4].unpack1("L")
      end

      def close_handle(handle)
        @CloseHandle.call(handle)
      end

      def cancel_io(handle)
        @CancelIoEx.call(handle, 0)
      end

      # ---- dial ----------------------------------------------------------

      def open_client(name, busy_wait_secs)
        wname = wide(name)
        flags = FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION
        deadline = monotonic + busy_wait_secs
        loop do
          handle = @CreateFileW.call(wname, GENERIC_READ | GENERIC_WRITE, 0, 0, OPEN_EXISTING, flags, 0)
          return handle unless handle == @invalid_handle || handle.zero?

          err = last_error
          case err
          when ERROR_PIPE_BUSY
            left = deadline - monotonic
            raise Errno::ETIMEDOUT, "all instances of named pipe #{name} stayed busy" if left <= 0

            # Returns early when an instance frees up; a failure here is
            # re-evaluated by the next CreateFileW. Short slices keep the
            # thread interruptible.
            @WaitNamedPipeW.call(wname, [[(left * 1000).ceil, 1].max, 100].min)
          when ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND
            raise Errno::ENOENT, "named pipe #{name}"
          when ERROR_ACCESS_DENIED
            raise Errno::EACCES, "named pipe #{name}"
          else
            raise Win32Error.new("CreateFileW(#{name})", err)
          end
        end
      end

      def monotonic
        Process.clock_gettime(Process::CLOCK_MONOTONIC)
      end

      # ---- identity check ------------------------------------------------

      # `[buffer, sid_address]` of the TOKEN_USER of `process`; the SID lives
      # inside the buffer, so keep the buffer while using the SID.
      def token_user(process)
        tok = zeroed(@ptr)
        raise Win32Error.new("OpenProcessToken", last_error) if @OpenProcessToken.call(process, TOKEN_QUERY, tok).zero?

        token = read_ptr(tok)
        begin
          size = zeroed(4)
          @GetTokenInformation.call(token, TOKEN_USER_CLASS, 0, 0, size)
          len = read_dword(size)
          raise Win32Error.new("GetTokenInformation", last_error) if len.zero?

          buf = zeroed(len)
          if @GetTokenInformation.call(token, TOKEN_USER_CLASS, buf, len, size).zero?
            raise Win32Error.new("GetTokenInformation", last_error)
          end

          # TOKEN_USER.User.Sid is the struct's first field (a PSID).
          [buf, read_ptr(buf)]
        ensure
          @CloseHandle.call(token)
        end
      end

      def server_token_user(pipe_handle)
        pid = zeroed(4)
        if @GetNamedPipeServerProcessId.call(pipe_handle, pid).zero?
          raise Win32Error.new("GetNamedPipeServerProcessId", last_error)
        end

        process = @OpenProcess.call(PROCESS_QUERY_LIMITED_INFORMATION, 0, read_dword(pid))
        raise Win32Error.new("OpenProcess", last_error) if process.zero?

        begin
          token_user(process)
        ensure
          @CloseHandle.call(process)
        end
      end

      # Owner SID of the pipe; the security descriptor holding it is pushed
      # to `keep` and must be LocalFree'd by the caller.
      def pipe_owner(pipe_handle, keep)
        owner = zeroed(@ptr)
        sd = zeroed(@ptr)
        rc = @GetSecurityInfo.call(pipe_handle, SE_KERNEL_OBJECT, OWNER_SECURITY_INFORMATION,
                                   owner, 0, 0, 0, sd)
        raise Win32Error.new("GetSecurityInfo", rc) unless rc.zero?

        descriptor = read_ptr(sd)
        keep << descriptor unless descriptor.zero?
        sid = read_ptr(owner)
        raise Win32Error.new("GetSecurityInfo (no owner)", ERROR_ACCESS_DENIED) if sid.zero?

        sid
      end

      # Steps 1-3 of the server identity check on a connected client handle.
      def verify_server_user(pipe_handle, pipe)
        me_buf, me = begin
          token_user(@GetCurrentProcess.call)
        rescue Win32Error => e
          raise WinPipe.unverified_server(pipe, e)
        end
        server_buf = nil
        server_sid = nil
        token_error = nil
        begin
          server_buf, server_sid = server_token_user(pipe_handle)
        rescue Win32Error => e
          token_error = e
        end
        descriptors = []
        begin
          WinPipe.judge_server(me, server_sid, token_error,
                               -> { pipe_owner(pipe_handle, descriptors) }, pipe,
                               ->(x, y) { !@EqualSid.call(x, y).zero? })
        ensure
          descriptors.each { |sd| @LocalFree.call(sd) }
          # The SIDs point into these buffers: keep them alive until here.
          keep_alive(me_buf, server_buf)
        end
      end

      def keep_alive(*_objects); end

      # ---- overlapped I/O --------------------------------------------------

      # Runs one overlapped operation on `handle`. The block issues it with
      # the OVERLAPPED pointer and returns the BOOL result. Waits at most
      # `timeout` seconds (nil: forever) in short slices, so the thread stays
      # responsive; `stop` (a lambda) is polled each slice. A pending
      # operation is always cancelled and *completed* before this returns,
      # so the kernel never writes to freed memory.
      #
      # Returns `[bytes, error, state]`: `error` 0 on success, else the Win32
      # code; `state` one of :sync, :done, :failed (the issuing call failed,
      # nothing pending), :timeout, :stopped, :interrupted.
      def overlapped(handle, timeout, stop)
        ov = zeroed(@ov_size)
        event = @CreateEventW.call(0, 1, 0, 0) # manual reset, non-signalled
        raise Win32Error.new("CreateEventW", last_error) if event.zero?

        begin
          ov[@ov_event, @ptr] = [event].pack("J")
          count = zeroed(4)
          state = :sync
          if yield(ov).zero?
            err = last_error
            return [0, err, :failed] unless err == ERROR_IO_PENDING

            state = await(event, timeout, stop)
            unless state == :done
              @CancelIoEx.call(handle, ov)
              @WaitForSingleObject.call(event, INFINITE) # cancellation completes promptly
            end
          end
          ok = @GetOverlappedResult.call(handle, ov, count, 0)
          [read_dword(count), ok.zero? ? last_error : 0, state]
        ensure
          @CloseHandle.call(event)
        end
      end

      SLICE_MS = 50

      def await(event, timeout, stop)
        deadline = timeout && monotonic + timeout
        loop do
          slice = SLICE_MS
          if deadline
            left = ((deadline - monotonic) * 1000).ceil
            left = 0 if left.negative?
            slice = left if left < slice
          end
          r = @WaitForSingleObject.call(event, slice)
          return :done if r == WAIT_OBJECT_0
          return :failed unless r == WAIT_TIMEOUT
          return :stopped if stop && stop.call
          return :interrupted if Thread.pending_interrupt?
          return :timeout if deadline && monotonic >= deadline
        end
      end

      def read(handle, mem, len, timeout, stop)
        overlapped(handle, timeout, stop) { |ov| @ReadFile.call(handle, mem, len, 0, ov) }
      end

      def write(handle, mem, len, timeout, stop)
        overlapped(handle, timeout, stop) { |ov| @WriteFile.call(handle, mem, len, 0, ov) }
      end

      # ---- server side (tests) ---------------------------------------------

      def create_pipe(name, first)
        mode = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED
        mode |= FILE_FLAG_FIRST_PIPE_INSTANCE if first
        handle = @CreateNamedPipeW.call(
          wide(name), mode,
          PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
          PIPE_UNLIMITED_INSTANCES, PIPE_BUFFER, PIPE_BUFFER, 0, 0
        )
        raise Win32Error.new("CreateNamedPipeW(#{name})", last_error) if handle == @invalid_handle

        handle
      end

      def connect_pipe(handle, stop)
        overlapped(handle, nil, stop) { |ov| @ConnectNamedPipe.call(handle, ov) }
      end
    end

    # A connected named-pipe handle with the IO subset the SDK uses on a
    # Unix socket: `gets`/`readline`, `write`/`<<`/`flush`, `wait_readable`,
    # `close`/`closed?`. All I/O is overlapped, so one thread may read while
    # another writes (attach sessions, streamed stdin). `close` from any
    # thread wakes a blocked reader, which then sees end of stream.
    class PipeStream
      attr_reader :pipe_name

      def initialize(handle, name, api)
        @handle = handle
        @pipe_name = name
        @api = api
        @state = Mutex.new # guards @closed/@ops/@handle
        @rlock = Mutex.new # one reader at a time
        @wlock = Mutex.new # one writer at a time
        @closed = false
        @ops = 0
        @rbuf = "".b
        @eof = false
        @stop = -> { @closed }
      end

      def closed?
        @closed
      end

      # Next line including "\n" (UTF-8), or nil at end of stream.
      def gets
        @rlock.synchronize do
          loop do
            idx = @rbuf.index("\n")
            return take(idx + 1) if idx
            return(@rbuf.empty? ? nil : take(@rbuf.bytesize)) if @eof

            fill(nil)
          end
        end
      end

      def readline
        line = gets
        raise EOFError, "end of file reached" if line.nil?

        line
      end

      # Self once data (or end of stream) is available, nil after `timeout`
      # seconds. Never loses data: what arrives is buffered for `gets`.
      def wait_readable(timeout = nil)
        @rlock.synchronize do
          return self if !@rbuf.empty? || @eof

          fill(timeout) == :timeout ? nil : self
        end
      end

      def write(*parts)
        total = 0
        @wlock.synchronize do
          parts.each do |part|
            data = part.to_s.b
            off = 0
            while off < data.bytesize
              off += write_chunk(data.byteslice(off, PIPE_BUFFER))
            end
            total += data.bytesize
          end
        end
        total
      end

      def <<(obj)
        write(obj)
        self
      end

      def flush
        self
      end

      def sync
        true
      end

      def sync=(_value); end

      # Cancels pending I/O (waking a reader in another thread) and closes
      # the handle once no operation uses it any more.
      def close
        @state.synchronize do
          return nil if @closed

          @closed = true
          if @ops.zero?
            release_handle
          else
            @api.cancel_io(@handle)
          end
        end
        nil
      end

      private

      def take(len)
        line = @rbuf.byteslice(0, len)
        @rbuf = @rbuf.byteslice(len, @rbuf.bytesize - len) || "".b
        line.force_encoding(Encoding::UTF_8)
      end

      # Registers an operation and returns the handle, or nil once closed.
      def begin_op
        @state.synchronize do
          return nil if @closed

          @ops += 1
          @handle
        end
      end

      def end_op
        @state.synchronize do
          @ops -= 1
          release_handle if @closed && @ops.zero?
        end
      end

      def release_handle
        h = @handle
        @handle = nil
        @api.close_handle(h) if h
      end

      # One overlapped read into @rbuf: :data, :eof or :timeout. Interrupts
      # (Thread#raise, Timeout, Ctrl-C) are deferred until the read has been
      # cancelled and completed, then delivered.
      def fill(timeout)
        Thread.handle_interrupt(Object => :never) do
          handle = begin_op
          return mark_eof if handle.nil?

          begin
            mem = @api.zeroed(PIPE_BUFFER)
            n, err, state = @api.read(handle, mem, PIPE_BUFFER, timeout, @stop)
            @rbuf << mem[0, n] if n.positive?
            if err.zero?
              n.positive? ? :data : mark_eof # 0 bytes: end of stream
            elsif EOF_ERRORS.include?(err)
              n.positive? ? :data : mark_eof
            elsif n.positive?
              :data
            elsif state == :timeout
              :timeout
            elsif state == :interrupted
              :interrupted # the deferred interrupt is raised as the block exits
            elsif @closed || state == :stopped
              mark_eof
            else
              raise Win32Error.new("ReadFile(#{@pipe_name})", err)
            end
          ensure
            end_op
          end
        end
      end

      def mark_eof
        @eof = true
        :eof
      end

      def write_chunk(chunk)
        Thread.handle_interrupt(Object => :never) do
          handle = begin_op
          raise IOError, "closed stream" if handle.nil?

          begin
            mem = @api.zeroed(chunk.bytesize)
            mem[0, chunk.bytesize] = chunk
            n, err, = @api.write(handle, mem, chunk.bytesize, nil, @stop)
            return n if n.positive?
            raise Errno::EPIPE, "named pipe #{@pipe_name} is closed" if EOF_ERRORS.include?(err)
            raise IOError, "closed stream" if @closed || err == ERROR_OPERATION_ABORTED
            raise Win32Error.new("WriteFile(#{@pipe_name})", err) unless err.zero?

            raise Win32Error.new("WriteFile(#{@pipe_name}) wrote nothing", 0)
          ensure
            end_op
          end
        end
      end
    end

    # Server side of an endpoint: creates the pipe (byte mode, overlapped,
    # remote clients rejected), then the endpoint file at `path`; `close`
    # removes the file. `accept` returns a PipeStream per client.
    #
    # The pipe gets the default security descriptor, which is enough for
    # in-process test servers: the client's identity check step 1 (the server
    # process token user) passes.
    class Listener
      attr_reader :path, :pipe_name

      def initialize(path)
        @api = WinPipe.api
        @path = WinPipe.path_text(path)
        @pipe_name = WinPipe.pipe_name(@path)
        @state = Mutex.new
        @closed = false
        @accepting = false
        @pending = @api.create_pipe(@pipe_name, true)
        File.open(@path, "wb") { |f| f.write("") }
        @stop = -> { @closed }
      end

      # Waits for a client on the listening instance. The next instance is
      # created before the connection is handed out, so clients never find
      # the pipe without a listener (they see ERROR_PIPE_BUSY and wait).
      def accept
        handle = @state.synchronize do
          raise IOError, "listener is closed" if @closed

          @accepting = true
          @pending
        end
        connected = false
        begin
          Thread.handle_interrupt(Object => :never) do
            _, err, = @api.connect_pipe(handle, @stop)
            # ERROR_PIPE_CONNECTED: the client connected before the call;
            # ERROR_NO_DATA: it came and went (it reads EOF later).
            connected = err.zero? || err == ERROR_PIPE_CONNECTED || err == ERROR_NO_DATA
            connected = false if @closed
            raise Win32Error.new("ConnectNamedPipe(#{@pipe_name})", err) unless connected || @closed
          end
        ensure
          @state.synchronize do
            @accepting = false
            if @closed
              @api.close_handle(handle)
              @pending = nil
            elsif connected
              @pending = @api.create_pipe(@pipe_name, false)
            else
              # A failed accept: replace the instance so the next accept works.
              @api.close_handle(handle)
              @pending = @api.create_pipe(@pipe_name, false)
            end
          end
        end
        raise IOError, "listener is closed" unless connected

        PipeStream.new(handle, @pipe_name, @api)
      end

      # Removes the endpoint file first (clients then fail with ENOENT), then
      # the listening instance. Accepted streams stay open until closed.
      def close
        @state.synchronize do
          return nil if @closed

          @closed = true
          begin
            File.delete(@path)
          rescue SystemCallError
            nil
          end
          if @pending
            if @accepting
              @api.cancel_io(@pending) # accept closes it
            else
              @api.close_handle(@pending)
              @pending = nil
            end
          end
        end
        nil
      end
    end
  end
end
