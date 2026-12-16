# frozen_string_literal: true

# Handshake against a real helper endpoint (any OS; on Windows a named pipe).
#
# Opt-in: set NANOSB_HELPER_SOCKET to the endpoint of a running helper, e.g.
#
#   nanosb-runtime serve --socket C:\Temp\nb\helper.sock          (Windows)
#   set NANOSB_HELPER_SOCKET=C:\Temp\nb\helper.sock
#   ruby sdk/ruby/test/test_windows_helper.rb
#
# The helper may run with an empty NANOSB_DEPS_DIR: only the hello handshake
# and `list` are exercised, which need no VM. The negotiated protocol must be
# 1.1.0 (set NANOSB_HELPER_PROTOCOL=1.0.0 for an older helper or the
# conformance harness).

require "minitest/autorun"

$LOAD_PATH.unshift(File.expand_path("../lib", __dir__))
require "nanosandbox"

class HelperEndpointTest < Minitest::Test
  def endpoint
    ep = ENV["NANOSB_HELPER_SOCKET"]
    skip "set NANOSB_HELPER_SOCKET to a running helper endpoint" if ep.nil? || ep.empty?
    ep
  end

  def expected_protocol
    p = ENV["NANOSB_HELPER_PROTOCOL"]
    p.nil? || p.empty? ? "1.1.0" : p
  end

  def test_hello_ok_and_capabilities
    conn = Nanosandbox::Conn.new(endpoint)
    begin
      assert_equal "hello_ok", conn.hello["type"]
      assert_includes %w[1.0.0 1.1.0], conn.hello["protocol"]
      assert_includes conn.hello["capabilities"] || [], "lifecycle"
    ensure
      conn.close
    end
  end

  def test_client_list
    client = Nanosandbox::SandboxClient.connect(endpoint)
    assert_includes client.capabilities, "lifecycle"
    assert_equal expected_protocol, client.protocol_version
    assert_kind_of Array, client.list
  end
end
