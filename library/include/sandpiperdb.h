/* SandpiperDB inside an application: a database that speaks MongoDB's commands, in a directory of its own, without a server.

   A command is a document as MongoDB's drivers send it, with the name of the database in "$db"; the reply is a document too.
   https://www.mongodb.com/docs/manual/reference/command/ describes them. Documents are BSON, or JSON where a function says so.

   All functions may be called from any number of threads at the same time, unless they say otherwise. */
#ifndef SANDPIPERDB_H
#define SANDPIPERDB_H

#include <stddef.h>
#include <stdint.h>

/* When the disk fails, or something else goes wrong that only reading the data again can put right, the program goes on, but this
   database is of no more use: all commands, also those that were running, waiting or only read, get the error with "code" 39,
   and nothing more is written. Its message says why. A command that gets it may have changed something or not. Close the database, free all
   handles for the directory and open it again: everything that was confirmed is there, unless the disk lost it. If it cannot be opened, the
   error says what is wrong. Other databases of the program are not touched by this. */
#define SANDPIPERDB_FAILED 39 /* the "code" */

#ifdef __cplusplus
extern "C" {
#endif

/* The version of this header. sandpiperdb_version() gives that of the library, as text. */
#define SANDPIPERDB_VERSION "0.1.0"

typedef struct sandpiperdb sandpiperdb;

/* A reply. Set it to zeros before its first use: sandpiperdb_reply r = {0}; It can be given to one call after another, each of
   which replaces what is in it and uses its memory again. Free it at the end. */
typedef struct {
    uint8_t *data;
    size_t length;
    size_t capacity;
} sandpiperdb_reply;

/* What the functions return. */
#define SANDPIPERDB_OK 0
/* The database could not be opened or flushed. Why a flush failed is what the next command says. A command that fails is not this: its reply says so, with "ok" 0. */
#define SANDPIPERDB_ERROR 1
/* Only with SANDPIPERDB_QUICK or SANDPIPERDB_BRIEF: nothing has happened and there is no reply, because the command takes longer or has to wait.
   Run it again without that flag, on a thread that may take its time. */
#define SANDPIPERDB_LATER 2
/* Only with one of those two: the reply is there, but what it promises ("j": true, or a majority) is only true once
   sandpiperdb_flush() has returned. */
#define SANDPIPERDB_UNFLUSHED 3

/* For sandpiperdb_open: transactions, change streams and retryable writes. They need a log of all changes, up to 990 MB of it.
   A directory that was opened with them once always has them. */
#define SANDPIPERDB_TRANSACTIONS 1
/* For sandpiperdb_call: do not keep this thread for long. For event loops. */
#define SANDPIPERDB_QUICK 1
/* The same for threads that keep all others from running, as Python's do while they hold its lock: gives up after some 20 microseconds of
   work, and when a command would make several changes, start a transaction, or wait for what another thread of the program has to do
   first. It also gives up as long as sandpiperdb_log() has a function to call, which may want that lock. */
#define SANDPIPERDB_BRIEF 2

/* Opens the database in a directory, which is made if it is not there. One process at a time can have it open, be it an
   application or a server; within it, the same directory may be opened several times, and different ones too. When this fails, it
   writes why to `error`, which has room for `size` bytes. After fork(), only the parent can go on using what was open. */
int sandpiperdb_open(const char *directory, int flags, sandpiperdb **db, char *error, size_t size);

/* Runs a command and waits for its reply. */
int sandpiperdb_run(sandpiperdb *db, const uint8_t *command, size_t length, sandpiperdb_reply *reply);

/* The same with flags, and with one list of the command beside it: `list` names it, such as "documents" for insert, "updates" or
   "deletes", and `items` are its documents, one after the other. That is faster than an array within the command. Without a
   list, give NULL, NULL, 0. */
int sandpiperdb_call(sandpiperdb *db, const uint8_t *command, size_t length, const char *list, const uint8_t *items, size_t size, int flags,
                     sandpiperdb_reply *reply);

/* Runs a command that is written as MongoDB's extended JSON. The reply is JSON as well, and ends with a zero byte that its length
   does not count. */
int sandpiperdb_run_json(sandpiperdb *db, const char *command, sandpiperdb_reply *reply);

/* Waits until everything that has been written is on disk. */
int sandpiperdb_flush(sandpiperdb *db);

/* Closes the database once running commands have ended; those that only read or wait are interrupted. `db` stays valid: commands
   that come later get an error. A failure in here is only told to sandpiperdb_log(): call sandpiperdb_flush() first to know. When a program ends without closing, what it wrote is still there: only a power cut can take the last
   tenth of a second, unless the command asked for "j": true or sandpiperdb_flush() came after it. */
void sandpiperdb_close(sandpiperdb *db);

/* Closes the database if need be and gives `db` back. No other thread may use it any more. */
void sandpiperdb_free(sandpiperdb *db);
void sandpiperdb_reply_free(sandpiperdb_reply *reply);

/* Has `hear` called with each line that a server would write to its log, for all databases of the process; NULL ends that. It is
   called from any thread, one at a time, and must not call this library. */
void sandpiperdb_log(void (*hear)(void *context, const char *line), void *context);

const char *sandpiperdb_version(void);

#ifdef __cplusplus
}
#endif
#endif
