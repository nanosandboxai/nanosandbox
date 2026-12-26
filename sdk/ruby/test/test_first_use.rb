# frozen_string_literal: true

# The first use of the SDK on a computer without the runtime: from an empty
# NANOSB_HOME, `ManagedRuntime` downloads the bundle, checks it, installs it and
# starts it, and one command runs in a sandbox.
#
# Opt-in like the other live tests. NANOSB_LIVE_BUNDLE_URL is a web server with
# `v<version>/nanosandbox-runtime-<os>-<arch>.*` and its `.sha256`, as in a
# release; scripts/sdk/live.py builds the bundle and serves it.

require "minitest/autorun"
require_relative "live"

class FirstUseTest < Minitest::Test
  def setup
    skip Live::WHY_NOT unless Live::ENABLED
    url = ENV["NANOSB_LIVE_BUNDLE_URL"]
    refute_empty url.to_s, "NANOSB_LIVE_BUNDLE_URL is not set (scripts/sdk/live.py sets it)"
    @env = ENV.to_h
    @home = Dir.mktmpdir("nsb-") # short: the sockets of a sandbox are below it
    ENV.delete_if { |key, _| key.start_with?("NANOSB_") }
    ENV["NANOSB_HOME"] = @home
    ENV["NANOSB_RUNTIME_URL"] = url
  end

  def teardown
    ENV.replace(@env) if @env
    FileUtils.remove_entry(@home, true) if @home
  end

  def test_download_install_start_and_run
    assert_nil Nanosandbox.find_runtime_bin, "this helper would be used, and nothing installed"
    installed = File.join(@home, "bin", Nanosandbox.runtime_bin_name)

    ENV["NANOSB_RUNTIME_SHA256"] = "0" * 64
    assert_raises(StandardError) do
      Live.limited("a bundle with the wrong sha256", 120) { Nanosandbox::ManagedRuntime.new.close }
    end
    refute File.exist?(installed), "a bundle with the wrong sha256 was installed"
    ENV.delete("NANOSB_RUNTIME_SHA256")

    rt = Live.limited("install and start", 120) { Nanosandbox::ManagedRuntime.new }
    begin
      assert_equal installed, Nanosandbox.find_runtime_bin
      out = Live.limited("create and exec", Live::CREATE_LIMIT) { run_one(rt) }
      assert_equal({ "exit_code" => 0, "stdout" => "first\n", "stderr" => "" }, out)
    rescue StandardError => e
      flunk "#{e.message}#{Live.box_logs(['one'])}"
    ensure
      begin
        Live.clean_up(rt.socket, "one")
      ensure
        rt.close
      end
    end
  end

  def run_one(runtime)
    client = Nanosandbox::SandboxClient.connect(runtime.socket)
    box = client.create(
      "image" => Live::IMAGE, "name" => "one", "cpus" => 1, "memory_mb" => 256, "detached" => true
    )
    Live.result_of(box.exec("echo", ["first"]))
  end
end
