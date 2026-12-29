// Uses a cluster while slots move and servers change or stop, and a server that starts again.
package main

import (
	"context"
	"fmt"
	"reflect"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	"github.com/redis/go-redis/v9"
)

var x = context.Background()

type server struct {
	id, primary string
	port        int
	ranges      [][2]int
}

func check(name string, call func() error) {
	result := "ok"
	if e := call(); e != nil {
		result = strings.ReplaceAll(e.Error(), "\n", "~")
	}
	fmt.Println(name + "\t" + result)
}

func expect(actual, expected any) error {
	if !reflect.DeepEqual(actual, expected) {
		return fmt.Errorf("%v instead of %v", actual, expected)
	}
	return nil
}

func until(seconds int, call func() error) error {
	end := time.Now().Add(time.Duration(seconds) * time.Second)
	for {
		e := call()
		if e == nil || time.Now().After(end) {
			return e
		}
		time.Sleep(100 * time.Millisecond)
	}
}

func ask(port int, words ...any) *redis.Cmd {
	client := redis.NewClient(&redis.Options{Addr: fmt.Sprintf("127.0.0.1:%d", port), MaxRetries: -1, ReadTimeout: 10 * time.Second})
	defer client.Close()
	return client.Do(x, words...)
}

// The primary of a slot, one of its replicas and another primary.
func findServers(slot int, ports ...int) (owner, replica, other server, e error) {
	if len(ports) == 0 {
		ports = []int{7001, 7002, 7003, 7004, 7005, 7006}
	}
	var text string
	for _, port := range ports {
		if text, e = ask(port, "CLUSTER", "NODES").Text(); e == nil {
			break
		}
	}
	if e != nil {
		return
	}
	var servers []server
	for _, line := range strings.Split(strings.TrimSpace(text), "\n") {
		words := strings.Split(line, " ")
		if strings.Contains(words[2], "fail") {
			continue
		}
		address, _, _ := strings.Cut(words[1], "@")
		_, port, _ := strings.Cut(address, ":")
		one := server{id: words[0], primary: words[3]}
		one.port, _ = strconv.Atoi(port)
		for _, word := range words[8:] {
			if strings.HasPrefix(word, "[") {
				continue
			}
			first, last, found := strings.Cut(word, "-")
			if !found {
				last = first
			}
			var ends [2]int
			ends[0], _ = strconv.Atoi(first)
			ends[1], _ = strconv.Atoi(last)
			one.ranges = append(one.ranges, ends)
		}
		servers = append(servers, one)
	}
	for _, one := range servers {
		owns := false
		for _, ends := range one.ranges {
			owns = owns || ends[0] <= slot && slot <= ends[1]
		}
		if owns {
			owner = one
		} else if len(one.ranges) > 0 {
			other = one
		}
	}
	for _, one := range servers {
		if one.primary == owner.id {
			replica = one
		}
	}
	return
}

func underLoad(client *redis.ClusterClient, key string, disturb func() error) error {
	var acknowledged atomic.Int64
	var stopped atomic.Bool
	var work sync.WaitGroup
	for range 4 {
		work.Add(1)
		go func() {
			defer work.Done()
			for !stopped.Load() {
				if client.Incr(x, key).Err() == nil {
					acknowledged.Add(1)
				} else {
					time.Sleep(10 * time.Millisecond)
				}
			}
		}()
	}
	expectMore := func(than int64) error {
		return until(30, func() error {
			if done := acknowledged.Load(); done <= than {
				return fmt.Errorf("no write succeeds, %d did before", done)
			}
			return nil
		})
	}
	e := expectMore(100)
	if e == nil {
		e = disturb()
	}
	if e == nil {
		e = expectMore(acknowledged.Load() + 100)
	}
	stopped.Store(true)
	work.Wait()
	if e != nil {
		return e
	}
	return until(30, func() error {
		value, e := client.Get(x, key).Int64()
		if e == nil && value < acknowledged.Load() {
			e = fmt.Errorf("%d writes were acknowledged, %d are left", acknowledged.Load(), value)
		}
		return e
	})
}

func write(client *redis.ClusterClient, name string, count int) error {
	for number := range count {
		if e := client.Set(x, fmt.Sprint(name, number), number, 0).Err(); e != nil {
			return e
		}
	}
	return nil
}

func read(client *redis.ClusterClient, name string, count int) error {
	for number := range count {
		e := until(30, func() error {
			value, e := client.Get(x, fmt.Sprint(name, number)).Int()
			if e != nil {
				return e
			}
			return expect(value, number)
		})
		if e != nil {
			return e
		}
	}
	return nil
}

func first(errors ...error) error {
	for _, e := range errors {
		if e != nil {
			return e
		}
	}
	return nil
}

func moveSlot(cluster *redis.ClusterClient) error {
	if e := write(cluster, "{m}:", 200); e != nil {
		return e
	}
	slot, e := ask(7001, "CLUSTER", "KEYSLOT", "{m}").Int()
	if e != nil {
		return e
	}
	source, _, target, e := findServers(slot)
	if e != nil {
		return e
	}
	e = underLoad(cluster, "{m}:count", func() error {
		e := first(
			ask(target.port, "CLUSTER", "SETSLOT", slot, "IMPORTING", source.id).Err(),
			ask(source.port, "CLUSTER", "SETSLOT", slot, "MIGRATING", target.id).Err(),
		)
		for e == nil {
			var keys []any
			keys, e = ask(source.port, "CLUSTER", "GETKEYSINSLOT", slot, 10).Slice()
			if e != nil || len(keys) == 0 {
				break
			}
			words := []any{"MIGRATE", "127.0.0.1", target.port, "", 0, 5000, "KEYS"}
			e = ask(source.port, append(words, keys...)...).Err()
		}
		if e != nil {
			return e
		}
		return first(
			ask(target.port, "CLUSTER", "SETSLOT", slot, "NODE", target.id).Err(),
			ask(source.port, "CLUSTER", "SETSLOT", slot, "NODE", target.id).Err(),
		)
	})
	if e != nil {
		return e
	}
	owner, _, _, e := findServers(slot, target.port)
	return first(e, expect(owner.port, target.port), read(cluster, "{m}:", 200))
}

func failOver(cluster *redis.ClusterClient) error {
	slot, e := ask(7001, "CLUSTER", "KEYSLOT", "{f}").Int()
	if e != nil {
		return e
	}
	_, replica, _, e := findServers(slot)
	if e != nil {
		return e
	}
	return underLoad(cluster, "{f}:count", func() error {
		if e := ask(replica.port, "CLUSTER", "FAILOVER").Err(); e != nil {
			return e
		}
		return until(30, func() error {
			owner, _, _, e := findServers(slot, replica.port)
			return first(e, expect(owner.port, replica.port))
		})
	})
}

func losePrimary(cluster *redis.ClusterClient) error {
	slot, e := ask(7001, "CLUSTER", "KEYSLOT", "{k}").Int()
	if e != nil {
		return e
	}
	primary, replica, _, e := findServers(slot)
	if e = first(e, write(cluster, "{k}:", 50)); e != nil {
		return e
	}
	e = until(30, func() error {
		here, e := ask(primary.port, "DBSIZE").Int()
		there, e2 := ask(replica.port, "DBSIZE").Int()
		return first(e, e2, expect(there, here))
	})
	if e != nil {
		return e
	}
	ask(primary.port, "SHUTDOWN", "NOSAVE")
	e = until(30, func() error { return cluster.Set(x, "{k}:after", 1, 0).Err() })
	return first(e, read(cluster, "{k}:", 50))
}

func manyRoutines() error {
	client := redis.NewClient(&redis.Options{Addr: "127.0.0.1:6379"})
	defer client.Close()
	var work sync.WaitGroup
	for range 50 {
		work.Add(1)
		go func() {
			defer work.Done()
			for range 200 {
				client.Incr(x, "routines")
			}
		}()
	}
	work.Wait()
	value, e := client.Get(x, "routines").Int()
	return first(e, expect(value, 10000))
}

func reconnect() error {
	client := redis.NewClient(&redis.Options{Addr: "127.0.0.1:6379"})
	defer client.Close()
	subscriber := client.Subscribe(x, "news")
	defer subscriber.Close()
	if _, e := subscriber.Receive(x); e != nil {
		return e
	}
	messages := subscriber.Channel()
	if e := client.Set(x, "before", 1, 0).Err(); e != nil {
		return e
	}
	ask(6379, "SHUTDOWN", "NOSAVE")
	if e := until(30, func() error { return client.Set(x, "after", 2, 0).Err() }); e != nil {
		return e
	}
	values, e := client.MGet(x, "before", "after").Result()
	if e = first(e, expect(values, []any{nil, "2"})); e != nil {
		return e
	}
	return until(30, func() error {
		if e := client.Publish(x, "news", "hello").Err(); e != nil {
			return e
		}
		select {
		case message := <-messages:
			return expect(message.Payload, "hello")
		case <-time.After(500 * time.Millisecond):
			return fmt.Errorf("no message after the restart")
		}
	})
}

func main() {
	addresses := []string{"127.0.0.1:7001"}
	cluster := redis.NewClusterClient(&redis.ClusterOptions{Addrs: addresses})
	reader := redis.NewClusterClient(&redis.ClusterOptions{Addrs: addresses, ReadOnly: true})
	check("keys on all servers", func() error {
		return first(write(cluster, "key:", 300), read(cluster, "key:", 300))
	})
	check("pipeline", func() error {
		_, e := cluster.Pipelined(x, func(pipe redis.Pipeliner) error {
			for number := range 100 {
				pipe.Set(x, fmt.Sprint("pipe:", number), number, 0)
			}
			return nil
		})
		return first(e, read(cluster, "pipe:", 100))
	})
	check("transaction", func() error {
		var last *redis.IntCmd
		_, e := cluster.TxPipelined(x, func(pipe redis.Pipeliner) error {
			pipe.Set(x, "{t}:a", 1, 0)
			last = pipe.Incr(x, "{t}:a")
			return nil
		})
		return first(e, expect(last.Val(), int64(2)))
	})
	check("reads from replicas", func() error {
		_, replica, _, e := findServers(0)
		if e == nil && replica.port == 0 {
			e = fmt.Errorf("there is no replica")
		}
		return first(e, read(reader, "key:", 300))
	})
	check("writes while a slot moves", func() error { return moveSlot(cluster) })
	check("writes during a failover", func() error { return failOver(cluster) })
	check("a primary is lost", func() error { return losePrimary(cluster) })
	check("50 goroutines", manyRoutines)
	check("the server starts again", reconnect)
	check("done", func() error { return nil })
}
