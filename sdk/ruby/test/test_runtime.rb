# frozen_string_literal: true

# ManagedRuntime lookup and provisioning decisions, both OS branches, on every
# OS (the `windows:` keyword selects the branch), plus the sync checks of the
# embedded provisioners against scripts/sdk/.

require "minitest/autorun"
require "tmpdir"
require "fileutils"

$LOAD_PATH.unshift(File.expand_path("../lib", __dir__))
require "nanosandbox"
require "nanosandbox/runtime"

class RuntimeLookupTest < Minitest::Test
  REPO = File.expand_path("../../..", __dir__)

  def setup
    @tmp = Dir.mktmpdir("nanosb-rt-")
  end

  def teardown
    FileUtils.remove_entry(@tmp)
  end

  def touch(*parts)
    path = File.join(@tmp, *parts)
    FileUtils.mkdir_p(File.dirname(path))
    File.open(path, "wb") { |f| f.write("") }
    File.chmod(0o755, path)
    path
  end

  def test_embedded_provisioners_match_scripts
    sh = File.join(REPO, "scripts", "sdk", "ensure-runtime.sh")
    ps1 = File.join(REPO, "scripts", "sdk", "ensure-runtime.ps1")
    # A Windows checkout may have CRLF line endings.
    assert_equal File.binread(sh).gsub("\r\n", "\n"), Nanosandbox::EMBEDDED_PROVISIONER.b
    assert_equal File.binread(ps1).gsub("\r\n", "\n"), Nanosandbox::EMBEDDED_PROVISIONER_PS1.b
  end

  def test_bin_and_provisioner_names
    assert_equal "nanosb-runtime.exe", Nanosandbox.runtime_bin_name(windows: true)
    assert_equal "nanosb-runtime", Nanosandbox.runtime_bin_name(windows: false)
    assert_equal "ensure-runtime.ps1", Nanosandbox.provisioner_file(windows: true)
    assert_equal "ensure-runtime.sh", Nanosandbox.provisioner_file(windows: false)
    assert_same Nanosandbox::EMBEDDED_PROVISIONER_PS1, Nanosandbox.embedded_provisioner(windows: true)
    assert_same Nanosandbox::EMBEDDED_PROVISIONER, Nanosandbox.embedded_provisioner(windows: false)
  end

  def test_nanosb_home
    assert_equal "X:\\nb", Nanosandbox.nanosb_home(windows: true, env: { "NANOSB_HOME" => "X:\\nb" })
    assert_equal File.join("C:\\Users\\alice", ".nanosandbox"),
                 Nanosandbox.nanosb_home(windows: true, env: { "USERPROFILE" => "C:\\Users\\alice" })
    assert_equal File.join(Dir.home, ".nanosandbox"), Nanosandbox.nanosb_home(windows: false, env: {})
    assert_equal File.join(Dir.home, ".nanosandbox"), Nanosandbox.nanosb_home(windows: true, env: {})
  end

  def test_find_runtime_bin_order_windows
    explicit = touch("explicit", "custom.exe")
    home_bin = touch("home", "bin", "nanosb-runtime.exe")
    on_path = touch("path", "nanosb-runtime.exe")
    env = { "NANOSB_RUNTIME_BIN" => explicit, "NANOSB_HOME" => File.join(@tmp, "home"),
            "PATH" => "#{File.join(@tmp, 'nope')};\"#{File.join(@tmp, 'path')}\"" }
    assert_equal explicit, Nanosandbox.find_runtime_bin(windows: true, env: env)
    env.delete("NANOSB_RUNTIME_BIN")
    assert_equal home_bin, Nanosandbox.find_runtime_bin(windows: true, env: env)
    env["NANOSB_HOME"] = File.join(@tmp, "empty")
    assert_equal on_path, Nanosandbox.find_runtime_bin(windows: true, env: env)
    # The POSIX name is not picked up for Windows, nor vice versa.
    assert_nil Nanosandbox.which("nanosb-runtime", windows: true, env: env)
    unix_env = { "NANOSB_HOME" => File.join(@tmp, "home"), "PATH" => File.join(@tmp, "path") }
    found = Nanosandbox.find_runtime_bin(windows: false, env: unix_env)
    refute_equal home_bin, found
    refute_equal on_path, found
  end

  def test_find_runtime_bin_posix_path
    touch("p", "nanosb-runtime")
    # Relative PATH entries: a `:`-separated PATH cannot carry a drive letter
    # when this runs on a Windows host.
    Dir.chdir(@tmp) do
      env = { "NANOSB_HOME" => "none", "PATH" => "/nonexistent:p" }
      assert_equal File.join("p", "nanosb-runtime"), Nanosandbox.find_runtime_bin(windows: false, env: env)
    end
  end

  def test_find_provisioner
    assert_equal File.join(REPO, "scripts", "sdk", "ensure-runtime.ps1"),
                 Nanosandbox.find_provisioner(windows: true, env: {})
    assert_equal File.join(REPO, "scripts", "sdk", "ensure-runtime.sh"),
                 Nanosandbox.find_provisioner(windows: false, env: {})
    custom = touch("prov.ps1")
    assert_equal custom, Nanosandbox.find_provisioner(windows: true, env: { "NANOSB_PROVISIONER" => custom })
  end

  def test_provisioner_command
    assert_equal ["C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe",
                  "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File", "C:\\x.ps1"],
                 Nanosandbox.provisioner_command("C:\\x.ps1", windows: true, env: { "SystemRoot" => "C:\\Windows" })
    assert_equal "D:\\Win\\System32\\WindowsPowerShell\\v1.0\\powershell.exe",
                 Nanosandbox.windows_powershell(env: { "SYSTEMROOT" => "D:\\Win\\" })
    assert_equal "C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe",
                 Nanosandbox.windows_powershell(env: {})
    assert_equal ["bash", "/x.sh"], Nanosandbox.provisioner_command("/x.sh", windows: false)
  end

  def test_provisioner_env_pins_version
    assert_equal({ "NANOSB_VERSION" => Nanosandbox::VERSION }, Nanosandbox.provisioner_env(env: {}))
    assert_equal({ "NANOSB_VERSION" => Nanosandbox::VERSION },
                 Nanosandbox.provisioner_env(env: { "NANOSB_VERSION" => "" }))
    assert_equal({}, Nanosandbox.provisioner_env(env: { "NANOSB_VERSION" => "9.9.9" }))
  end

  def test_endpoint_and_stop_signal
    assert_equal "C:\\Temp\\nanosb-e2e-1\\helper.sock",
                 Nanosandbox.helper_endpoint("C:/Temp/nanosb-e2e-1", windows: true)
    assert_equal "/tmp/x/helper.sock", Nanosandbox.helper_endpoint("/tmp/x", windows: false)
    assert_equal "KILL", Nanosandbox.stop_signal(windows: true)
    assert_equal "TERM", Nanosandbox.stop_signal(windows: false)
  end

  # A stand-in helper: creates the endpoint file it is given (`serve --socket
  # <path>`), then waits until the file is removed (60 s at most). On Windows
  # a .cmd wrapper runs it (ManagedRuntime spawns a program, not a script).
  def stub_helper(body)
    rb = File.join(@tmp, "stub.rb")
    File.write(rb, body)
    if Nanosandbox.windows?
      cmd = File.join(@tmp, "stub-runtime.cmd")
      File.write(cmd, "@\"#{RbConfig.ruby.tr('/', '\\')}\" \"#{rb.tr('/', '\\')}\" %*\r\n")
      return cmd
    end
    sh = File.join(@tmp, "stub-runtime")
    File.write(sh, "#!/bin/sh\nexec \"#{RbConfig.ruby}\" \"#{rb}\" \"$@\"\n")
    File.chmod(0o755, sh)
    sh
  end

  def test_managed_runtime_lifecycle_with_stub_helper
    stub = stub_helper(<<~'RUBY')
      path = ARGV[2]
      File.open(path, "wb") { |f| f.write("") }
      deadline = Time.now + 60
      sleep 0.1 while File.exist?(path) && Time.now < deadline
    RUBY
    rt = Nanosandbox::ManagedRuntime.new(binary: stub, wait_secs: 30)
    begin
      assert File.exist?(rt.socket)
      assert rt.alive?
      assert_equal "helper.sock", File.basename(rt.socket.tr("\\", "/"))
      assert_equal Nanosandbox.helper_endpoint(rt.dir), rt.socket
    ensure
      rt.close
    end
    refute rt.alive?
    refute File.exist?(rt.dir)
    rt.close # idempotent
  end

  def test_managed_runtime_reports_early_exit
    stub = stub_helper("exit 3\n")
    err = assert_raises(RuntimeError) { Nanosandbox::ManagedRuntime.new(binary: stub, wait_secs: 30) }
    assert_includes err.message, "exited"
  end
end
