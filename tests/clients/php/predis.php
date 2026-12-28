<?php
require 'vendor/autoload.php';
require 'common.php';

function connect($port, $password, $database)
{
    $settings = ['host' => '127.0.0.1', 'port' => $port, 'password' => $password, 'database' => $database];
    return new Predis\Client(array_filter($settings));
}

$r = connect(6379, null, 0);
out('set ex nx', fn() => [$r->set('m1', 'v', 'EX', 100, 'NX'), $r->set('m1', 'w', 'NX'), $r->get('m1')]);
out('hset hgetall', fn() => [$r->hset('m5', 'a', 1, 'b', 2), $r->hgetall('m5')]);
out('zadd zrange withscores', fn() => [$r->zadd('m8', ['a' => 1, 'b' => 2]), $r->zrange('m8', 0, -1, ['withscores' => true])]);
out('scan iterate', function () use ($r) { $o=[];foreach(new Predis\Collection\Iterator\Keyspace($r, 'm?', 1000) as $k)$o[]=$k;sort($o);return $o;});
out('hscan iterate', function () use ($r) { $o=[];foreach(new Predis\Collection\Iterator\HashKey($r, 'm5') as $k=>$v)$o[]=$k.$v;sort($o);return $o;});
out('pipeline', fn() => $r->pipeline(function($p){$p->set('m9', '1');$p->incr('m9');}));
out('transaction', fn() => $r->transaction(function($p){$p->set('m9', '1');$p->incr('m9');}));
out('watch conflict', function () use ($r) { $r->watch('m9');connect(6379, null, 0)->set('m9', '5');$r->multi();$r->incr('m9');return $r->exec();});

out('mset mget', fn() => [$r->mset(['m2' => 1, 'm3' => 2]), $r->mget(['m2', 'm3', 'zz'])]);
out('incrbyfloat', fn() => $r->incrbyfloat('n1', 1.5));
out('getrange', fn() => $r->getrange('m1', 0, 0));
out('rpush lrange', fn() => [$r->rpush('m6', ['a', 'b']), $r->lrange('m6', 0, -1)]);
out('lrem', fn() => $r->lrem('m6', 1, 'a'));
out('sadd smembers', function () use ($r) { $x=$r->sadd('m7', ['a', 'b']);$s=$r->smembers('m7');sort($s);return[$x, $s];});
out('sinter', function () use ($r) { $s=$r->sinter('m7', 'm7');if(is_array($s))sort($s);return $s;});
out('zrange desc', fn() => $r->zrevrange('m8', 0, -1));
out('expireat ttl', fn() => [$r->expireat('m1', 4000000000), $r->ttl('m1')>1000]);
out('rename', fn() => $r->rename('m2', 'm2b'));
out('connect db 1', function () use ($r) { $o=connect(6379, null, 1);return[$o->set('d1', 'x'), $r->get('d1')];});
out('connect password', fn() => connect(6380, PASSWORD, 0)->set('a', 'b'));
out('connect password db', fn() => connect(6380, PASSWORD, 2)->set('a', 'b'));
out('connect no password', fn() => connect(6380, null, 0)->get('a'));

callSharedMethods($r);
out('SET GET', fn() => [$r->set('t1', 'v'), $r->set('t1', 'w', 'GET'), $r->get('t1')]);
out('SET KEEPTTL TTL', fn() => [$r->set('t2', 'v', 'EX', 100), $r->set('t2', 'w', 'KEEPTTL'), $r->ttl('t2') > 0]);
out('GETEX', fn() => [$r->set('t3', 'v'), $r->getex('t3', 'EX', 100), $r->ttl('t3') > 0]);
out('HRANDFIELD', fn() => [$r->hset('h5', 'a', 1), $r->hrandfield('h5', 1, true)]);
out('SSCAN', fn() => sorted(iterator_to_array(new Predis\Collection\Iterator\SetKey($r, 's3'), false)));
out('ZADD GT CH', fn() => $r->zadd('z1', 'GT', 'CH', 9, 'a'));
out('ZUNION', fn() => $r->zunion(['z1', 'z2'], [], 'sum', true));
out('EVAL', fn() => [$r->set('e1', 'v'), $r->eval(SCRIPT, 1, 'e1')]);
out('EVALSHA', fn() => $r->evalsha($r->script('LOAD', SCRIPT), 1, 'e1'));
out('XADD XRANGE', fn() => [$r->xadd('x1', ['a' => 1], '1-1'), $r->xrange('x1', '-', '+')]);
out('XREADGROUP', fn() => [$r->xgroup->create('x1', 'g', '0'), $r->xreadgroup('g', 'c', 1, null, false, 'x1', '>')]);
out('SUBSCRIBE PUBLISH', function () use ($r) {
    $loop = connect(6379, null, 0)->pubSubLoop();
    $loop->subscribe('ch');
    foreach ($loop as $event) {
        if ($event->kind === 'subscribe') {
            $r->publish('ch', 'hi');
        } elseif ($event->kind === 'message') {
            return [$event->channel, $event->payload];
        }
    }
});
out('flushdb', fn() => $r->flushdb());

sendAll(function ($words) use ($r) {
    $failed = false;
    $reply = $r->executeRaw($words, $failed);
    if ($failed) {
        throw new Exception($reply);
    }
    return $reply;
});
