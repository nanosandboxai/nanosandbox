# frozen_string_literal: true

# Quickstart: create a sandbox, exec, write/read a file, read logs, clean up.
#
#   ruby -I sdk/ruby/lib sdk/ruby/examples/quickstart.rb [socket]
#
# With a socket argument (or NANOSB_SOCKET) the example connects to a running
# helper; otherwise it starts one with ManagedRuntime and stops it at the end.
# The image is NANOSB_EXAMPLE_IMAGE (default docker.io/library/alpine:latest).
# Runs unchanged on macOS, Linux and Windows.

require "nanosandbox"
require "nanosandbox/runtime"

LANG_NAME = "ruby"

# Connects to ARGV[0] / NANOSB_SOCKET, or starts a ManagedRuntime.
# Returns [client, runtime or nil].
def open_client
  socket_path = ARGV[0] || ENV["NANOSB_SOCKET"]
  if socket_path && !socket_path.empty?
    begin
      client = Nanosandbox::SandboxClient.connect(socket_path)
    rescue SystemCallError, IOError => e
      raise "cannot connect to helper at #{socket_path}: #{e.message}"
    end
    puts "mode: connect #{socket_path}"
    return [client, nil]
  end

  runtime = Nanosandbox::ManagedRuntime.new
  begin
    client = Nanosandbox::SandboxClient.connect(runtime.socket)
  rescue Exception # rubocop:disable Lint/RescueException
    runtime.close
    raise
  end
  puts "mode: managed #{runtime.socket}"
  [client, runtime]
end

def sandbox_exists?(client, name)
  client.get(name)
  true
rescue Nanosandbox::NanosbError => e
  return false if e.is_not_found?

  raise
end

def print_lines(text)
  text.to_s.each_line { |line| puts "  | #{line.chomp}" }
end

def run
  client, runtime = open_client
  name = "example-#{LANG_NAME}-#{Process.pid}"
  begin
    puts "protocol: #{client.protocol_version}"
    puts "capabilities: #{client.capabilities.join(',')}"

    image = ENV.fetch("NANOSB_EXAMPLE_IMAGE", "docker.io/library/alpine:latest")
    box = client.create(
      "image" => image, "name" => name, "cpus" => 1, "memory_mb" => 512, "detached" => true
    )
    puts "created #{box.name} (#{box.state})"

    result = box.exec("sh", ["-c", "echo hello from #{LANG_NAME} SDK; uname -sm"])
    puts "exec exit=#{result['exit_code']}"
    print_lines(result["stdout"])

    content = "written by the #{LANG_NAME} SDK\n"
    box.fs_write("/tmp/example.txt", content)
    read_back = box.fs_read_to_string("/tmp/example.txt")
    puts "fs read: #{read_back.strip}"
    raise "fs read mismatch: expected #{content.inspect}, got #{read_back.inspect}" unless read_back == content

    lines = box.logs(5)
    puts "logs: #{lines.length} lines"
    lines.each { |line| puts "  | #{line['data'].to_s.chomp}" }

    box.stop
    puts "stopped"
    box.remove(true)
    puts "removed"
  ensure
    begin
      client.sandbox(name).remove(true) if sandbox_exists?(client, name)
    rescue StandardError => e # cleanup must not hide the original error
      warn "cleanup: #{e.message}"
    end
    runtime&.close
  end
  puts "OK"
end

begin
  run
rescue StandardError => e
  warn "error: #{e.class}: #{e.message}"
  exit 1
end
