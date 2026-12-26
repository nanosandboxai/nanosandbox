# frozen_string_literal: true

# The smoke test: most verbs once, through `ManagedRuntime`, on a real sandbox.
# The exact checks are in the live corpus (test_live.rb).
#
# Opt-in: without NANOSB_E2E=1 it stays out of the unit run. With it, a missing
# helper or image is a failure, never a skip. NANOSB_TEST_IMAGE sets the image.
#
#   NANOSB_E2E=1 ruby sdk/ruby/test/test_e2e.rb

require "minitest/autorun"
require_relative "live"

class LiveE2ETest < Minitest::Test
  def test_live_microvm_smoke
    skip Live::WHY_NOT unless Live::ENABLED
    name = "rbsmoke#{Process.pid}"
    Nanosandbox::ManagedRuntime.open(binary: Live.helper_bin) do |rt|
      begin
        Live.limited("the smoke test", 180) { smoke(rt, name) }
      rescue StandardError, Minitest::Assertion => e
        flunk "#{e.message}\n#{e.backtrace.first(3).join("\n")}#{Live.box_logs([name])}"
      ensure
        Live.clean_up(rt.socket, name)
      end
    end
  end

  def smoke(rt, name)
    client = Nanosandbox::SandboxClient.connect(rt.socket)
    refute_empty client.capabilities

    box = client.create(
      "image" => Live::IMAGE, "name" => name, "cpus" => 1, "memory_mb" => 256, "detached" => true
    )
    assert_equal "running", box.state
    assert_equal name, client.get(name)["name"]

    out = box.exec("echo", ["hello-from-live"])
    assert_equal 0, out["exit_code"]
    assert_equal "hello-from-live", out["stdout"].strip

    box.fs_write("/tmp/live-conformance", "written-by-live")
    assert_equal "written-by-live", box.fs_read_to_string("/tmp/live-conformance")
    assert box.fs_exists("/tmp/live-conformance")
    box.fs_mkdir("/tmp/live-conformance-dir", true)
    stat = box.fs_stat("/tmp/live-conformance-dir")
    stat = stat["stat"] || stat
    assert stat["is_dir"]

    refute_empty box.logs(10)
    assert box.metrics["disk_used_bytes"].positive?
    assert_includes client.list(true).map { |s| s["name"] }, name

    stream_out = +""
    code = box.exec_stream({"command" => "echo", "args" => ["hello-stream"]}) do |ev|
      stream_out << ev["data"] if ev["event"] == "stdout"
    end
    assert_equal 0, code
    assert_equal "hello-stream", stream_out.strip

    sh = box.shell("echo hello-shell")
    assert_equal 0, sh["exit_code"]
    assert_equal "hello-shell", sh["stdout"].strip

    session = box.attach_session
    session.close

    box.secret_set("LIVE_TOKEN", "s3cr3t")
    secrets = box.secret_list
    assert_includes secrets.map { |s| s["key"] }, "LIVE_TOKEN"
    assert(secrets.all? { |s| s["value"].nil? || s["value"] == "" })
    box.secret_remove("LIVE_TOKEN")

    box.pause
    assert_equal "running", box.state
    box.resume
    assert_equal "after-resume", box.exec("echo", ["after-resume"])["stdout"].strip

    vol = "#{name}-vol"
    box.volume_create(vol, File.join(rt.dir, "vol-data"))
    assert_includes box.volume_list.map { |v| v["name"] }, vol
    box.volume_remove(vol)

    snap = box.snapshot_create
    assert_includes client.snapshots.map { |s| s["id"] }, snap["id"]
    box.snapshot_restore(snap["id"], "#{name}-restored")
    box.snapshot_remove(snap["id"])
    client.sandbox("#{name}-restored").remove(true)

    box.stop(true)
    client.sandbox(name).remove(true)
    refute_includes client.list(true).map { |s| s["name"] }, name
  end
end
