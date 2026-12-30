<?php
// The payment service: MongoDB's PHP library and Doctrine's ODM. usage: php service.php feature|types-write|types-read|storm|bench <uri> ...
// PHP has no threads, so storm and bench fork, as PHP-FPM does.
require (getenv('PHP_VENDOR') ?: __DIR__ . '/vendor') . '/autoload.php';
use MongoDB\BSON\{Binary, Decimal128, Document, Int64, Javascript, MaxKey, MinKey, ObjectId, PackedArray, Regex, Timestamp, UTCDateTime};
use MongoDB\Client;
use MongoDB\Driver\Exception\{BulkWriteException, RuntimeException, ServerException};

const LANG = 'php';
[, $what, $uri] = $argv;
$rest = array_slice($argv, 3);
function money(int $c): Decimal128 { return new Decimal128(sprintf('%s%d.%02d', $c < 0 ? '-' : '', intdiv(abs($c), 100), abs($c) % 100)); }
function code(Throwable $e) { if ($e instanceof BulkWriteException && ($w = $e->getWriteResult()->getWriteErrors())) return $w[array_key_first($w)]->getCode(); return $e->getCode() ?: $e::class; }
function show(string $name, callable $f): void {
    try { $r = $f(); if ($r instanceof Traversable && !$r instanceof MongoDB\BSON\Type) $r = iterator_to_array($r, false); }
    catch (Throwable $e) { if (getenv('TRACE')) fwrite(STDERR, "$e\n"); $l = $e instanceof RuntimeException ? array_values(array_filter(['TransientTransactionError', 'UnknownTransactionCommitResult', 'RetryableWriteError'], $e->hasErrorLabel(...))) : []; $r = ['error' => code($e), 'labels' => $l]; }
    echo "$name: ", Document::fromPHP(['r' => $r])->toCanonicalExtendedJSON(), "\n";
}
function values(): array {
    return ['i32' => 42, 'i64' => 9007199254740993, 'dbl' => 0.1, 'whole' => 42.0, 'negzero' => -0.0, 'nan' => NAN, 'inf' => INF, 'dec' => new Decimal128('12.50'), 'decbig' => new Decimal128('9.999999999999999999999999999999999E+6144'), 'decnan' => new Decimal128('NaN'),
        'date' => new UTCDateTime(1709210096789), 'olddate' => new UTCDateTime(-62135596800000), 'oid' => new ObjectId('65a1b2c3d4e5f60718293a4b'), 'uuid' => new Binary(hex2bin('00112233445566778899aabbccddeeff'), 4), 'olduuid' => new Binary(hex2bin('7766554433221100ffeeddccbbaa9988'), 3), 'bin' => new Binary("\0\1\2\xff", 0),
        'str' => "Crème brûlée 🍮\0x", 're' => new Regex('^spicy', 'i'), 'ts' => new Timestamp(7, 1700000000), 'nil' => null, 'yes' => true, 'arr' => [1, [2, 'x'], ['a' => null]], 'obj' => ['b' => 1, 'a' => ['z' => 2]], 'min' => new MinKey, 'max' => new MaxKey, 'js' => new Javascript('function() {}')];
}
/** Runs f(worker) in so many processes. */
function crowd(int $workers, callable $f): void {
    $ps = [];
    for ($w = 0; $w < $workers; $w++) if (!($p = pcntl_fork())) { $f($w); exit(0); } else $ps[] = $p;
    foreach ($ps as $p) { pcntl_waitpid($p, $st); if ($st) { fwrite(STDERR, "a worker failed\n"); exit(1); } }
}
function client(string $uri, string $tag = ''): Client { return new Client($uri, [], ['disableClientPersistence' => true, 'typeMap' => ['root' => 'array', 'document' => 'array', 'array' => 'array']]); }

function storm(string $uri, int $secs, int $workers, string $log): void {
    $end = microtime(true) + $secs;
    crowd($workers, function ($w) use ($uri, $end, $log) {
        $client = client($uri); $db = $client->food;
        $note = fn(string $s) => file_put_contents($log, "$s\n", FILE_APPEND | LOCK_EX);
        for ($n = 1; microtime(true) < $end; $n++) {
            $k = LANG . "-$w-$n"; $cust = ($w * 31 + $n) % 200; $rest = ($w * 7 + $n) % 20;
            $items = [[$rest * 10 + $n % 10, 1 + $n % 3]]; $other = $rest * 10 + ($n * 3 + 1) % 10;
            if ($other !== $items[0][0]) $items[] = [$other, 1];
            $price = fn($i) => ($i % 17 + 1) * 125; $total = array_sum(array_map(fn($x) => $price($x[0]) * $x[1], $items));
            try {
                $r = 'ok'; $s = $client->startSession();
                MongoDB\with_transaction($s, function ($s) use ($db, $k, $cust, $rest, $items, $price, $total, &$r) {
                    $r = 'ok'; $o = ['session' => $s];
                    $no = $db->restaurants->findOneAndUpdate(['_id' => $rest], ['$inc' => ['seq' => 1]], $o + ['returnDocument' => 2])['seq'];
                    foreach ($items as [$i, $q]) if (!$db->stock->updateOne(['_id' => $i, 'qty' => ['$gte' => $q]], ['$inc' => ['qty' => -$q]], $o)->getMatchedCount()) { $r = 'sold'; $s->abortTransaction(); return; }
                    $db->orders->insertOne(['_id' => $k, 'restaurant' => $rest, 'number' => $no, 'customer' => $cust, 'status' => 'placed', 'lang' => LANG, 'placedAt' => new UTCDateTime, 'lines' => array_map(fn($x) => ['item' => $x[0], 'qty' => $x[1], 'price' => money($price($x[0]))], $items), 'total' => money($total), 'history' => []], $o);
                    $db->accounts->updateOne(['_id' => "c$cust"], ['$inc' => ['balance' => money(-$total)]], $o);
                    $db->accounts->updateOne(['_id' => "r$rest"], ['$inc' => ['balance' => money($total)]], $o);
                });
                $note("$r $k");
                if ($r === 'ok') { $db->orders->updateOne(['_id' => $k], ['$set' => ['status' => 'cooking'], '$push' => ['history' => ['s' => 'cooking', 'by' => LANG]]]); $note("cook $k"); }
                if ($d = $db->orders->findOneAndUpdate(['status' => 'cooking'], ['$set' => ['status' => 'delivered', 'courier' => $k]], ['sort' => ['placedAt' => 1], 'projection' => ['_id' => 1]])) $note("dlv {$d['_id']} $k");
                if ($n % 5 === 0) { $db->pings->bulkWrite(array_map(fn($i) => ['insertOne' => [['_id' => "$k-$i", 'of' => $k]]], range(0, 4)), ['ordered' => false]); $note("ping $k"); }
            } catch (Throwable $e) { $note("err $k " . code($e) . ' ' . substr(str_replace("\n", ' ', $e->getMessage()), 0, 150)); usleep(100000); }
        }
    });
}

function order(string $k, int $i): array {
    return ['_id' => $k, 'restaurant' => $i % 200, 'customer' => $i % 5000, 'status' => 'placed', 'placedAt' => new UTCDateTime(1767225600000 + $i * 1000), 'total' => money(1000 + $i % 5000), 'lines' => [['item' => $i % 977, 'qty' => 1 + $i % 3, 'price' => money(995)], ['item' => $i % 499, 'qty' => 1, 'price' => money(450)]], 'note' => str_repeat('n', 100), 'history' => []];
}
function bench(string $uri, int $workers, float $scale): void {
    $run = getenv('RUN') ?: '0'; $L = LANG;
    $ops = [
        ['insert', 4000, fn($c, $db, $i, $t) => $db->orders->insertOne(order("b-$L-$run-$t-$i", $i))],
        ['find by id', 8000, fn($c, $db, $i, $t) => $db->orders->findOne(['_id' => 'o' . $i * 7919 % 200000])['total']],
        ['recent orders', 4000, fn($c, $db, $i, $t) => $db->orders->find(['customer' => $i * 31 % 5000], ['sort' => ['placedAt' => -1], 'limit' => 20])->toArray()],
        ['update', 4000, fn($c, $db, $i, $t) => $db->orders->updateOne(['_id' => 'o' . $i * 104729 % 200000], ['$set' => ['status' => ['placed', 'cooking', 'sent', 'done'][$i % 4]], '$push' => ['history' => ['s' => $i % 4, 'at' => new UTCDateTime(1767225600000)]]])],
        ['find and modify', 4000, fn($c, $db, $i, $t) => $db->counters->findOneAndUpdate(['_id' => $i % 1000], ['$inc' => ['n' => 1]], ['returnDocument' => 2])],
        ['transaction', 1500, fn($c, $db, $i, $t) => MongoDB\with_transaction($c->startSession(), function ($s) use ($db, $i, $t, $run, $L) {
            $o = ['session' => $s];
            $db->counters->updateOne(['_id' => $i * 3 % 1000], ['$inc' => ['n' => 1]], $o);
            $db->orders->insertOne(order("t-$L-$run-$t-$i", $i), $o);
            $db->accounts->updateOne(['_id' => 'c' . $i % 5000], ['$inc' => ['balance' => money(100)]], $o);
            $db->accounts->updateOne(['_id' => 'r' . $i % 1000], ['$inc' => ['balance' => money(100)]], $o);
        })],
        ['bulk insert 500', 40, fn($c, $db, $i, $t) => $db->imports->insertMany(array_map(fn($j) => order("i-$L-$run-$t-$i-$j", $j), range(0, 499)), ['ordered' => false])],
        ['report', 160, fn($c, $db, $i, $t) => $db->orders->aggregate([['$match' => ['restaurant' => $i % 200]], ['$group' => ['_id' => '$status', 'n' => ['$sum' => 1], 'total' => ['$sum' => '$total']]], ['$sort' => ['_id' => 1]]])->toArray()],
    ];
    foreach ($ops as [$op, $m, $f]) {
        $n = max($workers, (int) ($m * $scale)); $dir = sys_get_temp_dir() . '/phpbench' . getmypid(); @mkdir($dir);
        // each process warms up with its share, then all begin at the same moment
        $go = microtime(true) + 1.5;
        crowd($workers, function ($w) use ($uri, $workers, $n, $f, $dir, $go) {
            $c = client($uri); $db = $c->bench; $lat = [];
            for ($i = $w; $i < max($workers, intdiv($n, 10)); $i += $workers) $f($c, $db, $i, 'w');
            if (microtime(true) > $go) fwrite(STDERR, "late\n"); else time_sleep_until($go);
            $t0 = microtime(true);
            for ($i = $w; $i < $n; $i += $workers) { $t = hrtime(true); $f($c, $db, $i, 'm'); $lat[] = (hrtime(true) - $t) / 1e6; }
            file_put_contents("$dir/$w", json_encode([$t0, microtime(true), $lat]));
        });
        $all = []; $a = INF; $b = 0;
        foreach (glob("$dir/*") as $p) { [$x, $y, $l] = json_decode(file_get_contents($p)); $a = min($a, $x); $b = max($b, $y); array_push($all, ...$l); unlink($p); }
        rmdir($dir); sort($all);
        echo json_encode(['op' => $op, 'n' => $n, 'secs' => $b - $a, 'p50' => $all[$n >> 1], 'p99' => $all[min($n - 1, intdiv($n * 99, 100))]]), "\n";
    }
}

if ($what === 'feature') { require __DIR__ . '/features.php'; features($uri); }
if ($what === 'storm') storm($uri, (int) $rest[0], (int) $rest[1], $rest[2]);
if ($what === 'bench') bench($uri, (int) $rest[0], (float) $rest[1]);
if ($what === 'types-write') { $c = client($uri)->food->types; $c->deleteOne(['_id' => LANG]); $c->insertOne(['_id' => LANG] + values()); }
if ($what === 'types-read') {
    $c = client($uri)->food->types;
    foreach (values() as $f => $v) show("find $f", fn() => $c->find([$f => ['$eq' => $v]], ['sort' => ['_id' => 1], 'projection' => ['_id' => 1]]));
    show('sum', fn() => $c->aggregate([['$sort' => ['_id' => 1]], ['$project' => ['n' => ['$add' => ['$i32', '$i64']], 'd' => ['$add' => ['$dec', '$dbl']], 't' => ['$map' => ['input' => ['$objectToArray' => '$$ROOT'], 'in' => ['$type' => '$$this.v']]]]]], ['typeMap' => ['root' => 'bson']]));
}
