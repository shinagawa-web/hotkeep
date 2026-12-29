# The jobs that Sidekiq runs.
require 'sidekiq'

Sidekiq.configure_server do |config|
  config.average_scheduled_poll_interval = 1
  config[:poll_interval_average] = 1
end

class Note
  include Sidekiq::Job

  def perform(key, value) = Sidekiq.redis { |redis| redis.call('RPUSH', key, value) }
end

class FailTwice
  include Sidekiq::Job
  sidekiq_retry_in { 1 }

  def perform(key)
    count = Sidekiq.redis { |redis| redis.call('INCR', key) }
    raise 'not yet' if count < 3
  end
end

class Fail
  include Sidekiq::Job
  sidekiq_options retry: 0

  def perform = raise('wrong')
end

class Slow
  include Sidekiq::Job

  def perform(key)
    count = Sidekiq.redis { |redis| redis.call('INCR', key) }
    sleep(count == 1 ? 1000 : 0)
    Sidekiq.redis { |redis| redis.call('SET', "#{key}:done", count) }
  end
end
