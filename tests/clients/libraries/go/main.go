// Uses job queues of asynq.
package main

import (
	"context"
	"errors"
	"fmt"
	"strings"
	"sync"
	"time"

	"github.com/hibiken/asynq"
)

var (
	address = asynq.RedisClientOpt{Addr: "127.0.0.1:6379"}
	lock    sync.Mutex
	done    = map[string][]string{}
)

func check(name string, call func() error) {
	result := "ok"
	if err := call(); err != nil {
		result = strings.ReplaceAll(err.Error(), "\n", "~")
	}
	fmt.Printf("%s\t%s\n", name, result)
}

func expect(actual, expected any) error {
	if fmt.Sprint(actual) != fmt.Sprint(expected) {
		return fmt.Errorf("%v instead of %v", actual, expected)
	}
	return nil
}

func until(call func() error) error {
	end := time.Now().Add(10 * time.Second)
	for {
		err := call()
		if err == nil || time.Now().After(end) {
			return err
		}
		time.Sleep(50 * time.Millisecond)
	}
}

func finished(kind string) []string {
	lock.Lock()
	defer lock.Unlock()
	return append([]string{}, done[kind]...)
}

func handle(_ context.Context, task *asynq.Task) error {
	lock.Lock()
	defer lock.Unlock()
	done[task.Type()] = append(done[task.Type()], string(task.Payload()))
	if task.Type() == "failing" && len(done["failing"]) < 3 || task.Type() == "wrong" {
		return errors.New("not yet")
	}
	return nil
}

func join(group string, tasks []*asynq.Task) *asynq.Task {
	return asynq.NewTask("joined", []byte(fmt.Sprint(group, len(tasks))))
}

func start(concurrency int) *asynq.Server {
	server := asynq.NewServer(address, asynq.Config{
		Concurrency:              concurrency,
		Queues:                   map[string]int{"high": 2, "default": 1},
		StrictPriority:           true,
		RetryDelayFunc:           func(int, error, *asynq.Task) time.Duration { return time.Second },
		DelayedTaskCheckInterval: 500 * time.Millisecond,
		TaskCheckInterval:        200 * time.Millisecond,
		GroupAggregator:          asynq.GroupAggregatorFunc(join),
		GroupGracePeriod:         time.Second,
		LogLevel:                 asynq.ErrorLevel,
	})
	if err := server.Start(asynq.HandlerFunc(handle)); err != nil {
		panic(err)
	}
	return server
}

func main() {
	client := asynq.NewClient(address)
	inspector := asynq.NewInspector(address)
	add := func(kind, text string, options ...asynq.Option) error {
		_, err := client.Enqueue(asynq.NewTask(kind, []byte(text)), options...)
		return err
	}
	check("order of queues", func() error {
		err := errors.Join(add("order", "2"), add("order", "1", asynq.Queue("high")))
		server := start(1)
		defer server.Shutdown()
		return errors.Join(err, until(func() error { return expect(finished("order"), []string{"1", "2"}) }))
	})
	server := start(20)
	check("many tasks", func() error {
		for number := range 1000 {
			if err := add("many", fmt.Sprint(number)); err != nil {
				return err
			}
		}
		if err := until(func() error { return expect(len(finished("many")), 1000) }); err != nil {
			return err
		}
		different := map[string]bool{}
		for _, text := range finished("many") {
			different[text] = true
		}
		return expect(len(different), 1000)
	})
	check("tasks for later", func() error {
		// asynq counts in whole seconds, so this can be up to one second early.
		begin := time.Now()
		if err := add("later", "", asynq.ProcessIn(2*time.Second)); err != nil {
			return err
		}
		err := until(func() error { return expect(len(finished("later")), 1) })
		return errors.Join(err, expect(time.Since(begin) >= 900*time.Millisecond, true))
	})
	check("tasks that fail", func() error {
		err := errors.Join(add("failing", ""), add("wrong", "", asynq.MaxRetry(1)))
		return errors.Join(err, until(func() error {
			archived, err := inspector.ListArchivedTasks("default")
			return errors.Join(err, expect([]int{len(finished("failing")), len(finished("wrong")), len(archived)}, []int{3, 2, 1}))
		}))
	})
	check("the same task is added once", func() error {
		once := []asynq.Option{asynq.Unique(time.Minute), asynq.ProcessIn(time.Hour)}
		if err := add("once", "", once...); err != nil {
			return err
		}
		return expect(errors.Is(add("once", "", once...), asynq.ErrDuplicateTask), true)
	})
	check("tasks that are joined", func() error {
		for range 5 {
			if err := add("part", "", asynq.Group("group")); err != nil {
				return err
			}
		}
		return until(func() error { return expect(finished("joined"), []string{"group5"}) })
	})
	check("queues are listed and removed", func() error {
		info, err := inspector.GetQueueInfo("default")
		if err != nil {
			return err
		}
		server.Shutdown()
		return errors.Join(expect([]int{info.Scheduled, info.Archived, info.Pending}, []int{1, 1, 0}), inspector.DeleteQueue("default", true))
	})
	check("done", func() error { return nil })
}
