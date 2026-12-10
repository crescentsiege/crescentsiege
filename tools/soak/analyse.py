#!/usr/bin/env python3
"""Soak analysis: writes RESULTS/summary.md from what run-soak.sh collected in RESULTS.

usage: analyse.py RESULTS

RESULTS holds samples.tsv and status.jsonl (sample.sh), load.out (the load tool's report),
server.out (the server's console log), final-status.txt and final-status.json (`cs-server status`
after the bots logged out) and run.env (the run's settings and times, `key=value` lines).

The judged window is the last 40 minutes of the measured span (all of it when shorter). Slopes are
least-squares fits with two standard errors. Python 3 standard library only.
"""

import json
import os
import re
import sys

JUDGED_SECS = 40 * 60

SLOPES = [
    ("rss_kib", "RSS", "KiB/h"),
    ("hwm_kib", "VmHWM", "KiB/h"),
    ("fds", "open FDs", "FDs/h"),
    ("fd_sockets", "sockets", "sockets/h"),
    ("fd_files", "files", "files/h"),
    ("threads", "threads", "threads/h"),
    ("db_bytes", "database", "bytes/h"),
    ("wal_bytes", "WAL", "bytes/h"),
    ("log_bytes", "log directory", "bytes/h"),
    ("cpu", "CPU", "%/h"),
]


def read_env(path):
    env = {}
    if os.path.exists(path):
        with open(path, encoding="utf-8") as f:
            for line in f:
                key, sep, value = line.rstrip("\n").partition("=")
                if sep:
                    env[key] = value
    return env


def read_samples(path, ticks_per_sec):
    rows = []
    if not os.path.exists(path):
        return rows
    with open(path, encoding="utf-8") as f:
        head = f.readline().split()
        for line in f:
            parts = line.split()
            if len(parts) != len(head):
                continue
            try:
                rows.append({k: float(v) for k, v in zip(head, parts)})
            except ValueError:
                continue
    prev = None
    for row in rows:
        row["cpu"] = 0.0
        if prev is not None:
            dt = row["epoch"] - prev["epoch"]
            if dt > 0:
                row["cpu"] = (row["cpu_ticks"] - prev["cpu_ticks"]) / ticks_per_sec / dt * 100
        prev = row
    return rows


def read_status(path):
    status = {}
    if not os.path.exists(path):
        return status
    with open(path, encoding="utf-8") as f:
        for line in f:
            try:
                item = json.loads(line)
                status[int(item["epoch"])] = item["status"]
            except (ValueError, KeyError, TypeError):
                continue
    return status


def slope(points):
    """Least-squares slope per second and its standard error, or None for fewer than 3 points."""
    n = len(points)
    if n < 3:
        return None
    mx = sum(x for x, _ in points) / n
    my = sum(y for _, y in points) / n
    sxx = sum((x - mx) ** 2 for x, _ in points)
    if sxx == 0:
        return None
    b = sum((x - mx) * (y - my) for x, y in points) / sxx
    resid = sum((y - (my + b * (x - mx))) ** 2 for x, y in points)
    se = (resid / (n - 2)) ** 0.5 / sxx ** 0.5
    return b, se


def trend(b, se, mean):
    """'level' when the slope is within two standard errors of zero, or under 1 % of the mean per
    hour; otherwise 'rising' or 'falling'."""
    if abs(b) <= 2 * se or abs(b * 3600) <= 0.01 * abs(mean):
        return "level"
    return "rising" if b > 0 else "falling"


def zone_chars(st):
    if not isinstance(st, dict):
        return "-"
    return " ".join(
        f"z{z.get('id')}:{z.get('characters')}" for w in st.get("worlds", []) for z in w.get("zones", [])
    )


def tick_text(st):
    if not isinstance(st, dict) or not isinstance(st.get("tick"), dict):
        return "-"
    tick = st["tick"]
    return f"{tick.get('mean_ms') or 0:.2f}/{tick.get('worst_ms') or 0:.2f}"


def grouped_warnings(path):
    """WARN and ERROR lines of a server log grouped by level, target and message (fields dropped)."""
    groups = {}
    if not os.path.exists(path):
        return groups
    with open(path, encoding="utf-8", errors="replace") as f:
        for line in f:
            tokens = line.split()
            level = next((i for i, t in enumerate(tokens) if t in ("WARN", "ERROR")), None)
            if level is None or level > 2:
                continue
            words = [t for t in tokens[level + 1:] if "=" not in t]
            key = f"{tokens[level]} {' '.join(words)}"
            groups[key] = groups.get(key, 0) + 1
    return groups


def main(results):
    env = read_env(os.path.join(results, "run.env"))
    ticks_per_sec = float(env.get("clk_tck", "100") or 100)
    rows = read_samples(os.path.join(results, "samples.tsv"), ticks_per_sec)
    status = read_status(os.path.join(results, "status.jsonl"))
    load_out = ""
    load_path = os.path.join(results, "load.out")
    if os.path.exists(load_path):
        with open(load_path, encoding="utf-8", errors="replace") as f:
            load_out = f.read()

    load_start = int(env.get("load_start", "0") or 0)
    minutes = float(env.get("minutes", "0") or 0)
    settled = re.search(r"bots in the world after ([0-9.]+) s", load_out)
    measured_from = load_start + (float(settled.group(1)) if settled else 0)
    measured_to = measured_from + minutes * 60
    load_end = int(env.get("load_end", "0") or 0)
    if load_end and load_end < measured_to:
        measured_to = load_end
    judged_from = max(measured_from, measured_to - JUDGED_SECS)
    window = [r for r in rows if judged_from <= r["epoch"] <= measured_to]

    out = []
    w = out.append
    w("# Soak summary\n")
    early = env.get("stopped_early", "")
    w(f"- **Result:** {env.get('result', 'unknown')}" + (f" (stopped early: {early})" if early else ""))
    w(f"- **Bundle:** {env.get('bundle', '-')}, commit {env.get('commit', '-')}")
    w(f"- **Machine:** {env.get('machine', '-')}; {env.get('cpus', '-')} CPUs; {env.get('mem', '-')}")
    w(f"- **Run:** {env.get('bots', '-')} bots, {env.get('minutes', '-')} min measured; sample every "
      f"{env.get('interval', '-')} s; started {env.get('started', '-')}")
    w(f"- **Load average:** {env.get('loadavg_before', '-')} before, {env.get('loadavg_after', '-')} after")
    w(f"- **Judged window:** {len(window)} samples, the last "
      f"{(measured_to - judged_from) / 60:.1f} min of the measured span")
    w("")

    w("## Slopes over the judged window\n")
    w("| Measure | Slope | ±2 s.e. | Min | Max | Mean | Trend |")
    w("|---|---|---|---|---|---|---|")
    for key, label, unit in SLOPES:
        pts = [(r["epoch"], r[key]) for r in window if key in r]
        fit = slope(pts)
        if fit is None:
            w(f"| {label} | - | - | - | - | - | too few samples |")
            continue
        b, se = fit
        vals = [y for _, y in pts]
        mean = sum(vals) / len(vals)
        w(f"| {label} | {b * 3600:.1f} {unit} | {2 * se * 3600:.1f} | {min(vals):.0f} | {max(vals):.0f} "
          f"| {mean:.1f} | {trend(b, se, mean)} |")
    w("")

    w("## Ticks, logins and memory (load tool)\n")
    picked = [line for line in load_out.splitlines()
              if line.startswith(("idle ticks:", "load ticks:", "logins:", "server idle:", "server load:",
                                  "bots:", "measured:", "soak:", "errors:", "census:", "load:", "traffic:",
                                  "trades:", "server warnings and errors:"))]
    w("```text")
    w("\n".join(picked) if picked else "(no load report)")
    w("```\n")
    ticks = re.findall(r"load ticks: zone (\d+): (\d+) ticks, budget ([^,]+), p50 ([0-9.]+) ms p95 ([0-9.]+) ms "
                       r"p99 ([0-9.]+) ms max ([0-9.]+) ms mean ([0-9.]+) ms", load_out)
    if ticks:
        w("| Zone | Ticks | Budget | Mean ms | p99 ms | Worst ms |")
        w("|---|---|---|---|---|---|")
        for zone, count, budget, _p50, _p95, p99, worst, mean in ticks:
            w(f"| {zone} | {count} | {budget} | {mean} | {p99} | {worst} |")
        w("")
    logins = re.search(r"^logins: (\d+) timed, p50 ([0-9.]+) ms p95 ([0-9.]+) ms p99 ([0-9.]+) ms "
                       r"max ([0-9.]+) ms", load_out, re.M)
    if logins:
        w(f"Login (Argon2id check, queue and round trip): {logins.group(1)} logins, p50 {logins.group(2)} ms, "
          f"p99 {logins.group(4)} ms, max {logins.group(5)} ms.\n")
    if rows:
        rss = [r["rss_kib"] for r in rows]
        w(f"RSS from the samples: first {rss[0] / 1024:.1f} MiB, last {rss[-1] / 1024:.1f} MiB, max "
          f"{max(rss) / 1024:.1f} MiB; VmHWM {rows[-1]['hwm_kib'] / 1024:.1f} MiB.\n")

    w("## Final state (after the bots logged out)\n")
    final_text = os.path.join(results, "final-status.txt")
    w("```text")
    if os.path.exists(final_text):
        with open(final_text, encoding="utf-8", errors="replace") as f:
            w(f.read().strip() or "(empty)")
    else:
        w("(not captured)")
    w("```\n")
    final_json = os.path.join(results, "final-status.json")
    try:
        with open(final_json, encoding="utf-8") as f:
            final = json.load(f)
        chars = [z.get("characters") for wd in final.get("worlds", []) for z in wd.get("zones", [])]
        empty = final.get("connections") == 0 and all(c == 0 for c in chars)
        w(f"Connections {final.get('connections')}, characters per zone {zone_chars(final)}: "
          f"{'empty, as expected' if empty else 'NOT EMPTY'}.\n")
    except (OSError, ValueError, AttributeError):
        w("No JSON final status.\n")

    w("## Server warnings and errors (whole run)\n")
    groups = grouped_warnings(os.path.join(results, "server.out"))
    errors = sum(c for k, c in groups.items() if k.startswith("ERROR"))
    warns = sum(c for k, c in groups.items() if k.startswith("WARN"))
    w(f"ERROR lines: {errors}; WARN lines: {warns}.\n")
    if groups:
        w("```text")
        for key, count in sorted(groups.items(), key=lambda kv: (-kv[1], kv[0])):
            w(f"{count:>7}  {key[:300]}")
        w("```\n")

    w("## Timeline (every 5 minutes)\n")
    w("| t (min) | RSS MiB | HWM MiB | threads | FDs (sock/file/pipe/anon) | CPU % | DB KiB | WAL KiB "
      "| logs KiB / files | load1 | connections | characters per zone | tick mean/worst ms |")
    w("|---|---|---|---|---|---|---|---|---|---|---|---|---|")
    last = None
    for r in rows:
        if last is not None and r["epoch"] - last < 300 - 15 and r is not rows[-1]:
            continue
        last = r["epoch"]
        st = status.get(int(r["epoch"]))
        conns = st.get("connections", "-") if isinstance(st, dict) else "-"
        w(f"| {(r['epoch'] - measured_from) / 60:6.1f} | {r['rss_kib'] / 1024:.1f} | {r['hwm_kib'] / 1024:.1f} "
          f"| {int(r['threads'])} | {int(r['fds'])} ({int(r['fd_sockets'])}/{int(r['fd_files'])}/"
          f"{int(r['fd_pipes'])}/{int(r['fd_anon'])}) | {r['cpu']:.1f} | {r['db_bytes'] / 1024:.0f} "
          f"| {r['wal_bytes'] / 1024:.0f} | {r['log_bytes'] / 1024:.0f} / {int(r['log_files'])} "
          f"| {r['load1']:.2f} | {conns} | {zone_chars(st)} | {tick_text(st)} |")
    w("\nt is minutes from the start of the measured span (negative: idle baseline and ramp).\n")

    w("## Raw samples (samples.tsv)\n")
    w("```text")
    tsv = os.path.join(results, "samples.tsv")
    if os.path.exists(tsv):
        with open(tsv, encoding="utf-8") as f:
            w(f.read().rstrip("\n"))
    w("```")

    with open(os.path.join(results, "summary.md"), "w", encoding="utf-8") as f:
        f.write("\n".join(out) + "\n")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit("usage: analyse.py RESULTS")
    main(sys.argv[1])
