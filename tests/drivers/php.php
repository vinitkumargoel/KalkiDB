<?php
// The checks with MongoDB's PHP extension, which PHP frameworks build on. usage: php php.php <uri>
use MongoDB\BSON;
use MongoDB\Driver\{BulkWrite, Command, Manager, Query, ReadConcern, WriteConcern};

$m = new Manager($argv[1]);
$one = fn($cmd, $o = []) => $m->executeCommand('drv_php', new Command($cmd), $o);
$all = fn($cmd, $o = []) => $one($cmd, $o)->toArray();
$find = fn($ns, $q, $o = [], $x = []) => $m->executeQuery("drv_php.$ns", new Query($q, $o), $x)->toArray();
$write = function ($ns, $ops, $o = [], $x = []) use ($m) {
    $b = new BulkWrite($o);
    foreach ($ops as [$f, $args]) $b->$f(...$args);
    return $m->executeBulkWrite("drv_php.$ns", $b, $x);
};
$check = function ($name, $f) {
    try { $r = $f(); }
    catch (MongoDB\Driver\Exception\BulkWriteException $e) { $w = $e->getWriteResult(); $r = [$w->getInsertedCount(), $w->getModifiedCount(), $w->getDeletedCount(), array_map(fn($x) => [$x->getIndex(), $x->getCode()], $w->getWriteErrors())]; }
    catch (Throwable $e) { $r = 'error ' . $e->getCode() . ' ' . get_class($e); }
    echo "$name: ", json_encode($r), "\n";
};
$all(['dropDatabase' => 1]);
$check('insert', fn() => $write('c', array_map(fn($i) => ['insert', [['_id' => $i, 'a' => $i % 10]]], range(0, 499)))->getInsertedCount());
$check('cursor', fn() => array_sum(array_map(fn($d) => $d->_id, $find('c', ['a' => ['$gt' => 5]], ['batchSize' => 11, 'sort' => ['_id' => 1]]))));
$check('bulk', fn() => $write('c', [['insert', [['_id' => 1]]], ['insert', [['_id' => 900]]], ['update', [['a' => 1], ['$inc' => ['n' => 1]], ['multi' => true]]], ['delete', [['_id' => 2], ['limit' => 1]]]], ['ordered' => false]));
$check('upsert', fn() => array_map('strval', $write('c', [['update', [['_id' => 'u'], ['$set' => ['b' => 1]], ['upsert' => true]]]])->getUpsertedIds()));
$check('find and modify', fn() => $all(['findAndModify' => 'c', 'query' => ['_id' => 3], 'update' => ['$set' => ['z' => 1]], 'new' => true])[0]->value);
$check('aggregate', fn() => $all(['aggregate' => 'c', 'pipeline' => [['$group' => ['_id' => '$a', 'n' => ['$sum' => 1]]], ['$sort' => ['_id' => 1]]], 'cursor' => new stdClass]));
$check('indexes', function () use ($all) {
    $all(['createIndexes' => 'c', 'indexes' => [['key' => ['a' => 1], 'name' => 'a1'], ['key' => ['t' => 'text'], 'name' => 'text']]]);
    return array_map(fn($i) => [$i->name, $i->key], $all(['listIndexes' => 'c']));
});
$check('types', function () use ($write, $find) {
    $write('c', [['insert', [['_id' => 't', 'd' => new BSON\Decimal128('1.10'), 't' => new BSON\UTCDateTime(-1), 'b' => new BSON\Binary('hi', 0), 'r' => new BSON\Regex('a', 'i'), 'l' => new BSON\Int64('9007199254740993'), 'f' => 1.0, 'e' => new stdClass, 'x' => []]]]]);
    return $find('c', ['_id' => 't']);
});
$move = function ($end) use ($m, $write) {
    $s = $m->startSession();
    $s->startTransaction(['readConcern' => new ReadConcern('snapshot'), 'writeConcern' => new WriteConcern('majority')]);
    $write('bank', [['update', [['_id' => 'a'], ['$inc' => ['n' => -10]]]], ['update', [['_id' => 'b'], ['$inc' => ['n' => 10]]]]], [], ['session' => $s]);
    $s->$end();
};
$check('transactions', function () use ($move, $write, $find) {
    $write('bank', [['insert', [['_id' => 'a', 'n' => 100]]], ['insert', [['_id' => 'b', 'n' => 0]]]]);
    $move('commitTransaction');
    $move('abortTransaction');
    return $find('bank', [], ['sort' => ['_id' => 1]]);
});
$check('change stream', function () use ($one, $write) {
    $write('w', [['insert', [['_id' => 0]]]]);
    $s = $one(['aggregate' => 'w', 'pipeline' => [['$changeStream' => new stdClass]], 'cursor' => new stdClass]);
    $s->rewind();
    $write('w', [['insert', [['_id' => 1]]], ['insert', [['_id' => 2]]]]);
    for ($out = []; count($out) < 2; $s->next()) if ($s->valid()) $out[] = $s->current()->documentKey->_id;
    return $out;
});
