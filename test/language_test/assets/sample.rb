# frozen_string_literal: true
# TODO: keyword in a comment
require "json"

module Sample
  LIMIT = 0x1F

  class Shape
    attr_reader :name, :sides

    def initialize(name, sides: 4)
      @name = name
      @sides = sides
      @@count = (@@count ||= 0) + 1
    end

    def label = "#{name.capitalize}: #{sides} sides\n"

    def <=>(other)
      sides <=> other.sides
    end
  end

  def self.load(path)
    JSON.parse(File.read(path), symbolize_names: true)
  rescue Errno::ENOENT, JSON::ParserError => e
    warn %w[failed to load].join(" ") + e.message
    nil
  ensure
    $stdout.flush
  end
end

shapes = [Sample::Shape.new("square"), Sample::Shape.new("triangle", sides: 3)]
shapes.sort.each_with_index { |shape, i| puts shape.label if i.even? && shape.name =~ /^[a-z]+$/ }
text = <<~HEREDOC
  total: #{shapes.sum(&:sides)} #{:symbol} #{1_000.5e2}
HEREDOC
puts text unless text.nil?
