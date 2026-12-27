# frozen_string_literal: true

# The first use of the SDK on a computer without the runtime: from an empty
# NANOSB_HOME, `ManagedRuntime` downloads the bundle, checks it, installs it and
# starts it, and one command runs in a sandbox.
#
# Opt-in like the other live tests. NANOSB_LIVE_BUNDLE_URL is a web server with
# `v<version>/nanosandbox-runtime-<os>-<arch>.*` and its `.sha256`, as in a
# release; scripts/sdk/live.py builds the bundle and serves it.

require "minitest/autorun"
require "tempfile"
require_relative "live"

class FirstUseTest < Minitest::Test
  def setup
    skip Live::WHY_NOT unless Live::ENABLED
    url = ENV["NANOSB_LIVE_BUNDLE_URL"]
    refute_empty url.to_s, "NANOSB_LIVE_BUNDLE_URL is not set (scripts/sdk/live.py sets it)"
    @env = ENV.to_h
    # Short: the sockets of a sandbox are below it. live.py gives one that it
    # finds again if this program is killed, and removes it.
    @home = ENV["NANOSB_LIVE_HOME"] || (@own = Dir.mktmpdir("nsb-"))
    assert_empty Dir.children(@home)
    # live.py shows the helper's log after a failure.
    ENV.delete_if { |key, _| key.start_with?("NANOSB_") && key != "NANOSB_HELPER_LOG" }
    ENV["NANOSB_HOME"] = @home
    ENV["NANOSB_RUNTIME_URL"] = url
  end

  def teardown
    ENV.replace(@env) if @env
    FileUtils.remove_entry(@own, true) if @own
  end

  def test_download_install_start_and_run
    assert_nil Nanosandbox.find_runtime_bin, "this helper would be used, and nothing installed"
    installed = File.join(@home, "bin", Nanosandbox.runtime_bin_name)

    ENV["NANOSB_RUNTIME_SHA256"] = "0" * 64
    said = captured_stderr do
      assert_raises(RuntimeError) do
        Live.limited("a bundle with the wrong sha256", 120) { Nanosandbox::ManagedRuntime.new.close }
      end
    end
    assert_includes said, "sha256 mismatch"
    refute File.exist?(installed), "a bundle with the wrong sha256 was installed"
    ENV.delete("NANOSB_RUNTIME_SHA256")

    rt = Live.limited("install and start", 120) { Nanosandbox::ManagedRuntime.new }
    begin
      assert_equal installed, Nanosandbox.find_runtime_bin
      Live.then_clean_up(
        -> { Live.with_logs([Live::RUN], "create and exec", Live::CREATE_LIMIT) { run_one(rt) } },
        -> { Live.clean_up(rt.socket, Live::RUN) }
      )
    ensure
      rt.close
    end
  end

  def run_one(runtime)
    client = Nanosandbox::SandboxClient.connect(runtime.socket)
    box = client.create(
      "image" => Live::IMAGE, "name" => Live::RUN, "cpus" => 1, "memory_mb" => 256, "detached" => true
    )
    out = Live.result_of(box.exec("echo", ["first"]))
    assert_equal({ "exit_code" => 0, "stdout" => "first\n", "stderr" => "" }, out)
  end

  # What this process and its children write to standard error meanwhile.
  def captured_stderr
    own = $stderr.dup
    Tempfile.create("nsb-") do |file|
      $stderr.reopen(file)
      begin
        yield
      ensure
        $stderr.reopen(own)
        own.close
      end
      File.read(file.path, encoding: "UTF-8").scrub
    end
  end
end
