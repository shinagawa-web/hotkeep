<?php
require 'common.php';

function connect($port, $password, $database)
{
    $client = new Redis();
    $client->connect('127.0.0.1', $port);
    if ($password && !$client->auth($password)) {
        throw new Exception('auth: ' . $client->getLastError());
    }
    if ($database && !$client->select($database)) {
        throw new Exception('select: ' . $client->getLastError());
    }
    return $client;
}

$r = connect(6379, null, 0);
out('set ex nx', fn() => [$r->set('m1', 'v', ['nx', 'ex' => 100]), $r->set('m1', 'w', ['nx']), $r->get('m1')]);
out('hset hgetall', fn() => [$r->hMSet('m5', ['a' => 1, 'b' => 2]), $r->hGetAll('m5')]);
out('zadd zrange withscores', fn() => [$r->zAdd('m8', 1, 'a', 2, 'b'), $r->zRange('m8', 0, -1, true)]);
out('scan iterate', function () use ($r) { $o=[];$it=null;while($k=$r->scan($it, 'm?', 1000))array_push($o, ...$k);sort($o);return $o;});
out('hscan iterate', function () use ($r) { $it=null;$a=$r->hScan('m5', $it);if(is_array($a))ksort($a);return $a;});
out('pipeline', fn() => $r->pipeline()->set('m9', '1')->incr('m9')->exec());
out('transaction', fn() => $r->multi()->set('m9', '1')->incr('m9')->exec());
out('watch conflict', function () use ($r) { $r->watch('m9');connect(6379, null, 0)->set('m9', '5');return $r->multi()->incr('m9')->exec();});

out('mset mget', fn() => [$r->mset(['m2' => 1, 'm3' => 2]), $r->mget(['m2', 'm3', 'zz'])]);
out('incrbyfloat', fn() => $r->incrbyfloat('n1', 1.5));
out('getrange', fn() => $r->getrange('m1', 0, 0));
out('rpush lrange', fn() => [$r->rPush('m6', 'a', 'b'), $r->lrange('m6', 0, -1)]);
out('lrem', fn() => $r->lRem('m6', 'a', 1));
out('sadd smembers', function () use ($r) { $x=$r->sAdd('m7', 'a', 'b');$s=$r->smembers('m7');sort($s);return[$x, $s];});
out('sinter', function () use ($r) { $s=$r->sinter('m7', 'm7');if(is_array($s))sort($s);return $s;});
out('zrange desc', fn() => $r->zrevrange('m8', 0, -1));
out('expireat ttl', fn() => [$r->expireat('m1', 4000000000), $r->ttl('m1')>1000]);
out('rename', fn() => $r->rename('m2', 'm2b'));
out('connect db 1', function () use ($r) { $o=connect(6379, null, 1);return[$o->set('d1', 'x'), $r->get('d1')];});
out('connect password', fn() => connect(6380, PASSWORD, 0)->set('a', 'b'));
out('connect password db', fn() => connect(6380, PASSWORD, 2)->set('a', 'b'));
out('connect no password', fn() => connect(6380, null, 0)->get('a'));
out('flushdb', fn() => $r->flushdb());

sendAll(fn($words) => $r->rawCommand(...$words));
