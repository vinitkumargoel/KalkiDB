# Tests of file storage

What [files.md](../../docs/files.md) promises, tried from outside: over S3's protocol, on servers that each test starts itself.

```bash
pip install boto3 pymongo                                  # and awscli and s3cmd, for tools.py
cargo build --features tiny-segments                       # small volumes, so that they fill up, get cleaned and go within seconds
python3 tests/files/run.py target/debug/kalkidb            # all, several at a time; --long takes an hour instead of minutes
python3 tests/files/run.py target/debug/kalkidb crash      # one of them
KALKIDB=target/debug/kalkidb python3 tests/files/crash.py 600 17     # directly, here 600 seconds with the seed 17
```

TABLE

`server.py` starts and stops servers, `lab.py` has what several tests need, such as requests that a test signs itself. Every other `.py` file here is a test that `run.py` finds by itself: it ends with 0 if all is well and
with 3 if it can't run on this machine, and its last line says what it found.

Numbers of `many.py` and `mix.py` mean something only for a release build on a machine that does nothing else. `run.py` runs them alone, after all others.
