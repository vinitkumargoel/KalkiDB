# The same files over SFTP

With `--sftp`, programs such as FileZilla, WinSCP, `sftp`, `scp` and rclone store and read the files of your buckets, as they do on any server with SSH. It is off until you turn it on, and works with and without `--s3`.

## Start it

1. Start the server with `--auth` and `--sftp`. By convention the port is 6000 above the database's:

   ```bash
   kalkidb --auth --sftp 33017
   ```

   This listens on the same machine only. For others, write `--sftp 0.0.0.0:33017`. SSH encrypts everything itself, so this port needs no certificate.
2. Make a key for files, in the dashboard under Buckets, Keys. It is the same as [for S3](files.md#start-it).
3. Connect. The id of the key is the user name, and its secret the password:

   ```bash
   sftp -P 33017 KEY_ID@localhost
   ```

   The first time, the program shows the server's own key and asks if it is right. The server writes the same `SHA256:…` into its log when it starts.

The dashboard has these steps with your address filled in: press Connect, then Files over SFTP.

Users of the database can sign in too, with their name and password. A user who isn't in `admin` writes `name@database`.

Behind [`tailscale serve`](tunnels.md#with-tailscale-serve) or a load balancer, all connections seem to come from there. If it speaks the PROXY protocol, name it with `--sftpProxy 127.0.0.1`, and keys that are bound to addresses work. Each of its connections then has to begin with that
protocol's header.

## What one sees

The folders on top are the buckets, and `/photos/2026/a.jpg` is the file `2026/a.jpg` in the bucket `photos`. Who may see all buckets can make one with `mkdir /name`, and delete an empty one.

| Program | How |
| --- | --- |
| `sftp` | as above. With `-b` for a script, add `-o BatchMode=no` before it, since it can't ask for a password otherwise |
| `scp` | `scp -P 33017 photo.jpg KEY_ID@localhost:/photos/`. Not with `-O`, which wants a shell |
| FileZilla, WinSCP, Cyberduck | protocol SFTP, the host, the port, the id and the secret |
| rclone | `rclone config create kalkidb sftp host=localhost port=33017 user=KEY_ID pass=SECRET`, then `rclone sync photos kalkidb:/photos` |
| lftp | `lftp -u KEY_ID sftp://localhost:33017`, then `mirror -R photos /photos` |
| sshfs | `sshfs -p 33017 KEY_ID@localhost:/photos ./photos`, for copying. Editors that change files in place get errors |
| paramiko | `SSHClient.connect(…, look_for_keys=False, allow_agent=False)`: once it has tried a key, its password isn't heard |

Tested are OpenSSH, PuTTY's psftp, rclone, lftp, sshfs and paramiko.

## Who may do what

A key may do here what it may do over S3, and nothing else. The server asks the same rules, for each step:

- A key for one folder sees the way to it and what is in it. No path leads out, with `..` or otherwise, and there are no links.
- A key that only uploads can't read or list, nor see whether a file is there.
- [Policies](files.md#keys-from-a-script) count too. The condition `aws:SecureTransport` is always true here.
- A user of the database may do what they may on the dashboard's page Buckets.
- When a key is stopped, renewed, deleted or expires, or a user gets another password, their open connections end within about a second, and what they were uploading is dropped. Fewer rights hold at once.

Wrong passwords are slowed down as at the other doors, and after a few on one connection it is closed. There is no shell, no command, and no forwarding of ports: signing in here opens files, and nothing else on the machine.

## What is different from a disk

- **A file is there once it is whole.** Until the program closes it, everybody sees the old one. A connection that breaks leaves nothing, and the old file stays.
- **Files are written from beginning to end.** Adding to a file, going on with a part of one, and cutting one all work, and store it anew. Going back to change what was just written is refused, and so are gaps of more than 64 MB beside what was sent. That counts for all files of a key or user within an hour. A program that writes to a file after it was renamed or deleted gets an error, at the latest when it closes the file.
- **Renaming a folder** moves its files one after the other. If that breaks off, some are in the old folder and some in the new one, and none is lost. In a bucket with versions, or from one bucket into another, a rename copies the file.
- **A folder** is only there with a file in it, or if it was made with `mkdir`.
- **Permissions and owners** are taken without an error and not kept. Times are, as `mtime` in the file's own words, where rclone has them over S3 too.
- **Older versions, the bin, links and settings of a bucket** are in the dashboard and over S3. In a bucket that keeps versions, a file that is replaced or deleted here stays as an older one.
- **Locked files** stay, as over S3: a new file of the same name, a rename or a delete only hides them, and in the dashboard they are still there. Their time can't be set any more once they are stored, which `rclone` needs `--sftp-set-modtime=false` for.
- **Names** that a path can't have, such as `a//b` or `a/../b`, are left out. S3 can reach them.

## Limits

| | |
| --- | --- |
| Connections | 384 that have signed in, 96 for one key or user, and fewer once not many are left. Beside them 128 that are signing in, 32 of those from one address |
| Sessions | 256, 64 for one key or user. With less than 4 GB of memory one for each 16 MB, and half of them for one key or user. When the whole server is short of memory for connections, fewer |
| Files open in a session | 64 |
| A path after the bucket | 1024 bytes, 1023 for a folder |
| Memory | One key or user gets a quarter of what there is for SFTP, which is a sixteenth of the machine's, and 16 MB at least. A file that is being written takes up to 1 MB. Who wants to write more files at once gets an error; who reads more at once is slower |
| Time to sign in | 60 seconds |

What it can't do:

- Signing in with an SSH key instead of a password.
- The second step of a user's sign-in isn't asked for, as with drivers. Give programs a key of their own.
- Temporary keys with a session token don't work, since SFTP has no place for the token.
- Sharded clusters, as with `--s3`.

## Replica sets

Start every member with `--sftp`. Files are changed on the primary, and the others say which one that is. They still show and read files.

Each server makes its own key at its first start, in `sftp_host_key` in the data folder. If all members have one name for programs, copy this file to each of them, or programs warn of a changed server when another takes over. An own key works too: unlocked, of the kind ed25519, as `ssh-keygen -t ed25519 -N ""` makes it. Whoever has the file can pretend to be the server.
