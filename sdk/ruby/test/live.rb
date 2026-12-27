# frozen_string_literal: true

# Runs the shared live corpus (sdk/conformance/live/*.json) through the Ruby
# SDK, against a real helper and real sandboxes. The format of a case and the
# meaning of its steps: sdk/conformance/README.md, "The live corpus".

require "digest"
require "fileutils"
require "json"
require "minitest"
require "securerandom"
require "tmpdir"

$LOAD_PATH.unshift(File.expand_path("../lib", __dir__))
require "nanosandbox"
require "nanosandbox/runtime"

module Live
  LANGUAGE = "ruby"
  ENABLED = ENV["NANOSB_E2E"] == "1"
  WHY_NOT = "a live test: set NANOSB_E2E=1 to run it (docs/ci.md)"
  IMAGE = ENV["NANOSB_TEST_IMAGE"].to_s.empty? ? "library/alpine:latest" : ENV["NANOSB_TEST_IMAGE"]
  CONFORMANCE = File.expand_path("../../conformance", __dir__)
  LIVE = File.join(CONFORMANCE, "live")
  # Part of every name the tests give: scripts/sdk/live.py removes what is left by it.
  RUN = ENV["NANOSB_LIVE_RUN"].to_s.empty? ? "rb#{SecureRandom.hex(4)}" : ENV["NANOSB_LIVE_RUN"]
  LIMIT = 60 # seconds for a step
  CREATE_LIMIT = 180 # the first one pulls the image

  class Failure < StandardError; end

  module_function

  # The helper to test. One that is asked for and missing is a failure, never a
  # reason to take another one, to download one or to skip.
  def helper_bin
    asked = ENV["NANOSB_RUNTIME_BIN"].to_s
    raise Failure, "NANOSB_RUNTIME_BIN=#{asked}: there is no such helper" unless asked.empty? || File.file?(asked)

    Nanosandbox.find_runtime_bin || raise(Failure, "no nanosb-runtime: set NANOSB_RUNTIME_BIN or NANOSB_HOME")
  end

  # Work in a thread of its own; `finish` gives its result or raises its error.
  def background(&work)
    Thread.new(&work).tap { |thread| thread.report_on_exception = false }
  end

  def finish(what, seconds, thread)
    raise Failure, "no end after #{seconds} s: #{what}" unless thread.join(seconds)

    thread.value
  end

  # The block's result, or a failure when it takes longer than `seconds`.
  def limited(what, seconds, &work)
    finish(what, seconds, background(&work))
  end

  def tail(path, lines = 40)
    File.read(path, encoding: "UTF-8").scrub.lines.last(lines).join
  rescue SystemCallError => e
    "(#{e.message})"
  end

  # What the runtime says about these sandboxes.
  def box_logs(names)
    names.product(["state.json", "logs/supervisor.log"]).map do |name, file|
      path = File.join(Nanosandbox.nanosb_home, "sandboxes", name, file)
      File.exist?(path) ? "\n--- #{name}/#{file}\n#{tail(path)}" : ""
    end.join
  end

  # `limited`, whose failure shows what the runtime says about `names`.
  def with_logs(names, what, seconds, &work)
    limited(what, seconds, &work)
  rescue StandardError, Minitest::Assertion => e
    raise Failure, "#{e.class}: #{e.message}\n#{(e.backtrace || []).first(3).join("\n")}#{box_logs(names)}"
  end

  # Whether a sandbox, volume or snapshot is of this run: exactly its id.
  def of_run?(name, run)
    name == run || name.start_with?("#{run}-")
  end

  # Remove every sandbox of `run`, and its snapshots and volumes. Returns the
  # names of the sandboxes.
  def clean_up(socket, run)
    limited("clean up", LIMIT) do
      client = Nanosandbox::SandboxClient.connect(socket)
      client.snapshots.each do |s|
        client.sandbox(run).snapshot_remove(s["id"]) if of_run?(s["id"], run) || of_run?(s["sandbox"], run)
      end
      names = client.list(true).map { |s| s["name"] }.select { |n| of_run?(n, run) }
      names.each do |name|
        box = client.sandbox(name)
        begin # a running sandbox answers for the volumes
          volumes = box.volume_list.map { |v| v["name"] }
          volumes.each { |v| box.volume_remove(v) if of_run?(v, run) }
        rescue Nanosandbox::NanosbError
          nil # it has ended
        end
        box.remove(true)
      end
    end
  end

  # `work`, then `clean` however that ended. When both fail, both are reported.
  def then_clean_up(work, clean)
    problems = []
    [[work, ""], [clean, "the clean-up failed: "]].each do |step, title|
      begin
        step.call
      rescue StandardError, Minitest::Assertion => e
        problems << "#{title}#{e.message}"
      end
    end
    raise Failure, problems.join("\n--- ") unless problems.empty?
  end

  # A helper of our own whose output is kept, for the report of a failure
  # (`ManagedRuntime` is tested by test_e2e.rb and test_first_use.rb).
  class Helper
    attr_reader :socket, :log

    def initialize
      binary = Live.helper_bin
      @dir = Dir.mktmpdir("nsb-#{RUN}-")
      @socket = Nanosandbox.helper_endpoint(@dir)
      @log = File.join(@dir, "helper.log")
      env = { "NANOSB_HELPER_LOG" => nil } # its log comes here
      @ended = Process.detach(spawn(env, binary, "serve", "--socket", @socket, %i[out err] => [@log, "w"]))
      deadline = Time.now + 30
      until File.exist?(@socket)
        if !@ended.alive? || Time.now > deadline
          said = Live.tail(@log)
          close
          raise Failure, "#{binary} serves no socket; it said:\n#{said}"
        end
        sleep 0.05
      end
    end

    def close
      [Nanosandbox.stop_signal, "KILL"].each do |signal|
        next unless @ended.alive?

        begin
          Process.kill(signal, @ended.pid)
        rescue SystemCallError
          nil
        end
        @ended.join(5)
      end
      FileUtils.remove_entry(@dir, true)
    end
  end

  def data_of(spec)
    return spec.b if spec.is_a?(String)
    return (spec["repeat"] * spec["times"]).b if spec.key?("repeat")

    x = spec["seed"]
    Array.new(spec["random"]) do
      x = (x * 1_664_525 + 1_013_904_223) & 0xffffffff
      x >> 24
    end.pack("C*")
  end

  def digest(data)
    { "bytes" => data.bytesize, "sha256" => Digest::SHA256.hexdigest(data) }
  end

  def result_of(res, step = {})
    out = %w[exit_code stdout stderr].map { |key| [key, res[key]] }.to_h
    %w[stdout stderr].each { |key| out[key] = Live.digest(out[key]) } if step["digest"]
    out
  end

  # The value with ${name} replaced in every string.
  def filled(value, names)
    case value
    when String then value.gsub(/\$\{(\w+)\}/) { |whole| names.fetch(Regexp.last_match(1), whole) }
    when Array then value.map { |v| filled(v, names) }
    when Hash then value.map { |k, v| [filled(k, names), filled(v, names)] }.to_h
    else value
    end
  end

  # One run of one case.
  class Case
    attr_reader :client, :names, :vars, :output
    attr_accessor :session, :console

    def initialize(client, name, run, folder)
      @client = client
      @steps = Live.steps_of(name)
      @run = run
      @vars = { "run" => run, "image" => IMAGE, "tmp" => folder }
      @names = []
      @tasks = {}
      @output = {}
      @console = +""
    end

    def run
      @steps.each.with_index(1) do |step, number|
        begin
          step(step)
        rescue StandardError => e
          raise Failure, "step #{number}, #{JSON.generate(step)[0, 600]}:\n#{e.class}: #{e.message}" \
                         "#{Live.box_logs(@names)}"
        end
      end
      @session&.close
    end

    def step(step)
      limit = step["limit"] || (step["op"] == "create" ? CREATE_LIMIT : LIMIT)
      if step["op"] == "join"
        Live.finish(step["of"], limit, @tasks.fetch(step["of"]))
      elsif step["start"]
        @output[step["start"]] = +""
        @tasks[step["start"]] = Live.background { check(step) }
      else
        Live.limited(step["op"], limit) { check(step) }
      end
    end

    def check(step)
      (step["times"] || 1).times do |i|
        now = Live.filled(step, @vars.merge("i" => i.to_s))
        begin
          got = OPS.fetch(now["op"]).call(self, now)
        rescue Nanosandbox::NanosbError => e
          raise unless e.code == now["error"]

          next
        end
        raise Failure, "expected the error #{now['error']}, got #{got.inspect[0, 2000]}" if now["error"]
        next if got == now["expect"]

        raise Failure, "expected #{now['expect'].inspect[0, 2000]}\ngot      #{got.inspect[0, 2000]}"
      end
    end

    def box(step)
      @client.sandbox(step["box"])
    end

    # Only this run's sandboxes: other tests may use the same machine.
    def states(sandboxes)
      ours = sandboxes.select { |s| Live.of_run?(s["name"], @run) }
      ours.map { |s| [s["name"], s["state"]] }.to_h
    end

    def ours(items, key)
      items.map { |item| item[key] }.select { |id| Live.of_run?(id, @run) }.sort
    end

    def streamed(step)
      got = { "stdout" => +"", "stderr" => +"" }
      code = yield(lambda do |event|
        next unless got.key?(event["event"])

        got[event["event"]] << event["data"]
        @output[step["start"]] << event["data"] if step["start"]
      end)
      Live.result_of(got.merge("exit_code" => code), step)
    end

    def lines(lines, step)
      cursors = lines.map { |line| line["cursor"] }
      raise Failure, "cursors that do not rise: #{cursors}" unless cursors == cursors.uniq.sort

      ours = lines.select { |line| line["data"].start_with?(step["prefix"]) }
      ours.map { |line| { "source" => line["source"], "data" => line["data"] } }
    end
  end

  # A step that answers nothing.
  def self.done
    lambda do |c, s|
      yield c, s
      nil
    end
  end

  # Every step this SDK can do. One that is not here must be `missing` for this
  # language in live-methods.json.
  OPS = {
    "create" => done do |c, s|
      c.names << s["box"] unless c.names.include?(s["box"])
      spec = { "image" => IMAGE, "name" => s["box"], "cpus" => 1, "memory_mb" => 256, "detached" => true }
      c.client.create(spec.merge(s["spec"] || {}))
    end,
    "state" => ->(c, s) { c.box(s).state },
    "get" => lambda do |c, s|
      deadline = Time.now + LIMIT - 5
      info = c.client.get(s["box"])
      until info["state"] == (s["until"] || info["state"]) || Time.now > deadline
        sleep 0.05
        info = c.client.get(s["box"])
      end
      { "name" => info["name"], "state" => info["state"], "paused" => info["paused"] || false,
        "labels" => info["labels"] }
    end,
    "list" => ->(c, _) { c.states(c.client.list(true)) },
    "list_label" => ->(c, s) { c.states(c.client.list_with_label(s["label"], true)) },
    "start" => done { |c, s| c.box(s).start },
    "stop" => done { |c, s| c.box(s).stop(s["force"] || false) },
    "restart" => done { |c, s| c.box(s).restart },
    "pause" => done { |c, s| c.box(s).pause },
    "resume" => done { |c, s| c.box(s).resume },
    "kill_with" => done { |c, s| c.box(s).kill_with(s["signal"]) },
    "wait" => lambda do |c, s|
      res = c.box(s).wait(s["timeout"])
      { "exit_code" => res[:exit_code], "state" => res[:state] }
    end,
    "wait_until_stopped" => done { |c, s| c.box(s).wait_until_stopped(s["timeout"]) },
    "remove" => done { |c, s| c.box(s).remove(s["force"] || false) },
    "exec" => ->(c, s) { result_of(c.box(s).exec(s["command"], s["args"]), s) },
    "exec_with" => ->(c, s) { result_of(c.box(s).exec_with(s["request"]), s) },
    "shell" => ->(c, s) { result_of(c.box(s).shell(s["script"]), s) },
    "exec_stream" => lambda do |c, s|
      req = { "command" => s["command"], "args" => s["args"] }
      c.streamed(s) { |on| c.box(s).exec_stream(req, &on) }
    end,
    "shell_stream" => ->(c, s) { c.streamed(s) { |on| c.box(s).shell_stream(s["script"], &on) } },
    "seen" => done do |c, s|
      deadline = Time.now + LIMIT - 5
      until c.output[s["of"]].include?(s["text"])
        raise Failure, "not seen; so far: #{c.output[s['of']].inspect}" if Time.now > deadline

        sleep 0.02
      end
    end,
    "attach" => done { |c, s| c.session = c.box(s).attach_session },
    "attach_input" => done { |c, s| c.session.send_input(s["data"]) },
    "attach_resize" => done { |c, s| c.session.resize(s["cols"], s["rows"]) },
    "attach_read" => done do |c, s|
      until c.console.include?(s["until"])
        event = c.session.read_events
        raise Failure, "the console ended: #{c.console.inspect}" if event.nil?

        c.console << event["data"].to_s
      end
    end,
    "attach_end" => done { |c, _| nil until c.session.read_events.nil? },
    "fs_read" => ->(c, s) { digest(c.box(s).fs_read(s["path"])) },
    "fs_read_range" => ->(c, s) { digest(c.box(s).fs_read_range(s["path"], s["offset"], s["length"])) },
    "fs_read_stream" => lambda do |c, s|
      chunks = []
      c.box(s).fs_read_stream(s["path"], s["chunk"]) { |chunk| chunks << chunk }
      { "chunks" => chunks.map(&:bytesize) }.merge(digest(chunks.join))
    end,
    "fs_read_to_string" => lambda do |c, s|
      text = c.box(s).fs_read_to_string(s["path"])
      s["digest"] ? digest(text) : text
    end,
    "fs_write" => done do |c, s|
      data = data_of(s["data"])
      size = s["pieces"] || data.bytesize
      (0...data.bytesize).step(size) do |at|
        c.box(s).fs_write(s["path"], data.byteslice(at, size), s["append"] || at.positive?)
      end
    end,
    "fs_write_stream" => done { |c, s| c.box(s).fs_write_stream(s["path"], data_of(s["data"]), s["chunk"]) },
    "fs_list" => lambda do |c, s|
      c.box(s).fs_list(s["path"]).map { |e| [e["name"], e["is_dir"] ? "dir" : e["size"]] }.to_h
    end,
    "fs_stat" => lambda do |c, s|
      stat = c.box(s).fs_stat(s["path"])
      { "is_dir" => stat["is_dir"], "size" => stat["size"] }
    end,
    "fs_exists" => ->(c, s) { c.box(s).fs_exists(s["path"]) },
    "fs_mkdir" => done { |c, s| c.box(s).fs_mkdir(s["path"], s["recursive"]) },
    "fs_remove" => done { |c, s| c.box(s).fs_remove(s["path"]) },
    "fs_remove_dir" => done { |c, s| c.box(s).fs_remove_dir(s["path"], s["recursive"]) },
    "fs_copy" => done { |c, s| c.box(s).fs_copy(s["from"], s["to"]) },
    "fs_rename" => done { |c, s| c.box(s).fs_rename(s["from"], s["to"]) },
    "fs_copy_from_host" => done { |c, s| c.box(s).fs_copy_from_host(s["host_path"], s["path"]) },
    "fs_copy_to_host" => done { |c, s| c.box(s).fs_copy_to_host(s["path"], s["host_path"]) },
    "host_read" => ->(_, s) { File.binread(s["path"]).force_encoding(Encoding::UTF_8) },
    "host_write" => done { |_, s| File.binwrite(s["path"], data_of(s["data"])) },
    "logs" => ->(c, s) { c.lines(c.box(s).logs(s["tail"]), s) },
    "logs_with" => lambda do |c, s|
      cursor = nil
      if s["after"]
        cursor = c.box(s).logs_with.find { |line| line["data"] == s["after"] }["cursor"] + 1
      end
      c.lines(c.box(s).logs_with(nil, cursor, s["source"]), s)
    end,
    "logs_follow" => lambda do |c, s|
      got = []
      c.box(s).logs_follow do |line|
        next unless line["data"].start_with?(s["prefix"])

        got << line["data"]
        c.output[s["start"]] << "#{line['data']}\n"
      end
      got
    end,
    "metrics" => lambda do |c, s|
      sample = c.box(s).metrics
      { "cpus" => sample["cpus"], "memory_total_bytes" => sample["memory_total_bytes"] }
    end,
    "volume_create" => done do |c, s|
      volume = c.box(s).volume_create(s["volume"])
      c.vars[s["save"]] = volume["dir"] if s["save"]
    end,
    "volume_list" => ->(c, s) { c.ours(c.box(s).volume_list, "name") },
    "volume_get" => ->(c, s) { c.box(s).volume_get(s["volume"])["name"] },
    "volume_remove" => done { |c, s| c.box(s).volume_remove(s["volume"]) },
    "secret_set" => done { |c, s| c.box(s).secret_set(s["key"], s["value"]) },
    "secret_list" => ->(c, s) { c.box(s).secret_list.map { |e| [e["key"], e["value"].to_s] }.to_h },
    "secret_remove" => done { |c, s| c.box(s).secret_remove(s["key"]) },
    "snapshot_create" => ->(c, s) { c.box(s).snapshot_create(s["snapshot"])["id"] },
    "snapshots" => ->(c, _) { c.ours(c.client.snapshots, "id") },
    "snapshot_restore" => done do |c, s|
      c.names << s["to"]
      c.box(s).snapshot_restore(s["snapshot"], s["to"])
    end,
    "snapshot_remove" => done { |c, s| c.box(s).snapshot_remove(s["snapshot"]) }
  }.freeze

  def read_json(path)
    JSON.parse(File.read(File.join(CONFORMANCE, path), encoding: "UTF-8"))
  end

  # A case that checks nothing is refused.
  def steps_of(name, folder = LIVE)
    steps = JSON.parse(File.read(File.join(folder, "#{name}.json"), encoding: "UTF-8"))["steps"]
    raise Failure, "#{name} has no steps" if steps.empty?

    joined = steps.select { |s| s["op"] == "join" }.map { |s| s["of"] }
    steps.each do |s|
      next if s["start"].nil? || joined.include?(s["start"]) || !(s.key?("expect") || s.key?("error"))

      raise Failure, "#{name}: #{s['start']} expects something and is never joined"
    end
  end

  def cases(folder = LIVE)
    found = Dir.children(folder).grep(/\.json\z/).map { |f| File.basename(f, ".json") }.sort
    raise Failure, "no cases in #{folder}" if found.empty?

    found
  end

  # The steps live-methods.json says this SDK has no method for.
  def missing_ops
    read_json("live-methods.json")["ops"].select { |_, e| (e["missing"] || []).include?(LANGUAGE) }.keys.sort
  end

  def missing_for(name)
    (steps_of(name).map { |s| s["op"] }.uniq - ["join"] - OPS.keys).sort
  end
end
