package main

import (
	"bufio"
	"context"
	"fmt"
	"os"
	"sort"
	"strings"
	"time"

	"github.com/redis/go-redis/v9"
)

var x = context.Background()

func out(n string, f func() (any, error)) {
	v, e := f()
	s := fmt.Sprintf("%v", v)
	if e == redis.Nil {
		s = "nil"
	} else if e != nil {
		s = "ERR: " + e.Error()
	}
	fmt.Println(n + "\t" + strings.ReplaceAll(s, "\n", "~"))
}

func m(n string, f func() (any, error)) { out(n, f) }

func c(p, pw string, db int, name string) *redis.Client {
	return redis.NewClient(&redis.Options{Addr: "127.0.0.1:" + p, Password: pw, DB: db, ClientName: name})
}

func two(a any, e error, b any, e2 error) (any, error) {
	if e == nil {
		e = e2
	}
	return []any{a, b}, e
}

func main() {
	p, q, pw := "6379", "6380", os.Args[1]
	r := c(p, "", 0, "")
	one := r.Conn()
	m("set ex nx", func() (any, error) {
		a, e := r.SetNX(x, "m1", "v", 100*time.Second).Result()
		b, e2 := r.SetNX(x, "m1", "w", 0).Result()
		return two(a, e, b, e2)
	})
	m("mset mget", func() (any, error) {
		a, e := r.MSet(x, "m2", 1, "m3", 2).Result()
		b, e2 := r.MGet(x, "m2", "m3", "zz").Result()
		return two(a, e, b, e2)
	})
	m("incrbyfloat", func() (any, error) {
		return r.IncrByFloat(x, "n1", 1.5).Result()
	})
	m("getrange", func() (any, error) {
		return r.GetRange(x, "m1", 0, 0).Result()
	})
	m("hset hgetall", func() (any, error) {
		a, e := r.HSet(x, "m5", "a", 1, "b", 2).Result()
		b, e2 := r.HGetAll(x, "m5").Result()
		return two(a, e, b, e2)
	})
	m("rpush lrange", func() (any, error) {
		a, e := r.RPush(x, "m6", "a", "b").Result()
		b, e2 := r.LRange(x, "m6", 0, -1).Result()
		return two(a, e, b, e2)
	})
	m("lrem", func() (any, error) {
		return r.LRem(x, "m6", 1, "a").Result()
	})
	m("sadd smembers", func() (any, error) {
		a, e := r.SAdd(x, "m7", "a", "b").Result()
		b, e2 := r.SMembers(x, "m7").Result()
		sort.Strings(b)
		return two(a, e, b, e2)
	})
	m("sinter", func() (any, error) {
		b, e := r.SInter(x, "m7", "m7").Result()
		sort.Strings(b)
		return b, e
	})
	m("zadd zrange withscores", func() (any, error) {
		a, e := r.ZAdd(x, "m8", redis.Z{Score: 1, Member: "a"}, redis.Z{Score: 2, Member: "b"}).Result()
		b, e2 := r.ZRangeWithScores(x, "m8", 0, -1).Result()
		return two(a, e, b, e2)
	})
	m("zrange desc", func() (any, error) {
		return r.ZRevRange(x, "m8", 0, -1).Result()
	})
	m("scan iterate", func() (any, error) {
		var o []string
		i := r.Scan(x, 0, "m?", 1000).Iterator()
		for i.Next(x) {
			o = append(o, i.Val())
		}
		sort.Strings(o)
		return o, i.Err()
	})
	m("hscan iterate", func() (any, error) {
		var o []string
		i := r.HScan(x, "m5", 0, "", 0).Iterator()
		for i.Next(x) {
			o = append(o, i.Val())
		}
		sort.Strings(o)
		return o, i.Err()
	})
	cm := func(l []redis.Cmder, e error) (any, error) {
		var o []string
		for _, v := range l {
			o = append(o, v.String())
		}
		return o, e
	}
	m("pipeline", func() (any, error) {
		return cm(r.Pipelined(x, func(k redis.Pipeliner) error {
			k.Set(x, "m9", "1", 0)
			k.Incr(x, "m9")
			return nil
		}))
	})
	m("transaction", func() (any, error) {
		return cm(r.TxPipelined(x, func(k redis.Pipeliner) error {
			k.Set(x, "m9", "1", 0)
			k.Incr(x, "m9")
			return nil
		}))
	})
	m("watch conflict", func() (any, error) {
		return nil, r.Watch(x, func(t *redis.Tx) error {
			r.Set(x, "m9", "5", 0)
			_, e := t.TxPipelined(x, func(k redis.Pipeliner) error {
				k.Incr(x, "m9")
				return nil
			})
			return e
		}, "m9")
	})
	m("expireat ttl", func() (any, error) {
		a, e := r.ExpireAt(x, "m1", time.Unix(4000000000, 0)).Result()
		b, e2 := r.TTL(x, "m1").Result()
		return two(a, e, b > 1000*time.Second, e2)
	})
	m("rename", func() (any, error) {
		return r.Rename(x, "m2", "m2b").Result()
	})
	m("connect db 1", func() (any, error) {
		a, e := c(p, "", 1, "").Set(x, "d1", "x", 0).Result()
		b, _ := r.Exists(x, "d1").Result()
		return two(a, e, b, nil)
	})
	m("connect password", func() (any, error) {
		return c(q, pw, 0, "").Set(x, "a", "b", 0).Result()
	})
	m("connect password db name", func() (any, error) {
		return c(q, pw, 2, "n").Set(x, "a", "b", 0).Result()
	})
	m("connect no password", func() (any, error) {
		return c(q, "", 0, "").Get(x, "a").Result()
	})
	m("flushdb", func() (any, error) {
		return r.FlushDB(x).Result()
	})

	f, _ := os.Open("/clients/commands.txt")
	s := bufio.NewScanner(f)
	for s.Scan() {
		a := strings.Split(s.Text(), "\t")
		var w []any
		for _, t := range strings.Split(a[1], " ") {
			w = append(w, t)
		}
		out(a[0], func() (any, error) { return one.Do(x, w...).Result() })
	}
}
