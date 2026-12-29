# Uses job queues of Sidekiq.
require 'sidekiq/api'
require_relative 'jobs'

# Only the results of the checks belong on the standard output.
Sidekiq.configure_client { |config| config.logger = Logger.new($stderr) }

def check(name)
  result = begin
    yield
    'ok'
  rescue StandardError => error
    "#{error.class}: #{error.message}".gsub("\n", '~')
  end
  puts "#{name}\t#{result}"
  $stdout.flush
end

def expect(actual, expected)
  raise "#{actual.inspect} instead of #{expected.inspect}" unless actual == expected
end

def wait_until(seconds = 10)
  limit = Time.now + seconds
  begin
    yield
  rescue StandardError
    raise if Time.now > limit

    sleep 0.1
    retry
  end
end

def call(*words) = Sidekiq.redis { |redis| redis.call(*words) }

def start_worker = spawn('sidekiq', '-r', './jobs.rb', '-c', '10', '-t', '3', out: :err)

worker = start_worker
sleep 3
abort('the worker ended') if Process.wait(worker, Process::WNOHANG)
check('many jobs') do
  Note.perform_bulk((0...1000).map { |number| ['many', number] })
  wait_until { expect(call('LLEN', 'many'), 1000) }
  expect(call('LRANGE', 'many', 0, -1).map(&:to_i).sort, (0...1000).to_a)
end
check('jobs for later') do
  start = Time.now
  Note.perform_in(2, 'later', 1)
  expect(Sidekiq::ScheduledSet.new.size, 1)
  wait_until { expect(call('LLEN', 'later'), 1) }
  raise "after #{Time.now - start} seconds" if Time.now - start < 1.9
end
check('jobs that fail are tried again') do
  # Sidekiq adds a random time to the pause before it tries again.
  FailOnce.perform_async('once')
  wait_until(30) { expect(call('GET', 'once').to_i, 2) }
  wait_until { expect(Sidekiq::RetrySet.new.size, 0) }
end
check('dead jobs') do
  Fail.perform_async
  wait_until { expect(Sidekiq::DeadSet.new.size, 1) }
  expect(Sidekiq::DeadSet.new.first.klass, 'Fail')
  Sidekiq::DeadSet.new.clear
  expect(Sidekiq::DeadSet.new.size, 0)
end
check('statistics') do
  wait_until { expect(Sidekiq::ProcessSet.new.size, 1) }
  wait_until { raise 'too few' if Sidekiq::Stats.new.processed < 1000 }
  expect(Sidekiq::Stats.new.enqueued, 0)
end
check('a stopped worker gives its job back') do
  Slow.perform_async('slow')
  wait_until { expect(call('GET', 'slow').to_i, 1) }
  Process.kill('TERM', worker)
  Process.wait(worker)
  expect(Sidekiq::Queue.new.size, 1)
  worker = start_worker
  wait_until { expect(call('GET', 'slow:done').to_i, 2) }
end
check('queues are searched and cleared') do
  Process.kill('TERM', worker)
  Process.wait(worker)
  ids = (0...100).map { |number| Note.perform_async('never', number) }
  expect(Sidekiq::Queue.new.find_job(ids[50]).args, ['never', 50])
  Sidekiq::Queue.new.find_job(ids[50]).delete
  expect(Sidekiq::Queue.new.size, 99)
  Sidekiq::Queue.new.clear
  expect(Sidekiq::Queue.new.size, 0)
end
check('done') {}
