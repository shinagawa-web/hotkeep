package main

import (
	"bufio"
	"context"
	"errors"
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

const script = "return redis.call('GET', KEYS[1])"

func all(n string, l ...redis.Cmder) {
	out(n, func() (any, error) {
		var o []string
		for _, v := range l {
			if e := v.Err(); e != nil && e != redis.Nil {
				return nil, e
			}
			o = append(o, fmt.Sprintf("%q", v.String()))
		}
		return o, nil
	})
}

func subscribe(r *redis.Client) (any, error) {
	p := r.Subscribe(x, "ch")
	defer p.Close()
	if _, e := p.ReceiveTimeout(x, 2*time.Second); e != nil {
		return nil, e
	}
	r.Publish(x, "ch", "hi")
	return p.ReceiveTimeout(x, 2*time.Second)
}

func callMethods(r *redis.Client) {
	var bytes []byte
	for i := range 256 {
		bytes = append(bytes, byte(i))
	}
	all("SET GET", r.Set(x, "t1", "v", 0), r.SetArgs(x, "t1", "w", redis.SetArgs{Get: true}), r.Get(x, "t1"))
	all("SET KEEPTTL PERSIST", r.Set(x, "t2", "v", 100*time.Second), r.Set(x, "t2", "w", redis.KeepTTL), r.Persist(x, "t2"))
	all("GETEX", r.Set(x, "t3", "v", 0), r.GetEx(x, "t3", 100*time.Second), r.Persist(x, "t3"))
	all("GETDEL", r.Set(x, "t4", "v", 0), r.GetDel(x, "t4"), r.GetDel(x, "t4"))
	all("SETRANGE APPEND STRLEN", r.Set(x, "t5", "hello", 0), r.SetRange(x, "t5", 1, "XX"), r.Append(x, "t5", "!"), r.StrLen(x, "t5"))
	all("INCRBY DECRBY", r.IncrBy(x, "t6", 5), r.DecrBy(x, "t6", 2))
	all("MSETNX", r.MSetNX(x, "t7", 1, "t8", 2), r.MSetNX(x, "t7", 1))
	all("SETEX", r.SetEx(x, "t9", "v", 100*time.Second), r.Persist(x, "t9"))
	all("binary value", r.Set(x, "t10", bytes, 0), r.Get(x, "t10"))
	all("empty value", r.Set(x, "t11", "", 0), r.Get(x, "t11"))
	all("value with spaces", r.Set(x, "t12", "a b\r\nc", 0), r.Get(x, "t12"))
	all("EXPIRE NX", r.Set(x, "t13", "v", 0), r.ExpireNX(x, "t13", 100*time.Second), r.ExpireNX(x, "t13", 100*time.Second))
	all("EXPIRETIME", r.Set(x, "t14", "v", 0), r.ExpireAt(x, "t14", time.Unix(4000000000, 0)), r.ExpireTime(x, "t14"))
	all("DEL UNLINK EXISTS", r.MSet(x, "t15", 1, "t16", 2), r.Exists(x, "t15", "t16"), r.Del(x, "t15"), r.Unlink(x, "t16"))
	all("COPY TYPE", r.Set(x, "t17", "v", 0), r.Copy(x, "t17", "t18", 0, false), r.Type(x, "t18"), r.Type(x, "none"))
	all("RENAMENX TOUCH", r.Set(x, "t19", "v", 0), r.RenameNX(x, "t19", "t20"), r.Touch(x, "t20"))
	all("KEYS", r.Keys(x, "t20*"))
	all("OBJECT", r.Set(x, "t21", "12", 0), r.ObjectEncoding(x, "t21"))
	all("SORT", r.RPush(x, "t22", 3, 1, 2), r.Sort(x, "t22", &redis.Sort{Offset: 0, Count: 2, Order: "DESC"}))
	all("HMGET HSETNX", r.HSet(x, "h1", "a", 1), r.HSetNX(x, "h1", "a", 2), r.HMGet(x, "h1", "a", "z"))
	all("HGET HEXISTS HLEN HDEL", r.HSet(x, "h2", "a", 1), r.HGet(x, "h2", "z"), r.HExists(x, "h2", "a"), r.HLen(x, "h2"), r.HDel(x, "h2", "a"))
	all("HINCRBY HINCRBYFLOAT", r.HIncrBy(x, "h3", "a", 5), r.HIncrByFloat(x, "h3", "b", 1.5))
	all("HKEYS HVALS", r.HSet(x, "h4", "a", 1), r.HKeys(x, "h4"), r.HVals(x, "h4"))
	all("HRANDFIELD", r.HSet(x, "h5", "a", 1), r.HRandFieldWithValues(x, "h5", 1))
	all("HEXPIRE HPERSIST", r.HSet(x, "h6", "a", 1), r.HExpire(x, "h6", 100*time.Second, "a"), r.HPersist(x, "h6", "a"))
	all("HGETDEL", r.HSet(x, "h7", "a", 1), r.HGetDel(x, "h7", "a"))
	all("LPUSH LPOP RPOP", r.LPush(x, "l1", "a", "b", "c"), r.LPopCount(x, "l1", 2), r.RPop(x, "l1"), r.RPop(x, "l1"))
	all("LINDEX LSET LINSERT", r.RPush(x, "l2", "a", "c"), r.LInsertBefore(x, "l2", "c", "b"), r.LSet(x, "l2", 0, "x"), r.LIndex(x, "l2", 0))
	all("LTRIM LLEN", r.RPush(x, "l3", "a", "b"), r.LTrim(x, "l3", 0, 0), r.LLen(x, "l3"))
	all("LMOVE", r.RPush(x, "l4", "a"), r.LMove(x, "l4", "l5", "LEFT", "RIGHT"))
	all("LPOS", r.RPush(x, "l6", "a", "b", "a"), r.LPos(x, "l6", "a", redis.LPosArgs{Rank: 2}))
	all("LMPOP", r.RPush(x, "l7", "a", "b"), r.LMPop(x, "LEFT", 2, "l7"))
	all("SISMEMBER SMISMEMBER", r.SAdd(x, "s1", "a"), r.SIsMember(x, "s1", "a"), r.SMIsMember(x, "s1", "a", "z"))
	all("SREM SCARD", r.SAdd(x, "s2", "a", "b"), r.SRem(x, "s2", "a"), r.SCard(x, "s2"))
	all("SUNION SDIFF", r.SAdd(x, "s3", "a", "b"), r.SAdd(x, "s4", "b"), r.SUnion(x, "s4", "s4"), r.SDiff(x, "s3", "s4"))
	all("SINTERSTORE", r.SInterStore(x, "s5", "s3", "s4"))
	all("SINTERCARD", r.SInterCard(x, 0, "s3", "s4"))
	all("SMOVE", r.SAdd(x, "s6", "a"), r.SMove(x, "s6", "s7", "a"))
	all("SPOP SRANDMEMBER", r.SAdd(x, "s8", "a"), r.SRandMember(x, "s8"), r.SPopN(x, "s8", 5), r.SPop(x, "s8"))
	all("SSCAN", r.SScan(x, "s4", 0, "", 0))
	all("ZADD GT CH", r.ZAdd(x, "z1", redis.Z{Score: 1, Member: "a"}), r.ZAddArgs(x, "z1", redis.ZAddArgs{GT: true, Ch: true, Members: []redis.Z{{Score: 3, Member: "a"}}}))
	all("ZADD INCR", r.ZAddArgsIncr(x, "z1", redis.ZAddArgs{Members: []redis.Z{{Score: 2.5, Member: "a"}}}))
	all("ZSCORE ZMSCORE", r.ZScore(x, "z1", "a"), r.ZScore(x, "z1", "z"), r.ZMScore(x, "z1", "a", "z"))
	all("ZINCRBY", r.ZIncrBy(x, "z2", 1.5, "a"))
	all("ZRANGE BYSCORE", r.ZAdd(x, "z3", redis.Z{Score: 1, Member: "a"}, redis.Z{Score: 2, Member: "b"}, redis.Z{Score: 3, Member: "c"}), r.ZRangeArgs(x, redis.ZRangeArgs{Key: "z3", Start: 1, Stop: 3, ByScore: true, Offset: 0, Count: 1}))
	all("ZRANGEBYSCORE", r.ZRangeByScoreWithScores(x, "z3", &redis.ZRangeBy{Min: "-inf", Max: "+inf"}))
	all("ZRANK ZCOUNT ZCARD", r.ZRank(x, "z3", "b"), r.ZRank(x, "z3", "z"), r.ZCount(x, "z3", "1", "2"), r.ZCard(x, "z3"))
	all("ZUNION", r.ZUnionWithScores(x, redis.ZStore{Keys: []string{"z3", "z2"}}))
	all("ZINTERSTORE", r.ZInterStore(x, "z4", &redis.ZStore{Keys: []string{"z3", "z2"}, Weights: []float64{2, 3}}), r.ZScore(x, "z4", "a"))
	all("ZDIFF", r.ZDiff(x, "z3", "z2"))
	all("ZRANGESTORE", r.ZRangeStore(x, "z5", redis.ZRangeArgs{Key: "z3", Start: 0, Stop: -1}))
	all("ZSCAN", r.ZScan(x, "z3", 0, "", 0))
	all("ZPOPMIN ZPOPMAX", r.ZPopMin(x, "z3"), r.ZPopMax(x, "z3", 2))
	all("ZMPOP", r.ZMPop(x, "min", 1, "z5"))
	all("ZREM ZREMRANGEBYSCORE", r.ZAdd(x, "z6", redis.Z{Score: 1, Member: "a"}, redis.Z{Score: 2, Member: "b"}), r.ZRem(x, "z6", "a"), r.ZRemRangeByScore(x, "z6", "0", "9"))
	all("PING ECHO", r.Ping(x), r.Echo(x, "hi"))
	all("EVAL", r.Set(x, "e1", "v", 0), r.Eval(x, script, []string{"e1"}))
	all("EVALSHA", redis.NewScript(script).Run(x, r, []string{"e1"}))
	all("BLPOP BRPOP", r.RPush(x, "b1", "a", "b"), r.BLPop(x, time.Second, "b1"), r.BRPop(x, time.Second, "b1"))
	all("BZPOPMIN", r.ZAdd(x, "b2", redis.Z{Score: 1, Member: "a"}), r.BZPopMin(x, time.Second, "b2"))
	all("XADD XRANGE", r.XAdd(x, &redis.XAddArgs{Stream: "x1", ID: "1-1", Values: []string{"a", "1"}}), r.XRange(x, "x1", "-", "+"))
	all("XREADGROUP", r.XGroupCreate(x, "x1", "g", "0"), r.XReadGroup(x, &redis.XReadGroupArgs{Group: "g", Consumer: "c", Streams: []string{"x1", ">"}, Block: -1}))
	all("SETBIT BITCOUNT", r.SetBit(x, "b3", 7, 1), r.BitCount(x, "b3", nil))
	all("PFADD PFCOUNT", r.PFAdd(x, "p1", "a", "b"), r.PFCount(x, "p1"))
	all("GEOADD GEODIST", r.GeoAdd(x, "g1", &redis.GeoLocation{Name: "a", Longitude: 13, Latitude: 38}, &redis.GeoLocation{Name: "b", Longitude: 15, Latitude: 37}), r.GeoDist(x, "g1", "a", "b", "km"))
	out("DBSIZE TIME INFO", func() (any, error) {
		n, e := r.DBSize(x).Result()
		t, e2 := r.Time(x).Result()
		i, e3 := r.Info(x).Result()
		return []any{n > 0, t.Unix() > 0, strings.Contains(i, "used_memory:")}, errors.Join(e, e2, e3)
	})
	out("CONFIG", func() (any, error) {
		v, e := r.ConfigGet(x, "maxmemory").Result()
		return len(v), e
	})
	out("SUBSCRIBE PUBLISH", func() (any, error) { return subscribe(r) })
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
	callMethods(r)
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
