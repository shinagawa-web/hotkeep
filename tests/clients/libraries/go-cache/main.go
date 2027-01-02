// Uses the cache inside of rueidis, which the server tells about changes.
package main

import (
	"context"
	"fmt"
	"strconv"
	"strings"
	"time"

	"github.com/redis/rueidis"
)

var (
	ctx    = context.Background()
	cached = connect(false)
	other  = connect(true)
)

func connect(withoutCache bool) rueidis.Client {
	client, err := rueidis.NewClient(rueidis.ClientOption{
		InitAddress:  []string{"127.0.0.1:6379"},
		DisableCache: withoutCache,
	})
	if err != nil {
		panic(err)
	}
	return client
}

func check(name string, call func() error) {
	result := "ok"
	if err := call(); err != nil {
		result = strings.ReplaceAll(err.Error(), "\n", "~")
	}
	fmt.Printf("%s\t%s\n", name, result)
}

func run(words ...string) error {
	return other.Do(ctx, other.B().Arbitrary(words...).Build()).Error()
}

func read(key string) (string, bool, error) {
	result := cached.DoCache(ctx, cached.B().Get().Key(key).Cache(), time.Minute)
	text, err := result.ToString()
	if rueidis.IsRedisNil(err) {
		return "nothing", result.IsCacheHit(), nil
	}
	return text, result.IsCacheHit(), err
}

func sees(key, expected string) error {
	end := time.Now().Add(10 * time.Second)
	for {
		text, _, err := read(key)
		if err == nil && text == expected {
			return nil
		}
		if time.Now().After(end) {
			return fmt.Errorf("%s instead of %s, error %v", text, expected, err)
		}
		time.Sleep(time.Millisecond)
	}
}

func keptValues() error {
	if err := run("SET", "kept", "one"); err != nil {
		return err
	}
	if err := sees("kept", "one"); err != nil {
		return err
	}
	for range 100 {
		if text, isKept, err := read("kept"); text != "one" || !isKept {
			return fmt.Errorf("%s, kept: %v, error %v", text, isKept, err)
		}
	}
	return nil
}

func changes() error {
	if err := run("SET", "changed", "0"); err != nil {
		return err
	}
	for number := range 50 {
		if err := sees("changed", strconv.Itoa(number)); err != nil {
			return err
		}
		if err := run("INCR", "changed"); err != nil {
			return err
		}
	}
	if err := run("DEL", "changed"); err != nil {
		return err
	}
	return sees("changed", "nothing")
}

func expiry() error {
	if err := run("SET", "short", "one", "PX", "300"); err != nil {
		return err
	}
	if err := sees("short", "one"); err != nil {
		return err
	}
	time.Sleep(500 * time.Millisecond)
	return sees("short", "nothing")
}

func flushes() error {
	if err := run("SET", "flushed", "one"); err != nil {
		return err
	}
	if err := sees("flushed", "one"); err != nil {
		return err
	}
	if err := run("FLUSHALL"); err != nil {
		return err
	}
	return sees("flushed", "nothing")
}

func main() {
	check("values are kept in the client", keptValues)
	check("changes of others are seen", changes)
	check("ended keys are seen", expiry)
	check("FLUSHALL is seen", flushes)
	check("done", func() error { return nil })
}
