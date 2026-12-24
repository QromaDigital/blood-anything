# frozen_string_literal: true

module Text
  # @param text [String]
  # @return [String]
  def self.slug(text)
    text.downcase(:ascii).scan(/[a-z0-9]+/).join("-")
  end

  # @param a [Integer]
  # @param b [Integer]
  # @return [Integer]
  def self.gcd(a, b)
    a, b = b, a % b while b != 0
    a
  end

  # @param xs [Array<Float>]
  # @return [Float]
  def self.mean(xs)
    raise ArgumentError, "empty" if xs.empty?

    sum = 0.0
    xs.each { |x| sum += x }
    sum / xs.length
  end

  # @param line [String]
  # @return [Array<String>]
  def self.fields(line)
    line.split(",", -1)
  end
end
