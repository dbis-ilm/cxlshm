#!/usr/bin/env python3
"""shmrun -- copy a binary to the CXL hosts and start it everywhere.

Replaces shmrun.sh. Per-host config lives in TOML so each host can get its
own args and env (e.g. per-host CXL_MAPOFFSET). One ssh session per host
stays attached for the whole run, so the remote exit status is the ssh exit
status. That is the watchdog: a process that exits non-zero is reported -- an
exit inside the grace window is a startup failure -- and the siblings on the
other hosts are killed, because a survivor waits forever in the CXL barrier
and poisons the next run.

Output: each host's stdout and stderr are streamed live to shmrun's stdout,
line by line, prefixed with [host] (the pty merges the two, and line-buffers
the binary). shmrun's own messages go to stderr. Nothing is logged on the
remote host; to keep the output: shmrun.py cluster.toml | tee run.log

The run session gets a pty (ssh -tt). When the local ssh dies (watchdog kill,
SIGTERM/SIGHUP/Ctrl-C to shmrun, network loss) the remote binary gets SIGHUP,
so it must not ignore SIGHUP. A final kill-and-wait on every host is the safety
net; the process name is matched as the kernel's 15-character comm.

Requires Python >= 3.11 (tomllib) and OpenSSH with ControlMaster support.

Examples:
  shmrun.py --dry-run cluster.toml
  shmrun.py --no-deploy cluster.toml
  CXL_SHM_LOG=debug shmrun.py cluster.toml

Config (TOML), paths relative to $HOME on the remote side:

  binary      = "target/release/cxl-bfs"   # local path, copied unless --no-deploy
  remote_dir  = "cxl_graphs"               # below $HOME on every host
  grace       = 5                          # exit before this: startup failure
  user        = "youruser"                 # optional ssh user (else ssh config)
  domain      = "example.org"              # optional: host is <short>.<domain>
  run_on      = ["dbcxla", "dbcxlb"]       # optional: run only these, in this order
                                           # (default: all [hosts.*], file order;
                                           # must come before the first [table])

  [defaults]                               # applied to every host
  args = ["--input", "belgium_osm"]
  env = { RUST_LOG = "info" }
  pre = "mkdir -p prof"                    # optional shell, see below

  [hosts.dbcxla]                           # short host name
  env = { CXL_MAPOFFSET = "0x600000000" }  # env merges over defaults.env

  [hosts.dbcxlb]
  args = ["--input", "belgium_osm", "--rank", "1"]   # REPLACES defaults.args
  env = { CXL_MAPOFFSET = "0x700000000" }

pre is arbitrary shell (run with bash -c) for a monitor that lives alongside
the binary, e.g. a profiler. It starts first, in the background, in its own
session, in the remote dir with the host's env exported; its output is
streamed like the binary's. The binary starts 1 s later. If pre has already
exited non-zero by then, the binary is not started. When the binary exits
(or shmrun is interrupted, or the ssh dies) everything pre started gets
SIGTERM, and SIGKILL after 5 s if it is still there. The host's exit status
is the binary's. A one-shot setup command works too if it finishes within
that 1 s. Host pre replaces defaults.pre; pre = "" turns the default off. pre
cannot wrap the binary (no `perf record -- ./bin`).

All args and env values must be TOML strings (quote hex numbers). Unknown
keys are rejected.

The config file is the only source of settings; to run on fewer hosts set
run_on. CXL_SHM_LOG=debug prints every stage to stderr.

Exit code is 0 only if every process exited 0. Exit status 255 is reported as
"ssh failed"; a binary that itself exits 255 is reported the same way.
"""

from __future__ import annotations

import argparse
import os
import re
import shlex
import signal
import subprocess
import sys
import threading
import time
import tomllib
from dataclasses import dataclass, field
from pathlib import Path
from typing import IO, Iterable, NoReturn

CM_DIR = Path.home() / ".ssh" / "cm"
SSH_OPTS = [
    "-o", "BatchMode=yes",
    "-o", "ConnectTimeout=20",
    "-o", "ServerAliveInterval=20",
    "-o", "ControlMaster=auto",
    # %C is a hash of host/port/user: stays under the unix socket path limit.
    "-o", "ControlPath=" + str(CM_DIR / "%C"),
    "-o", "ControlPersist=900",
]

COMM_LEN = 15            # kernel TASK_COMM_LEN - 1: what pkill/pgrep -x compare
CLEANUP_TIMEOUT = 20.0   # total budget for the final remote kill, all hosts

HOST_RE = re.compile(r"[A-Za-z0-9][A-Za-z0-9._-]*\Z")
USER_RE = re.compile(r"[A-Za-z0-9_][A-Za-z0-9._-]*\Z")
DOMAIN_RE = re.compile(r"[A-Za-z0-9][A-Za-z0-9._-]*\Z")
ENV_NAME_RE = re.compile(r"[A-Za-z_][A-Za-z0-9_]*\Z")

TOP_KEYS = {"binary", "remote_dir", "grace", "user", "domain", "run_on", "defaults", "hosts"}
HOST_KEYS = {"args", "env", "pre"}


def log(msg: str) -> None:
    print(f"[shmrun] {msg}", file=sys.stderr)


def debug(msg: str) -> None:
    if os.environ.get("CXL_SHM_LOG", "") == "debug":
        log(msg)


def fail(msg: str) -> NoReturn:
    log(f"error: {msg}")
    sys.exit(1)


@dataclass
class HostCfg:
    name: str
    args: list[str] = field(default_factory=list)
    env: dict[str, str] = field(default_factory=dict)
    pre: str = ""


@dataclass
class Config:
    binary: str
    remote_dir: str
    grace: int
    user: str | None
    domain: str | None
    hosts: list[HostCfg]

    @property
    def bin_name(self) -> str:
        return Path(self.binary).name


# ---------------------------------------------------------------- config ----

def expect_table(where: str, v: object) -> dict:
    if not isinstance(v, dict):
        fail(f"config: {where} must be a table, got {v!r}")
    return v


def expect_keys(where: str, table: dict, allowed: set[str]) -> None:
    unknown = sorted(set(table) - allowed)
    if unknown:
        fail(f"config: {where}: unknown key(s) {unknown} (allowed: {sorted(allowed)})")


def parse_args_list(where: str, v: object) -> list[str]:
    if not isinstance(v, list):
        fail(f"config: {where} must be an array of strings, got {v!r}")
    for a in v:
        if not isinstance(a, str):
            fail(f"config: {where}: {a!r} must be a string (quote it)")
    return list(v)


def parse_env(where: str, v: object) -> dict[str, str]:
    table = expect_table(where, v)
    for k, val in table.items():
        if not ENV_NAME_RE.match(k):
            fail(f"config: {where}: {k!r} is not a valid environment variable name")
        if not isinstance(val, str):
            fail(f"config: {where}: {k} = {val!r} must be a string (quote it)")
    return dict(table)


def parse_pre(where: str, v: object) -> str:
    if not isinstance(v, str):
        fail(f"config: {where} must be a string, got {v!r}")
    if "\0" in v:
        fail(f"config: {where} contains a NUL character")
    return v.strip()


def opt_str(data: dict, key: str, default: str | None = None) -> str | None:
    v = data.get(key)
    if v is None:
        return default
    if not isinstance(v, str):
        fail(f"config: '{key}' must be a string, got {v!r}")
    return v


def get_grace(data: dict) -> int:
    grace = data.get("grace", 5)
    if isinstance(grace, bool) or not isinstance(grace, int):
        fail(f"config: 'grace' must be an integer, got {grace!r}")
    if grace < 0:
        fail(f"config: 'grace' must be >= 0, got {grace}")
    return grace


def load_config(path: Path, check_binary: bool) -> Config:
    try:
        with path.open("rb") as f:
            data = tomllib.load(f)
    except OSError as e:
        fail(f"cannot read config {str(path)!r}: {e.strerror or e}")
    except tomllib.TOMLDecodeError as e:
        fail(f"config {str(path)!r}: {e}")
    expect_keys("top level", data, TOP_KEYS)

    user = opt_str(data, "user") or None
    domain = opt_str(data, "domain") or None
    remote_dir = opt_str(data, "remote_dir", "cxl_graphs")
    grace = get_grace(data)

    if user and not USER_RE.match(user):
        fail(f"invalid ssh user {user!r}")
    if domain and not DOMAIN_RE.match(domain):
        fail(f"invalid domain {domain!r}")
    if not remote_dir or remote_dir.startswith(("/", "~")):
        fail(f"remote_dir {remote_dir!r} must be non-empty and relative to $HOME")

    binary = data.get("binary")
    if not isinstance(binary, str) or not binary:
        fail("config: 'binary' is required and must be a string")
    if not Path(binary).name:
        fail(f"config: 'binary' {binary!r} does not name a file")
    if check_binary and not Path(binary).is_file():
        fail(f"binary '{binary}' not found (build it first, or pass --no-deploy)")

    defaults = expect_table("[defaults]", data.get("defaults", {}))
    expect_keys("[defaults]", defaults, HOST_KEYS)
    d_args = parse_args_list("[defaults] args", defaults.get("args", []))
    d_env = parse_env("[defaults] env", defaults.get("env", {}))
    d_pre = parse_pre("[defaults] pre", defaults.get("pre", ""))

    htable = expect_table("[hosts]", data.get("hosts", {}))

    def build_host(name: str) -> HostCfg:
        if not HOST_RE.match(name):
            fail(f"config: invalid host name {name!r}")
        where = f"[hosts.{name}]"
        h = expect_table(where, htable.get(name, {}))
        expect_keys(where, h, HOST_KEYS)
        # Per-host args and pre replace the defaults (no surprising half-merge);
        # env merges.
        args = parse_args_list(f"{where} args", h["args"]) if "args" in h else list(d_args)
        pre = parse_pre(f"{where} pre", h["pre"]) if "pre" in h else d_pre
        env = {**d_env, **parse_env(f"{where} env", h.get("env", {}))}
        return HostCfg(name=name, args=args, env=env, pre=pre)

    all_hosts = {n: build_host(n) for n in htable}   # validates every table, file order
    if "run_on" in data:
        names = parse_args_list("run_on", data["run_on"])
        if not names:
            fail("config: 'run_on' is empty")
        dupes = sorted({n for n in names if names.count(n) > 1})
        if dupes:
            fail(f"config: run_on lists host(s) more than once: {dupes}")
        unknown = [n for n in names if n not in all_hosts]
        if unknown:
            fail(f"config: run_on names host(s) without a [hosts.<name>] table: {unknown}")
        hosts = [all_hosts[n] for n in names]
    else:
        hosts = list(all_hosts.values())
        if not hosts:
            fail("config: no [hosts.<name>] tables")

    return Config(binary=binary, remote_dir=remote_dir, grace=grace,
                  user=user, domain=domain, hosts=hosts)


# ------------------------------------------------------- command building ----

def target(cfg: Config, host: str) -> str:
    h = f"{host}.{cfg.domain}" if cfg.domain else host
    return f"{cfg.user}@{h}" if cfg.user else h


def ssh_cmd(cfg: Config, host: str, remote_cmd: str, tty: bool = False) -> list[str]:
    # LogLevel=ERROR drops ssh's "Connection to <host> closed." noise on the
    # run session, whose output is shown to the user.
    tty_opts = ["-tt", "-o", "LogLevel=ERROR"] if tty else []
    return ["ssh", *SSH_OPTS, *tty_opts, target(cfg, host), remote_cmd]


def remote_dir_path(cfg: Config) -> str:
    # Keep the leading ~/ unquoted so the remote shell expands it; quote only
    # the part below $HOME in case remote_dir contains spaces.
    return "~/" + shlex.quote(cfg.remote_dir)


def kill_cmd(bin_name: str) -> str:
    """Shell snippet: SIGTERM every instance, wait up to 5 s for it to be gone
    (it may still hold the CXL window while shutting down), SIGKILL leftovers.
    Always succeeds. Matches the 15-character comm, not the full name."""
    n = shlex.quote(bin_name[:COMM_LEN])
    return (
        f"pkill -x {n} 2>/dev/null; "
        f"_w=0; while pgrep -x {n} >/dev/null && [ $_w -lt 50 ]; do "
        f"sleep 0.1; _w=$((_w+1)); done; "
        f"if pgrep -x {n} >/dev/null; then pkill -9 -x {n} 2>/dev/null; sleep 0.5; fi; "
        f"true"
    )


PRE_HEAD_START = 1   # seconds pre runs alone before the binary; an early failure aborts

# Shell helpers for the pre sidecar. It lives in its own session (setsid), so its
# session id is its pid and `kill -- -PID` / `ps --sid PID` address all of it.
#   _alive PID : running (a zombie that was not waited for yet does not count)
#   _stop      : SIGTERM the whole session, wait up to 5 s for it to empty,
#                SIGKILL what is left, reap. Safe to call twice.
_SIDECAR_FUNCS = (
    '_alive() { ps -o stat= -p "$1" 2>/dev/null | grep -qv "^Z"; }; '
    '_stop() { kill -s TERM -- "-$_p" 2>/dev/null; _i=0; '
    'while [ $_i -lt 50 ] && ps -o stat= --sid "$_p" 2>/dev/null | grep -qv "^Z"; do '
    'sleep 0.1; _i=$((_i+1)); done; '
    'kill -s KILL -- "-$_p" 2>/dev/null; wait "$_p" 2>/dev/null; }; '
)


def build_remote_cmd(cfg: Config, host: HostCfg) -> str:
    """The command run over ssh: kill any stale instance, cd into the remote
    dir, export the merged env and run the binary with its per-host args.
    Output stays on the ssh pty (shmrun streams it). Everything is grouped
    behind the cd guard so a missing dir stops the run instead of running from
    the wrong place.

    With a pre command: it is started first, in the background and in its own
    session. After PRE_HEAD_START seconds, if it has already exited non-zero the
    binary is not started and that status is the result. Otherwise the binary
    runs in the foreground. However the shell ends (binary exit, SIGHUP from a
    dead ssh, SIGTERM/SIGINT) an EXIT trap stops the pre session. The exit
    status is the binary's."""
    exports = "".join(f"export {k}={shlex.quote(v)}; " for k, v in host.env.items())
    argv = " ".join([f"./{shlex.quote(cfg.bin_name)}", *map(shlex.quote, host.args)])
    if host.pre:
        sidecar = (
            _SIDECAR_FUNCS
            + f"setsid bash -c {shlex.quote(host.pre)} & _p=$!; "
            + "trap _stop EXIT; trap 'exit 129' HUP; trap 'exit 143' TERM; "
              "trap 'exit 130' INT; "
            + f"sleep {PRE_HEAD_START}; "
            + '_alive "$_p" || { wait "$_p"; _r=$?; [ "$_r" -eq 0 ] || exit "$_r"; }; '
        )
        run = f"{argv}; exit $?;"
    else:
        sidecar, run = "", f"{argv};"
    return (f"{kill_cmd(cfg.bin_name)}; "
            f"cd {remote_dir_path(cfg)} && "
            f"{{ {exports}{sidecar}{run} }}")


def pre_argv(cfg: Config, h: HostCfg) -> list[str]:
    return ssh_cmd(cfg, h.name, f"{kill_cmd(cfg.bin_name)}; mkdir -p {remote_dir_path(cfg)}")


def tmp_name(cfg: Config) -> str:
    return cfg.bin_name + ".new"


def scp_argv(cfg: Config, h: HostCfg) -> list[str]:
    # Absolute source path: a relative one containing ':' would be taken as a host.
    dest = f"{target(cfg, h.name)}:{cfg.remote_dir}/{tmp_name(cfg)}"
    return ["scp", *SSH_OPTS, "--", os.path.abspath(cfg.binary), dest]


def install_argv(cfg: Config, h: HostCfg) -> list[str]:
    tmp, final = shlex.quote(tmp_name(cfg)), shlex.quote(cfg.bin_name)
    return ssh_cmd(cfg, h.name,
                   f"cd {remote_dir_path(cfg)} && chmod +x {tmp} && mv -f {tmp} {final}")


# ------------------------------------------------------------- processes ----

def _signal(p: subprocess.Popen, sig: int, group: bool) -> None:
    try:
        if group:
            os.killpg(p.pid, sig)   # started with start_new_session: pgid == pid
        else:
            p.send_signal(sig)
    except (ProcessLookupError, PermissionError):
        pass


def stop_procs(procs: Iterable[subprocess.Popen], group: bool) -> None:
    """SIGTERM everything still running, SIGKILL what ignores it after 3 s."""
    live = [p for p in procs if p.poll() is None]
    for p in live:
        debug(f"killing local pid {p.pid}")
        _signal(p, signal.SIGTERM, group)
    deadline = time.monotonic() + 3.0
    for p in live:
        try:
            p.wait(timeout=max(0.0, deadline - time.monotonic()))
        except subprocess.TimeoutExpired:
            _signal(p, signal.SIGKILL, group)
            p.wait()


def run_parallel(jobs: list[tuple[str, list[str]]], what: str) -> bool:
    """Run (host, argv) jobs concurrently, wait for all, log failures."""
    procs: list[tuple[str, subprocess.Popen]] = []
    try:
        for name, cmd in jobs:
            procs.append((name, subprocess.Popen(
                cmd, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                stderr=subprocess.PIPE)))
        ok = True
        for name, p in procs:
            _, err = p.communicate()
            if p.returncode != 0:
                log(f"[{name}] {what} failed (status {p.returncode}): "
                    f"{(err or b'').decode(errors='replace').strip()}")
                ok = False
        return ok
    except BaseException:
        stop_procs([p for _, p in procs], group=False)
        raise


def deploy(cfg: Config, no_deploy: bool) -> None:
    """Kill stale instances (waiting for them to exit), then copy the binary to
    every host in parallel. The copy goes to <bin>.new and is renamed into
    place: no ETXTBSY, and a failed scp never leaves a half-written binary."""
    debug(f"stage: deploy to {len(cfg.hosts)} hosts: {[h.name for h in cfg.hosts]}")
    if not run_parallel([(h.name, pre_argv(cfg, h)) for h in cfg.hosts], "pre-clean"):
        fail("pre-clean failed on at least one host")
    if no_deploy:
        debug("stage: deploy skipped (--no-deploy)")
        return
    if not run_parallel([(h.name, scp_argv(cfg, h)) for h in cfg.hosts], "deploy"):
        fail("deployment failed on at least one host")
    if not run_parallel([(h.name, install_argv(cfg, h)) for h in cfg.hosts], "install"):
        fail("install failed on at least one host")
    debug("stage: deploy done")


_out_lock = threading.Lock()


def stream_output(name: str, width: int, pipe: IO[bytes]) -> threading.Thread:
    """Copy one host's ssh output to our stdout, line by line, prefixed with
    [host]. That is the binary's stdout and stderr (merged by the pty) plus
    anything ssh itself or the remote shell prints (auth errors, cd failures)."""
    def run() -> None:
        for raw in iter(pipe.readline, b""):
            line = raw.decode(errors="replace").rstrip("\r\n")
            with _out_lock:
                try:
                    print(f"[{name:<{width}}] {line}", flush=True)
                except (OSError, ValueError):
                    pass   # stdout gone (piped into head?): keep draining the ssh pipe
    t = threading.Thread(target=run, daemon=True)
    t.start()
    return t


def start_and_watchdog(cfg: Config) -> int:
    """Start the binary on every host (one attached ssh per host) and watch.
    Each ssh exit is classified: status 255 is ssh itself failing, an exit
    before grace is a startup failure, anything else is a mid-run death. On
    any non-zero exit the siblings are killed. Local ssh processes are always
    reaped on the way out, including when shmrun itself is interrupted."""
    debug(f"stage: start on {len(cfg.hosts)} hosts: {[h.name for h in cfg.hosts]}")
    start_t = time.monotonic()
    procs: dict[str, subprocess.Popen] = {}
    readers: dict[str, threading.Thread] = {}
    width = max(len(h.name) for h in cfg.hosts)
    failed: tuple[str, int] | None = None
    try:
        for h in cfg.hosts:
            remote_cmd = build_remote_cmd(cfg, h)
            debug(f"[{h.name}] remote: {remote_cmd}")
            p = subprocess.Popen(
                ssh_cmd(cfg, h.name, remote_cmd, tty=True),
                stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                start_new_session=True,
            )
            procs[h.name] = p
            readers[h.name] = stream_output(h.name, width, p.stdout)
        log(f"started {len(procs)} x {cfg.bin_name} on {list(procs)}")

        # Poll every 1s. A failure ends the run, so a second of latency is
        # cheaper than the race.
        running = dict(procs)
        tick = 0
        while running and not failed:
            for name, p in list(running.items()):
                rc = p.poll()
                if rc is None:
                    continue
                del running[name]
                age = time.monotonic() - start_t
                readers[name].join(timeout=2)   # its last output first, then the verdict
                if rc == 0:
                    debug(f"[{name}] status: 0 {int(age)}s")
                    continue
                if rc == 255:
                    log(f"{name}: ssh failed (status 255) after {int(age)}s - "
                        f"host or session unreachable")
                else:
                    kind = "STARTUP FAILED" if age < cfg.grace else "DIED MID-RUN"
                    log(f"{name}: {kind} with status {rc} after {int(age)}s")
                failed = (name, rc)
                break
            if failed or not running:
                break
            debug(f"watchdog tick={tick} alive={len(running)}")
            tick += 1
            time.sleep(1)
    finally:
        # Siblings after a failure, or everything after an interrupt. Closing
        # the local ssh hangs up the remote pty -> SIGHUP to the binary.
        stop_procs(procs.values(), group=True)
        for name, p in procs.items():
            if name in readers:
                readers[name].join(timeout=2)
            if p.stdout:
                p.stdout.close()

    debug("stage: watchdog done")
    if failed:
        name, rc = failed
        log(f"error: {name} exited {rc}, siblings killed")
        return 1
    log(f"all hosts exited cleanly ({int(time.monotonic() - start_t)}s)")
    return 0


def cleanup_remote(cfg: Config) -> None:
    """Belt: ensure nothing is left on a remote host holding the CXL window.
    Kills and waits, on the hosts we selected, within one shared deadline.
    SIGTERM/SIGHUP are ignored meanwhile so a second signal cannot skip it;
    Ctrl-C still aborts."""
    for s in (signal.SIGTERM, signal.SIGHUP):
        signal.signal(s, signal.SIG_IGN)
    deadline = time.monotonic() + CLEANUP_TIMEOUT
    procs = [(h.name, subprocess.Popen(
        ssh_cmd(cfg, h.name, kill_cmd(cfg.bin_name)),
        stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
    )) for h in cfg.hosts]
    for name, p in procs:
        try:
            p.wait(timeout=max(0.1, deadline - time.monotonic()))
        except subprocess.TimeoutExpired:
            log(f"[{name}] final cleanup timed out; remote process may remain")
            p.kill()
            p.wait()


# ------------------------------------------------------------------- cli ----

def parse_cli(argv: list[str] | None) -> argparse.Namespace:
    ap = argparse.ArgumentParser(
        description=__doc__,
        formatter_class=argparse.RawDescriptionHelpFormatter,
        allow_abbrev=False,
    )
    ap.add_argument("config", type=Path, metavar="config.toml")
    ap.add_argument("--no-deploy", action="store_true",
                    help="skip the copy; still kills stale instances")
    ap.add_argument("--dry-run", action="store_true",
                    help="print the commands, run nothing")
    return ap.parse_args(argv)


def print_plan(cfg: Config, no_deploy: bool) -> None:
    def q(argv: list[str]) -> str:
        return " ".join(shlex.quote(x) for x in argv)

    for h in cfg.hosts:
        print(f"# {h.name}")
        print(q(pre_argv(cfg, h)))
        if not no_deploy:
            print(q(scp_argv(cfg, h)))
            print(q(install_argv(cfg, h)))
        print(q(ssh_cmd(cfg, h.name, build_remote_cmd(cfg, h), tty=True)))


def _die(signum: int, _frame) -> None:
    # Turn termination signals into SystemExit so the finally blocks run.
    raise SystemExit(128 + signum)


def main(argv: list[str] | None = None) -> int:
    ns = parse_cli(argv)
    cfg = load_config(ns.config, check_binary=not (ns.no_deploy or ns.dry_run))

    if ns.dry_run:
        print_plan(cfg, ns.no_deploy)
        return 0

    # Ensure the ssh control dir exists (ControlMaster needs it).
    CM_DIR.mkdir(mode=0o700, parents=True, exist_ok=True)

    signal.signal(signal.SIGTERM, _die)
    signal.signal(signal.SIGHUP, _die)
    try:
        deploy(cfg, ns.no_deploy)
        return start_and_watchdog(cfg)
    except KeyboardInterrupt:
        log("interrupted")
        return 130
    finally:
        cleanup_remote(cfg)


if __name__ == "__main__":
    sys.exit(main())
