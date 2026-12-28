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

// SUBSCRIBE is left out, it blocks the only thread of PHP before anything can be published.
callSharedMethods($r);
out('SET GET', fn() => [$r->set('t1', 'v'), $r->set('t1', 'w', ['get']), $r->get('t1')]);
out('SET KEEPTTL TTL', fn() => [$r->set('t2', 'v', ['ex' => 100]), $r->set('t2', 'w', ['keepttl']), $r->ttl('t2') > 0]);
out('GETEX', fn() => [$r->set('t3', 'v'), $r->getEx('t3', ['EX' => 100]), $r->ttl('t3') > 0]);
out('HRANDFIELD', fn() => [$r->hset('h5', 'a', 1), $r->hRandField('h5', ['count' => 1, 'withvalues' => true])]);
out('LPOS', fn() => [$r->rpush('l6', 'a', 'b', 'a'), $r->lPos('l6', 'a', ['rank' => 2])]);
out('ZADD GT CH', fn() => $r->zAdd('z1', ['GT', 'CH'], 9, 'a'));
out('ZADD INCR', fn() => $r->zAdd('z1', ['INCR'], 2.5, 'a'));
out('ZUNION', fn() => $r->zunion(['z1', 'z2'], null, ['withscores' => true]));
out('ZRANGE BYSCORE', fn() => [$r->zadd('z7', 1, 'a', 2, 'b'), $r->zRange('z7', 1, 3, ['byscore', 'limit' => [0, 1]])]);
out('EVAL', fn() => [$r->set('e1', 'v'), $r->eval(SCRIPT, ['e1'], 1)]);
out('EVALSHA', fn() => $r->evalSha($r->script('load', SCRIPT), ['e1'], 1));
out('XADD XRANGE', fn() => [$r->xAdd('x1', '1-1', ['a' => 1]), $r->xRange('x1', '-', '+')]);
out('XREADGROUP', fn() => [$r->xGroup('CREATE', 'x1', 'g', '0'), $r->xReadGroup('g', 'c', ['x1' => '>'], 1)]);
out('SSCAN', function () use ($r) { $it=null;return sorted($r->sScan('s3', $it));});
out('flushdb', fn() => $r->flushdb());

sendAll(fn($words) => $r->rawCommand(...$words));
