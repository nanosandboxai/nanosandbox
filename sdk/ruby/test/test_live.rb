# frozen_string_literal: true

# The shared live corpus, one test for each case (see live.rb).
#
#   NANOSB_E2E=1 ruby sdk/ruby/test/test_live.rb
#   NANOSB_E2E=1 ruby sdk/ruby/test/test_live.rb -n test_attach

require "minitest/autorun"
require_relative "live"

class LiveCorpusTest < Minitest::Test
  def self.helper
    @helper ||= Live::Helper.new.tap { |h| Minitest.after_run { h.close } }
  end

  def setup
    skip Live::WHY_NOT unless Live::ENABLED
    @socket = LiveCorpusTest.helper.socket
  end

  def test_only_what_is_listed_is_missing
    assert_equal Live.missing_ops, Live.cases.flat_map { |name| Live.missing_for(name) }.uniq.sort
  end

  def run_case(name)
    Dir.mktmpdir("nsb-#{Live::RUN}-") do |folder|
      run = lambda do
        client = Live.limited("connect", 30) { Nanosandbox::SandboxClient.connect(@socket) }
        Live::Case.new(client, name, Live::RUN, folder).run
      end
      Live.then_clean_up(run, -> { Live.clean_up(@socket, Live::RUN) })
    end
  rescue Live::Failure => e
    flunk "#{name}: #{e.message}\n--- the helper\n#{Live.tail(LiveCorpusTest.helper.log)}"
  end

  Live.cases.each do |name|
    missing = Live.missing_for(name)
    if missing.empty?
      define_method("test_#{name}") { run_case(name) }
    else
      warn "MISSING #{name}: this SDK has no #{missing.join(', ')}"
    end
  end
end
