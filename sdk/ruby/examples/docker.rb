# frozen_string_literal: true

# Docker in a sandbox: boot a Docker-enabled sandbox and run hello-world.
#
#   ruby -I sdk/ruby/lib sdk/ruby/examples/docker.rb [socket]
#
# With a socket argument (or NANOSB_SOCKET) the example connects to a running
# helper; otherwise it starts one with ManagedRuntime and stops it at the end.
# The image is NANOSB_DOCKER_IMAGE (default
# ghcr.io/nanosandboxai/nanosandbox/claude-docker:5f7d67a). Exits 2 when the
# helper does not advertise the "docker" capability.

require "nanosandbox"
require "nanosandbox/runtime"

LANG_NAME = "ruby"
DEFAULT_IMAGE = "ghcr.io/nanosandboxai/nanosandbox/claude-docker:5f7d67a"
DOCKERD_TIMEOUT_SECS = 180
DOCKERD_POLL_SECS = 3

class CapabilityMissing < StandardError; end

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

def monotonic
  Process.clock_gettime(Process::CLOCK_MONOTONIC)
end

def wait_for_dockerd(box)
  start = monotonic
  loop do
    begin
      result = box.exec("docker", ["info"])
      if result["exit_code"].zero?
        puts "dockerd ready after #{(monotonic - start).round} s"
        return
      end
      last = result["stderr"].to_s.strip
    rescue Nanosandbox::NanosbError => e # the guest may still be coming up
      last = e.message
    end
    if monotonic - start + DOCKERD_POLL_SECS > DOCKERD_TIMEOUT_SECS
      raise "dockerd not ready after #{DOCKERD_TIMEOUT_SECS} s: #{last}"
    end

    sleep DOCKERD_POLL_SECS
  end
end

def run
  client, runtime = open_client
  name = "example-docker-#{LANG_NAME}-#{Process.pid}"
  begin
    puts "protocol: #{client.protocol_version}"
    capabilities = client.capabilities
    puts "capabilities: #{capabilities.join(',')}"
    raise CapabilityMissing unless capabilities.include?("docker")

    image = ENV.fetch("NANOSB_DOCKER_IMAGE", DEFAULT_IMAGE)
    box = client.create(
      "image" => image,
      "name" => name,
      "cpus" => 2,
      "memory_mb" => 3072,
      "user" => "developer",
      "home" => "/home/developer",
      "detached" => true,
      "docker" => { "enabled" => true, "data_size_bytes" => 4_294_967_296 }
    )
    puts "created #{box.name} (#{box.state})"

    wait_for_dockerd(box)

    result = box.exec("docker", ["run", "--rm", "--network", "host", "hello-world"])
    stdout = result["stdout"].to_s
    puts "docker run exit=#{result['exit_code']}"
    print_lines(stdout)
    raise "docker run failed: #{result['stderr'].to_s.strip}" unless result["exit_code"].zero?
    raise "docker run output lacks 'Hello from Docker!'" unless stdout.include?("Hello from Docker!")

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
rescue CapabilityMissing
  puts "docker capability not advertised by this helper"
  exit 2
rescue StandardError => e
  warn "error: #{e.class}: #{e.message}"
  exit 1
end
