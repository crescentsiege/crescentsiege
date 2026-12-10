Crescent Siege soak bundle
==========================

This bundle runs a soak: a scratch game server with about 50 scripted players (bots) for an
hour, sampled every 30 seconds, to show whether memory, file descriptors, the database's
write-ahead log and the log directory level off. It is self-contained. BUNDLE-INFO names the
architecture it is for and the engine commit it was made from.


Run it
------

    tar -xzf cs-soak-<arch>.tar.gz
    cd cs-soak-<arch>
    ./run-soak.sh

Run it at a quiet time, as an ordinary user (not root), in a terminal that stays open, such as
a tmux or screen session. It takes about 65 minutes. Options:

    --minutes N   length of the measured span (default 60; the summary judges the last 40)
    --bots N      number of bots (default 50)
    --port N      login port on 127.0.0.1; the world uses N+1 (default 47100)
    --interval S  seconds between samples (default 30)
    --jobs N      compile jobs when building from source (default 2)
    --build-only  only build the binaries (from-source bundles)

If the bundle has a src/ folder instead of bin/, the first run builds cs-server and the load
tool from that source, niced, into build/ inside the bundle. That needs:

  - Rust, installed with rustup (see the Rust project's install page). The source pins its
    toolchain version, and rustup downloads it on the first build. An older Rust from the
    system's packages is not enough.
  - A C and a C++ compiler (gcc and g++, or clang), for the bundled SQLite, zstd, ring and the
    Luau script runtime.
  - Internet access for cargo to download the crates, unless they are already in cargo's cache.

The build takes from several minutes to about an hour, depending on the machine and --jobs.
To build ahead of time, run ./run-soak.sh --build-only. Later runs reuse the binaries in bin/.

python3 (standard library only) writes the summary. Without it the run still completes and
leaves the raw data.


What it does
------------

1. Checks that the host has the bundle's architecture, that ports N and N+1 are free, and that
   no other soak of this bundle is running.
2. Empties data/ inside the bundle, writes data/server.toml and starts cs-server with
   `nice -n 19` (and `ionice -c3` where available): login and world on 127.0.0.1 only, the
   unsigned synthetic content in realm/store, a new SQLite database, logs and the status socket,
   all in data/. It ignores CS_* environment variables, and the server it starts never sees them.
3. Runs the load tool (bin/load), niced, with 50 bots for the measured span, after a 60-second
   idle baseline and a ramp of about a minute. Each bot logs in, walks, fights, chats, trades,
   walks through the gates between the two zones, and logs out or drops its connection and comes
   back after a pause.
4. Every 30 seconds records the server's RSS and peak RSS, threads, open file descriptors by kind,
   CPU time, the database and WAL sizes, the log directory's size and file count, the load
   average and `cs-server status --json`.
5. When the bots have logged out, records the final status, shuts the server down with
   `cs-server shutdown`, waits for it to exit, and writes results/summary.md.

On any exit (finished, failed, Ctrl-C or --stop) it stops everything it started, and only that.


What it does not touch
----------------------

It does not touch any other server, database, configuration, port or service, and it writes
only inside the bundle folder. It needs no root rights and changes no system settings. Its
server listens on 127.0.0.1 only, so nothing outside the machine can reach it. Its certificate,
password and accounts are made for this bundle and are good for nothing else. A from-source build
writes only to build/ in the bundle and to rustup's and cargo's own folders in your home
directory.

It does use CPU, memory (the server about 100-250 MiB, the bots less) and disk (a few MiB in
data/). Everything runs at the lowest priority, so other work on the machine comes first.


Stop it early
-------------

Press Ctrl-C in its terminal, or run `./run-soak.sh --stop` from another terminal in the bundle
folder. It shuts its server down, stops the bots and the sampler, and still writes a summary
marked "incomplete". During a from-source build, --stop takes effect when the build step ends;
Ctrl-C stops it at once.


What to send back
-----------------

results/summary.md. It holds the slopes over the last 40 minutes, tick times (mean, p99, worst),
login latency (p50, p99), RSS, the final status, the counts of warnings and errors, a 5-minute
timeline and the raw samples. If something went wrong, also send results/load.out and the last
100 lines of results/server.out.

The run prints where the results are. A later run moves an earlier results/ folder aside to
results-before-<time>/. To clean up, delete the bundle folder.
