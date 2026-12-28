<?php
define('PASSWORD', $argv[1]);
define('BYTES', implode('', array_map('chr', range(0, 255))));
const SCRIPT = "return redis.call('GET', KEYS[1])";

function sorted($items)
{
    sort($items);
    return $items;
}

function plain($value)
{
    if ($value instanceof Predis\Response\Status) {
        return (string) $value;
    }
    if ($value instanceof Predis\Response\Error) {
        return 'ERR: ' . $value->getMessage();
    }
    return is_array($value) ? array_map('plain', $value) : $value;
}

function out($name, $call)
{
    global $r;
    try {
        $value = $call();
        $text = json_encode(plain($value));
        if ($r instanceof Redis && $r->getLastError()) {
            $text = 'ERR: ' . $r->getLastError();
            $r->clearLastError();
        }
    } catch (Throwable $error) {
        $text = 'ERR: ' . $error->getMessage();
    }
    echo $name . "\t" . str_replace("\n", '~', $text) . "\n";
}

// The methods that Predis and phpredis spell the same way.
function callSharedMethods($r)
{
    out('SETRANGE APPEND STRLEN', fn() => [$r->set('t5', 'hello'), $r->setrange('t5', 1, 'XX'), $r->append('t5', '!'), $r->strlen('t5')]);
    out('GETDEL', fn() => [$r->set('t4', 'v'), $r->getdel('t4'), $r->getdel('t4')]);
    out('INCRBY DECRBY', fn() => [$r->incrby('t6', 5), $r->decrby('t6', 2)]);
    out('MSETNX', fn() => [$r->msetnx(['t7' => 1, 't8' => 2]), $r->msetnx(['t7' => 1])]);
    out('SETEX PTTL', fn() => [$r->setex('t9', 100, 'v'), $r->pttl('t9') > 0]);
    out('binary value', fn() => [$r->set('t10', BYTES), $r->get('t10') === BYTES]);
    out('empty value', fn() => [$r->set('t11', ''), $r->get('t11')]);
    out('value with spaces', fn() => [$r->set('t12', "a b\r\nc"), $r->get('t12')]);
    out('EXPIRE NX', fn() => [$r->set('t13', 'v'), $r->expire('t13', 100, 'NX'), $r->expire('t13', 100, 'NX')]);
    out('EXPIRETIME PERSIST', fn() => [$r->set('t14', 'v'), $r->expireat('t14', 4000000000), $r->expiretime('t14'), $r->persist('t14'), $r->ttl('t14')]);
    out('DEL UNLINK EXISTS', fn() => [$r->mset(['t15' => 1, 't16' => 2]), $r->exists('t15', 't16'), $r->del('t15'), $r->unlink('t16')]);
    out('COPY TYPE', fn() => [$r->set('t17', 'v'), $r->copy('t17', 't18'), $r->type('t18'), $r->type('none')]);
    out('RENAMENX TOUCH', fn() => [$r->set('t19', 'v'), $r->renamenx('t19', 't20'), $r->touch('t20')]);
    out('KEYS', fn() => sorted($r->keys('t1?')));
    out('OBJECT', fn() => [$r->set('t21', '12'), $r->object('encoding', 't21')]);
    out('SORT', fn() => [$r->rpush('t22', 3, 1, 2), $r->sort('t22', ['limit' => [0, 2], 'sort' => 'desc'])]);
    out('HMGET HSETNX', fn() => [$r->hset('h1', 'a', 1), $r->hsetnx('h1', 'a', 2), $r->hmget('h1', ['a', 'z'])]);
    out('HGET HEXISTS HLEN HDEL', fn() => [$r->hset('h2', 'a', 1), $r->hget('h2', 'z'), $r->hexists('h2', 'a'), $r->hlen('h2'), $r->hdel('h2', 'a')]);
    out('HINCRBY HINCRBYFLOAT', fn() => [$r->hincrby('h3', 'a', 5), $r->hincrbyfloat('h3', 'b', 1.5)]);
    out('HKEYS HVALS', fn() => [$r->hset('h4', 'a', 1), $r->hkeys('h4'), $r->hvals('h4')]);
    out('HEXPIRE HTTL', fn() => [$r->hset('h6', 'a', 1), $r->hexpire('h6', 100, ['a']), $r->httl('h6', ['a'])[0] > 0]);
    out('LPUSH LPOP RPOP', fn() => [$r->lpush('l1', 'a', 'b', 'c'), $r->lpop('l1', 2), $r->rpop('l1'), $r->rpop('l1')]);
    out('LINDEX LSET LINSERT', fn() => [$r->rpush('l2', 'a', 'c'), $r->linsert('l2', 'before', 'c', 'b'), $r->lset('l2', 0, 'x'), $r->lindex('l2', 0)]);
    out('LTRIM LLEN', fn() => [$r->rpush('l3', 'a', 'b'), $r->ltrim('l3', 0, 0), $r->llen('l3')]);
    out('LMOVE', fn() => [$r->rpush('l4', 'a'), $r->lmove('l4', 'l5', 'LEFT', 'RIGHT')]);
    out('LMPOP', fn() => [$r->rpush('l7', 'a', 'b'), $r->lmpop(['l7'], 'LEFT', 2)]);
    out('SISMEMBER SMISMEMBER', fn() => [$r->sadd('s1', 'a'), $r->sismember('s1', 'a'), $r->smismember('s1', 'a', 'z')]);
    out('SREM SCARD', fn() => [$r->sadd('s2', 'a', 'b'), $r->srem('s2', 'a'), $r->scard('s2')]);
    out('SUNION SDIFF', fn() => [$r->sadd('s3', 'a', 'b'), $r->sadd('s4', 'b'), sorted($r->sunion('s3', 's4')), $r->sdiff('s3', 's4')]);
    out('SINTERSTORE', fn() => $r->sinterstore('s5', 's3', 's4'));
    out('SINTERCARD', fn() => $r->sintercard(['s3', 's4']));
    out('SMOVE', fn() => [$r->sadd('s6', 'a'), $r->smove('s6', 's7', 'a')]);
    out('SPOP SRANDMEMBER', fn() => [$r->sadd('s8', 'a'), $r->srandmember('s8'), $r->spop('s8', 5), $r->spop('s8')]);
    out('ZSCORE ZMSCORE', fn() => [$r->zadd('z1', 5.5, 'a'), $r->zscore('z1', 'a'), $r->zscore('z1', 'z'), $r->zmscore('z1', 'a', 'z')]);
    out('ZINCRBY', fn() => [$r->zadd('z3', 1, 'a', 2, 'b', 3, 'c'), $r->zincrby('z2', 1.5, 'a')]);
    out('ZRANGEBYSCORE', fn() => $r->zrangebyscore('z3', '-inf', '+inf', ['withscores' => true, 'limit' => [0, 2]]));
    out('ZRANK ZCOUNT ZCARD', fn() => [$r->zrank('z3', 'b'), $r->zrank('z3', 'z'), $r->zcount('z3', 1, 2), $r->zcard('z3')]);
    out('ZINTERSTORE', fn() => [$r->zinterstore('z4', ['z3', 'z2'], [2, 3]), $r->zscore('z4', 'a')]);
    out('ZDIFF', fn() => $r->zdiff(['z3', 'z2']));
    out('ZRANGESTORE', fn() => $r->zrangestore('z5', 'z3', 0, -1));
    out('ZPOPMIN ZPOPMAX', fn() => [$r->zpopmin('z3'), $r->zpopmax('z3', 2)]);
    out('ZMPOP', fn() => $r->zmpop(['z5'], 'MIN'));
    out('ZREM ZREMRANGEBYSCORE', fn() => [$r->zadd('z6', 1, 'a', 2, 'b'), $r->zrem('z6', 'a'), $r->zremrangebyscore('z6', 0, 9)]);
    out('PING ECHO', fn() => [$r->ping(), $r->echo('hi')]);
    out('DBSIZE TIME INFO', fn() => [$r->dbsize() > 0, $r->time()[0] > 0, str_contains(json_encode($r->info()), '"used_memory"')]);
    out('CONFIG', fn() => array_keys($r->config('GET', 'maxmemory')));
    out('BLPOP BRPOP', fn() => [$r->rpush('b1', 'a', 'b'), $r->blpop(['b1'], 1), $r->brpop(['b1'], 1)]);
    out('BZPOPMIN', fn() => [$r->zadd('b2', 1, 'a'), $r->bzpopmin(['b2'], 1)]);
    out('SETBIT BITCOUNT', fn() => [$r->setbit('b3', 7, 1), $r->bitcount('b3')]);
    out('PFADD PFCOUNT', fn() => [$r->pfadd('p1', ['a', 'b']), $r->pfcount('p1')]);
    out('GEOADD GEODIST', fn() => [$r->geoadd('g1', 13, 38, 'a', 15, 37, 'b'), $r->geodist('g1', 'a', 'b', 'km')]);
}

function sendAll($send)
{
    foreach (file('/clients/commands.txt', FILE_IGNORE_NEW_LINES) as $line) {
        [$name, $command] = explode("\t", $line);
        out($name, fn() => $send(explode(' ', $command)));
    }
}
