# The server's threads

The players' sync has a thread to itself. Scripts, voice, the network, the web pages and the console each have others, so
a script that takes seconds, a slow disk or a console window someone is selecting text in does not hold back a pose.

| Thread | How many | What it does |
|---|---|---|
| sync | 1 | The core: every datagram but voice, joins, the tick |
| streamer | `vimp_threads_streamer`, the sync's thread included | At each tick, who sees what and what each player is sent, poses included |
| `net-send-N` | `vimp_threads_send` | Sends the datagrams. A player always has the same one, so theirs leave in order |
| `receive` | 1 | Reads the socket, and nothing else |
| `voice` | 1 | Who hears a frame of whose voice |
| `scripts` | 1 | Every resource's Lua, and the JavaScript and C# hosts; the database; starting, stopping and hashing resources |
| `web` | 1 | `info.json`, the client files, the HTTP handlers of resources |
| `log`, `disk` | 1 each | The console and its file; the players' logs (`vimp_client_logs`) |
| `files` | 1 | `bans.json`, `player-ids.txt`, `server-keys.txt`, recordings |

## Settings

In `server.cfg`, read at the start:

```cfg
set vimp_threads_send 4
set vimp_threads_streamer 4
```

Both take 1 to 32. The default is a quarter of the threads the machine runs at once, from 1 to 4. The console says at the
start what is used, and warns when it is more than the machine has: then lower them.

`vimp_threads_streamer 1` leaves that work to the sync's thread. Up to some 100 players that is the quickest, by 0.2 ms
a tick at most; with 500, a tick takes 4.2 ms with one thread, 2.3 with two, 1.3 with four and 1.0 with eight.

For someone who comes from alt:V's `[threads]`:

| alt:V | Here |
|---|---|
| `syncSend` | `vimp_threads_send` |
| `streamer` | `vimp_threads_streamer` |
| `syncReceive` | None: one thread reads far more than 500 players send, and several would put a player's poses out of order, which drops the late ones |
| `migration` | None: choosing who owns an entity takes too little to share out |

## A script that does not come back

Resources share one thread, as in FiveM. A script that loops without `Wait` still holds the **other scripts**, and what
needs an answer of theirs: joins (`playerConnecting`), chat, commands, and hits (`weaponDamageEvent`), which wait and are
not let through, so that a hang does not switch an anti-cheat off. Poses, vehicles and voice go on.

After a second the console names the resource, and says when it lets go:

```text
scripts: "hog" has held the scripts for 1.0 s: every resource waits, and with them joins, chat and damage; ...
scripts: "hog" let go after 3.1 s
```

Meanwhile `say`, `kick`, `ban`, `quit` and the other built-in commands work from the server's window. `quit` gives the
resources 60 s to stop, 10 s when one already held the others.

## When the machine does not follow

Nothing waits without a limit. Past it datagrams are lost, as the network would lose them, and the stats line says so
(`overloaded: N datagram(s) in and M out lost`); poses are followed by newer ones, and reliable messages are sent again.
What waits for `files` has no limit, so that no ban is lost; it is written before the server ends (5 s at the most). A file
that cannot be written is said in the console (`files: ...`), a moment after the command that changed it.
Past 100,000 waiting events, those of players' scripts, chat and commands are dropped, and the console says how many.

## Working on it

- The core (`lib.rs`) knows of no thread but the streamer's. What scripts want of it are `Asks`, run on the sync's
  thread between two datagrams; what they need to know of it comes with the event (`Given`), or 20 times a second
  whatever the tick (`World`), which is when `Wait(0)` comes back too. All in `server/src/scripting.rs`.
- Ids are reused: an `Ask` about a player or an entity that left before the scripts knew is dropped (`Link::apply`).
- Never wait for another thread, read or write a file, or write to the console on the sync's thread. A file the core keeps
  is a `disk::Kept`. (Left there: `record` makes its file and `record list` reads the folder, when an admin asks.)
- `cargo test --release -p vimp-server --test threads` runs the real server with a resource that hangs.
- `cargo run --release -p vimp-server --example core_load -- 500 10 400 4` times the core (players, seconds, metres they
  are spread over, streamer threads), and `--example pose_gaps -- 127.0.0.1:7788 64 20` how regularly poses come out of a
  running server.
