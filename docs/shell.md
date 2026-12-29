# The shell

`kalkidb shell` is a prompt for the commands that you know from `mongosh`. It is part of the program, so there is nothing to install, and it starts at once.

```bash
kalkidb shell                                         # the database test on localhost:27017
kalkidb shell shop                                    # another database there
kalkidb shell mongodb://ann@db.example.com/shop       # another machine; asks for the password
```

```js
test> use shop
switched to db shop
shop> db.birds.insertOne({ name: "heron", legs: 2 })
{
  acknowledged: true,
  insertedId: ObjectId('6592a1c07d1e4f0a5c3b2d19')
}
shop> db.birds.find({ legs: 2 }, { _id: 0 })
[ { name: 'heron', legs: 2 } ]
```

AI agents and scripts that want JSON in and JSON out are better served by [the other commands](cli.md), such as `kalkidb find`.

## At the prompt

| | |
| --- | --- |
| `help`, `db.help()`, `db.birds.help()`, `rs.help()`, `sh.help()` | what there is |
| `show dbs`, `show collections`, `show users`, `show roles`, `show profile`, `show log global` | what the server has |
| `it` | the next 20 documents of the last answer |
| Tab | completes commands, methods, collections and operators such as `$group` |
| Up, Down, Ctrl-R | earlier lines. They are kept in `~/.kalkidb_history`, which only you can read; lines that may hold a password are left out |
| Ctrl-C | drops the line, or stops what is running |
| `exit`, Ctrl-D | leaves |

A line that isn't complete goes on in the next one. Everything is JavaScript: variables, functions, loops, `async` and `await` all work, and
a command waits for its answer without `await`.

At a prompt, `~/.kalkidbrc.js` runs first, if you have one. It can hold functions of your own, or a `prompt`:

```js
prompt = () => `${db}: `;
config.set("displayBatchSize", 50);
```

## In scripts

```bash
kalkidb shell shop --quiet --eval 'db.birds.countDocuments()'
kalkidb shell shop --quiet --json=relaxed --eval 'db.birds.find()' | jq '.[].name'
kalkidb shell shop report.js
echo 'db.birds.drop()' | kalkidb shell shop --quiet
```

`--eval` shows the value of its code, and a file shows only what it prints. With `--json` the value is [extended JSON](https://www.mongodb.com/docs/manual/reference/mongodb-extended-json/).
The shell ends with 0 when all went well and with 1 when something failed; `quit(3)` ends it with 3. `kalkidb shell --help` lists all options.

## Connecting

An address is the same as for MongoDB's drivers, also for replica sets: `mongodb://a:27017,b:27017/shop?replicaSet=rs0`. The shell then finds the primary, and finds the new one after a
failover. Without `replicaSet` and with a single host it talks to that server alone, even if that is a secondary.

**Passwords** on a command line can be seen by others on the machine. With `-u ann` the shell asks for it. For a script, put it into the environment as `KALKIDB_PASSWORD`, or into a file
that you name with `--passwordFile`. `KALKIDB_URI` can hold a whole address, which is used when you give none.

**The first user** of a server with `--auth` can be made from the same machine, as in MongoDB:

```bash
kalkidb shell admin --eval 'db.createUser({ user: "admin", pwd: passwordPrompt(), roles: ["root"] })'
```

**TLS:** `--tls` encrypts, `--tlsCAFile` names the authority that signed the server's certificate, and `--tlsCertificateKeyFile` is a certificate of your own. With
`--authenticationMechanism MONGODB-X509` that certificate also signs you in.

## What is different from mongosh

`mongosh` itself works with KalkiDB as well, and does more. In this shell:

- **There are no Node.js modules:** no `require`, `import`, `fs`, `fetch` or `setTimeout`. `load("file.js")` runs another file and `sleep(1000)` waits.
- **`mongodb+srv://` addresses** don't work. Name the hosts instead.
- **Of a replica set, only the primary is asked**, unless you name one member. A read preference in the address is passed on, but it doesn't choose another member.
- **No field-level encryption, no Atlas commands and no snippets**, and `edit` doesn't open an editor.
- **Error messages of the language** have other words, such as `can't access property "x" of null`.
- **`EJSON.parse` keeps a `$numberLong` as a `Long`**, where `mongosh` makes a plain number of it.
- **`_id`s and numbers:** whole numbers are saved as 32-bit integers when they fit and as doubles when they don't, as in `mongosh`. `Long("5")` and `Decimal128("1.5")` make the others.
- **On Windows** nobody has tried the prompt yet.
