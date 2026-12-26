# frozen_string_literal: true

# Unit tests of live.rb, the support of the live tests: no helper, no sandbox.

require "minitest/autorun"
require_relative "live"

class LiveSupportTest < Minitest::Test
  def fail_with(message)
    -> { raise Live::Failure, message }
  end

  def test_a_failure_and_a_failed_clean_up_are_both_reported
    both = assert_raises(Live::Failure) { Live.then_clean_up(fail_with("the real one"), fail_with("the other")) }
    assert_equal "the real one\n--- the clean-up failed: the other", both.message
    cleaned = false
    one = assert_raises(Live::Failure) { Live.then_clean_up(fail_with("the real one"), -> { cleaned = true }) }
    assert_equal ["the real one", true], [one.message, cleaned]
    other = assert_raises(Live::Failure) { Live.then_clean_up(-> {}, fail_with("the other")) }
    assert_equal "the clean-up failed: the other", other.message
  end

  def test_only_the_exact_run_id_is_ours
    names = %w[go1 go1-a go1x go10-a ago1 go]
    assert_equal(%w[go1 go1-a], names.select { |name| Live.of_run?(name, "go1") })
  end

  def test_a_corpus_that_checks_nothing_is_refused
    Dir.mktmpdir("nsb-") do |folder|
      assert_match(/no cases in/, assert_raises(Live::Failure) { Live.cases(folder) }.message)
      { [] => /x has no steps/,
        [{ "op" => "state", "start" => "s", "expect" => "running" }] =>
          /s expects something and is never joined/ }.each do |steps, why|
        File.write(File.join(folder, "x.json"), JSON.generate("steps" => steps))
        assert_match(why, assert_raises(Live::Failure) { Live.steps_of("x", folder) }.message)
      end
    end
  end
end
