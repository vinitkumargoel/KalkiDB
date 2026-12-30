<?php
// Payments through the library (with its query builder) and Doctrine's ODM.
use Doctrine\Common\Collections\ArrayCollection;
use Doctrine\ODM\MongoDB\{Configuration, DocumentManager, LockException, LockMode};
use Doctrine\ODM\MongoDB\Mapping\Annotations as ODM;
use Doctrine\ODM\MongoDB\Mapping\Driver\AttributeDriver;
use MongoDB\BSON\{Decimal128, ObjectId, UTCDateTime};
use MongoDB\Builder\{Accumulator, Expression, Pipeline, Query, Stage};
use MongoDB\Client;
use MongoDB\Model\BSONDocument;

#[ODM\EmbeddedDocument] class Entry { #[ODM\Field] public string $kind = ''; #[ODM\Field(type: 'decimal128')] public ?string $sum = null; #[ODM\Field(type: 'date_immutable')] public ?DateTimeImmutable $at = null; }
#[ODM\Document(collection: 'wallets')] #[ODM\UniqueIndex(keys: ['owner' => 'asc'])] class Wallet { #[ODM\Id(strategy: 'NONE', type: 'string')] public string $id; #[ODM\Field] public string $owner = ''; #[ODM\Field(type: 'int', strategy: 'increment')] public int $points = 0; #[ODM\Version] #[ODM\Field(type: 'int')] public int $v = 0; #[ODM\EmbedMany(targetDocument: Entry::class, strategy: 'atomicSetArray')] public $entries; #[ODM\Field(type: 'hash')] public array $flags = []; function __construct() { $this->entries = new ArrayCollection; } }
#[ODM\Document(collection: 'payments')] #[ODM\InheritanceType('SINGLE_COLLECTION')] #[ODM\DiscriminatorField('type')] #[ODM\DiscriminatorMap(['card' => Card::class, 'cash' => Cash::class])] #[ODM\Index(keys: ['wallet' => 'asc', 'amount' => 'desc'])]
class Payment { #[ODM\Id(strategy: 'INCREMENT')] public $id; #[ODM\ReferenceOne(targetDocument: Wallet::class, storeAs: 'id', cascade: ['persist'])] public ?Wallet $wallet = null; #[ODM\Field(type: 'decimal128')] public ?string $amount = null; #[ODM\Field(type: 'date')] public ?DateTime $at = null; #[ODM\Field(type: 'collection')] public array $tags = []; #[ODM\EmbedOne(targetDocument: Entry::class)] public ?Entry $last = null; #[ODM\Lock] #[ODM\Field(type: 'int')] public ?int $lock = null; #[ODM\Version] #[ODM\Field(type: 'int')] public int $v = 0; }
#[ODM\Document] class Card extends Payment { #[ODM\Field] public string $digits = ''; }
#[ODM\Document] class Cash extends Payment { #[ODM\Field(nullable: true)] public ?int $change = null; }

function features(string $uri): void {
    $client = new Client($uri); $client->dropDatabase('food_php'); $db = $client->food_php;
    $c = $db->refunds;
    show('insert', fn() => $c->insertMany(array_map(fn($i) => ['_id' => $i, 'reason' => ['cold', 'late', 'wrong'][$i % 3], 'sum' => new Decimal128(sprintf('%.2f', $i / 7)), 'at' => new UTCDateTime(1767225600000 + $i * 5000000), 'steps' => array_map(fn($s) => ['n' => $s, 'ok' => ($s + $i) % 2 === 0], range(0, $i % 4)), 'empty' => [], 'map' => (object) []], range(0, 119)))->getInsertedCount());
    show('stored', fn() => $c->findOne(['_id' => 5]));
    show('builder', fn() => $c->aggregate(new Pipeline(
        Stage::match(at: Query::gte(new UTCDateTime(1767225600000 + 50000000)), steps: Query::elemMatch(Query::query(ok: true, n: Query::gt(0)))),
        Stage::set(good: Expression::filter(Expression::arrayFieldPath('steps'), Expression::eq(Expression::variable('s.ok'), true), as: 's')),
        Stage::group(_id: Expression::stringFieldPath('reason'), n: Accumulator::sum(1), sum: Accumulator::sum(Expression::decimalFieldPath('sum')), first: Accumulator::firstN(Expression::fieldPath('_id'), 3), good: Accumulator::avg(Expression::size(Expression::arrayFieldPath('good')))),
        Stage::sort(_id: 1))));
    show('updates', fn() => [$c->updateMany(['steps.ok' => false], ['$set' => ['steps.$[x].ok' => null], '$min' => ['sum' => new Decimal128('5')]], ['arrayFilters' => [['x.ok' => false, 'x.n' => ['$gte' => 2]]]])->getModifiedCount(), $c->replaceOne(['_id' => 'new'], ['a' => ['b' => []]], ['upsert' => true])->getUpsertedId(), $c->findOneAndDelete(['reason' => 'late'], ['sort' => ['sum' => -1]])]);
    show('bulk with an error', function () use ($c) { try { $c->bulkWrite([['insertOne' => [['_id' => 1]]], ['updateOne' => [['_id' => 2], ['$inc' => ['x' => 1]]]], ['deleteMany' => [['_id' => ['$lt' => 3]]]], ['replaceOne' => [['_id' => 1000], ['q' => 1], ['upsert' => true]]], ['updateOne' => [['_id' => 4], ['$inc' => ['reason' => 1]]]]], ['ordered' => false]); } catch (MongoDB\Driver\Exception\BulkWriteException $e) { $r = $e->getWriteResult(); return [array_values(array_map(fn($w) => [$w->getIndex(), $w->getCode(), $w->getMessage()], $r->getWriteErrors())), $r->getMatchedCount(), $r->getDeletedCount(), $r->getUpsertedIds()]; } });
    show('client bulk', function () use ($client) { $b = MongoDB\ClientBulkWrite::createWithCollection($client->food_php->a); $b->insertOne(['_id' => 1]); $b = $b->withCollection($client->food_php->b); $b->insertOne(['_id' => 2]); $b->updateOne(['_id' => 9], ['$set' => ['z' => 1]], ['upsert' => true]); $r = $client->bulkWrite($b); return [$r->getInsertedCount(), $r->getUpsertedCount()]; });
    show('indexes', fn() => [$c->createIndexes([['key' => ['reason' => 1, 'sum' => -1], 'name' => 'rs'], ['key' => ['at' => 1], 'expireAfterSeconds' => 999999999], ['key' => ['steps.n' => 1], 'partialFilterExpression' => ['sum' => ['$gt' => 3]]], ['key' => ['$**' => 'text'], 'default_language' => 'french']]), array_map(fn($i) => $i->getKey(), iterator_to_array($c->listIndexes()))]);
    show('explain', fn() => array_keys((array) $c->explain(new MongoDB\Operation\Find('food_php', 'refunds', ['reason' => 'cold'], ['sort' => ['sum' => -1]]))->queryPlanner->winningPlan));
    show('distinct, count', fn() => [$c->distinct('steps.n', ['reason' => 'wrong']), $c->countDocuments(['sum' => ['$gt' => 3]], ['skip' => 2, 'limit' => 30]), $c->estimatedDocumentCount()]);
    show('collections', fn() => array_map(fn($x) => $x->getName(), iterator_to_array($db->listCollections(['filter' => ['name' => ['$regex' => '^[ab]$']]]))) ?: 0);
    show('change stream', function () use ($c) { $s = $c->watch([['$project' => ['documentKey' => 1, 'operationType' => 1, 'updateDescription' => 1]]], ['maxAwaitTimeMS' => 100]); $s->rewind(); $c->updateOne(['_id' => 7], ['$set' => ['map.x' => ['1' => 'a']], '$unset' => ['steps.0' => 1]]); $c->deleteOne(['_id' => 8]); $o = []; for ($i = 0; count($o) < 2 && $i < 50; $i++) { $s->next(); if ($s->valid()) { $e = $s->current(); unset($e['_id']); $o[] = $e; } } return $o; });
    show('GridFS', function () use ($db) { $b = $db->selectGridFSBucket(['chunkSizeBytes' => 500]); $s = fopen('php://temp', 'w+'); fwrite($s, str_repeat('receipt ', 900)); rewind($s); $id = $b->uploadFromStream('r.txt', $s, ['metadata' => ['order' => 1]]); $d = $b->openDownloadStream($id); fseek($d, 7000); $x = stream_get_contents($d); $b->delete($id); return [$x, $db->selectCollection('fs.chunks')->countDocuments()]; });
    foreach (['zlib'] as $z) show("compression $z", fn() => (new Client("$uri&compressors=$z"))->food_php->refunds->countDocuments(['reason' => 'cold']));
    show('persistable classes', function () use ($db) { $db->things->insertOne(new BSONDocument(['_id' => 1, 'list' => new MongoDB\Model\BSONArray([1, new BSONDocument(['x' => 1])])])); return $db->things->findOne([], ['typeMap' => ['root' => 'array', 'document' => 'array']]); });

    $conf = new Configuration; $tmp = sys_get_temp_dir() . '/odm' . getmypid(); @mkdir($tmp);
    foreach (['Proxy', 'Hydrator', 'PersistentCollection'] as $x) { $conf->{"set{$x}Dir"}($tmp); $conf->{"set{$x}Namespace"}("Gen$x"); }
    $conf->setDefaultDB('food_odm'); $conf->setMetadataDriverImpl(AttributeDriver::create(__DIR__)); $conf->setUseTransactionalFlush(true);
    if (method_exists($conf, 'setUseNativeLazyObject') && PHP_VERSION_ID >= 80400) $conf->setUseNativeLazyObject(true);
    $client->dropDatabase('food_odm');
    $open = fn() => DocumentManager::create(new Client($uri, [], ['typeMap' => ['root' => 'array', 'document' => 'array', 'array' => 'array']]), $conf);
    $raw = $client->food_odm;
    show('ODM schema and flush', function () use ($open, $raw) {
        $dm = $open(); $dm->getSchemaManager()->createDocumentCollection(Wallet::class); $dm->getSchemaManager()->ensureDocumentIndexes(Wallet::class); $dm->getSchemaManager()->ensureDocumentIndexes(Payment::class);
        for ($i = 0; $i < 12; $i++) { $w = new Wallet; $w->id = "w$i"; $w->owner = "u$i"; $w->points = $i; $w->flags = $i % 2 ? ['a' => ['b' => 1]] : []; $e = new Entry; $e->kind = 'open'; $e->sum = '0.00'; $e->at = new DateTimeImmutable('2026-01-01T00:00:00Z'); $w->entries->add($e); $dm->persist($w);
            foreach ([Card::class, Cash::class] as $k) { $p = new $k; $p->wallet = $w; $p->amount = "$i.50"; $p->at = new DateTime('2026-02-0' . (1 + $i % 5) . 'T10:00:00Z'); $p->tags = array_slice(['a', 'b', 'c'], $i % 3); $dm->persist($p); } }
        $dm->flush();
        return [$raw->wallets->findOne(['_id' => 'w3']), $raw->payments->find([], ['sort' => ['_id' => 1], 'limit' => 3])->toArray(), array_map(fn($i) => $i->getName(), iterator_to_array($raw->payments->listIndexes()))];
    });
    show('ODM change and collections', function () use ($open, $raw) { $dm = $open(); $w = $dm->find(Wallet::class, 'w5'); $w->points += 10; $w->entries[0]->kind = 'was open'; $e = new Entry; $e->kind = 'pay'; $e->sum = '9.99'; $w->entries->add($e); $dm->flush(); $w->entries->remove(0); $dm->flush(); return $raw->wallets->findOne(['_id' => 'w5']); });
    show('ODM version clash', function () use ($open) { $a = $open(); $b = $open(); $x = $a->find(Wallet::class, 'w6'); $y = $b->find(Wallet::class, 'w6'); $x->owner = 'x'; $a->flush(); $y->owner = 'y'; try { $b->flush(); return 'saved'; } catch (LockException) { return 'clash'; } });
    show('ODM queries', function () use ($open) { $dm = $open(); $q = $dm->createQueryBuilder(Card::class); $r = $q->field('amount')->gt('3.00')->addOr($q->expr()->field('tags')->all(['b', 'c']), $q->expr()->field('at')->lt(new DateTime('2026-02-02T00:00:00Z')))->sort('id')->hydrate(false)->getQuery()->execute()->toArray();
        $u = $dm->createQueryBuilder(Payment::class)->updateMany()->field('tags')->addToSet('z')->field('last')->set(['kind' => 'q'])->field('amount')->gte('8')->getQuery()->execute()->getModifiedCount();
        $f = $dm->createQueryBuilder(Cash::class)->findAndUpdate()->returnNew()->field('wallet')->references($dm->getReference(Wallet::class, 'w2'))->field('change')->set(5)->getQuery()->execute(); return [array_column($r, '_id'), $u, $f->id, $f->change, $f->wallet->owner]; });
    show('ODM aggregation', function () use ($open) { $dm = $open(); $b = $dm->createAggregationBuilder(Payment::class); $b->match()->field('amount')->gt('1')->lookup('wallet')->alias('w')->unwind('$w')->group()->field('id')->expression($b->expr()->field('type')->expression('$type')->field('odd')->mod('$w.points', 2))->field('sum')->sum('$amount')->field('n')->sum(1)->sort('_id', 1); return iterator_to_array($b->getAggregation()); });
    show('ODM unique index broken in a flush', function () use ($open, $raw) { $dm = $open(); foreach (['u100', 'u1'] as $i => $o) { $w = new Wallet; $w->id = "n$i"; $w->owner = $o; $dm->persist($w); } try { $dm->flush(); return 'saved'; } catch (Throwable $e) { return [code($e), $raw->wallets->countDocuments(['_id' => ['$in' => ['n0', 'n1']]])]; } });
    show('ODM remove', function () use ($open, $raw) { $dm = $open(); $dm->remove($dm->find(Payment::class, 2)); $dm->createQueryBuilder(Payment::class)->remove()->field('id')->in([5, 6])->getQuery()->execute(); $dm->flush(); return [$raw->payments->countDocuments(), $raw->doctrine_increment_ids->find()->toArray()]; });
    array_map(unlink(...), glob("$tmp/*")); @rmdir($tmp);
}
