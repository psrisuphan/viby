#!/usr/bin/env bash
set -euo pipefail
umask 077

require_command() {
  local name="$1"
  if ! command -v "$name" >/dev/null 2>&1; then
    printf 'collect-hang-debug.sh: required command not found: %s\n' "$name" >&2
    exit 1
  fi
}

for command_name in basename cat date dirname id ls mkdir mktemp ps rg tar uname; do
  require_command "$command_name"
done

pid="${1:-}"
if [[ -z "$pid" ]]; then
  require_command pgrep
fi
if command -v gdb >/dev/null 2>&1 || command -v strace >/dev/null 2>&1; then
  require_command timeout
fi

# Run a command into an output file, recording a failure instead of masking it.
capture() {
  local output_file="$1"
  shift
  local status=0
  "$@" > "$output_file" 2>&1 || status=$?
  if (( status != 0 )); then
    printf 'warning: %s failed (exit %d)\n' "$*" "$status" >> "$output_file"
    printf 'collect-hang-debug.sh: warning: %s failed (exit %d)\n' "$*" "$status" >&2
  fi
}

# Run a command and keep rg matches. No matches are normal; command failures
# and rg errors are recorded in the output file instead of masked.
capture_filtered() {
  local output_file="$1"
  local pattern="$2"
  shift 2
  local raw_file status=0 rg_status=0
  raw_file="$(mktemp "$out_dir/capture.XXXXXX")"
  "$@" > "$raw_file" 2>&1 || status=$?
  if (( status != 0 )); then
    {
      printf 'warning: %s failed (exit %d); unfiltered output follows\n' "$*" "$status"
      cat "$raw_file"
    } > "$output_file"
    printf 'collect-hang-debug.sh: warning: %s failed (exit %d)\n' "$*" "$status" >&2
    rm -f "$raw_file"
    return 0
  fi
  rg -i "$pattern" "$raw_file" > "$output_file" || rg_status=$?
  rm -f "$raw_file"
  if (( rg_status > 1 )); then
    printf 'warning: rg failed (exit %d) while filtering output of %s\n' "$rg_status" "$*" >> "$output_file"
    printf 'collect-hang-debug.sh: warning: rg failed while filtering output of %s\n' "$*" >&2
  fi
}

read_proc_file() {
  local source="$1"
  local name
  name="$(basename "$source")"
  if [[ ! -r "$source" ]]; then
    echo "$name unavailable"
  elif ! cat "$source"; then
    echo "$name read failed"
  fi
}

user="$(id -un)"
timestamp="$(date +%Y%m%d-%H%M%S)"
out_dir="$(mktemp -d "${TMPDIR:-/tmp}/viby-hang-debug-${timestamp}-XXXXXX")"

if [[ -z "$pid" ]]; then
  pgrep_status=0
  pid="$(
    pgrep -n -u "$user" -f '(^|/)(viby|Viby)( |$)|target/debug/viby|src-tauri/target/debug/viby'
  )" || pgrep_status=$?
  if (( pgrep_status > 1 )); then
    printf 'collect-hang-debug.sh: pgrep failed (exit %d)\n' "$pgrep_status" >&2
    exit "$pgrep_status"
  fi
fi
if [[ -n "$pid" && ! "$pid" =~ ^[0-9]+$ ]]; then
  printf 'collect-hang-debug.sh: PID must be numeric: %s\n' "$pid" >&2
  exit 1
fi

{
  echo "timestamp=$timestamp"
  echo "user=$user"
  echo "pid=${pid:-not-found}"
  echo "kernel=$(uname -a)"
  echo
  echo "matching processes:"
} > "$out_dir/summary.txt"
process_output="$(mktemp "$out_dir/capture.XXXXXX")"
capture_filtered "$process_output" 'viby|webkit|tauri' \
  ps -eo pid,ppid,stat,wchan:32,comm,args
cat "$process_output" >> "$out_dir/summary.txt"
rm -f "$process_output"

if command -v journalctl >/dev/null 2>&1; then
  capture_filtered "$out_dir/journal-user.txt" \
    'viby|webkit|crash|segv|abort|panic|egl|gbm|mesa|at-spi|unresponsive' \
    journalctl --user --since "30 minutes ago" --no-pager
else
  echo "journalctl not found" > "$out_dir/journal-user.txt"
fi

if command -v coredumpctl >/dev/null 2>&1; then
  capture "$out_dir/coredumps.txt" coredumpctl list --no-pager
else
  echo "coredumpctl not found" > "$out_dir/coredumps.txt"
fi

if [[ -n "$pid" && -d "/proc/$pid" ]]; then
  capture "$out_dir/threads.txt" \
    ps -T -p "$pid" -o pid,tid,stat,psr,wchan:32,comm
  capture "$out_dir/proc-status.txt" cat "/proc/$pid/status"
  capture "$out_dir/proc-wchan.txt" cat "/proc/$pid/wchan"
  capture "$out_dir/fds.txt" ls -l "/proc/$pid/fd"

  stacks_dir="$out_dir/thread-stacks"
  mkdir -p "$stacks_dir"
  shopt -s nullglob
  for task in "/proc/$pid/task/"*; do
    tid="$(basename "$task")"
    {
      echo "tid=$tid"
      read_proc_file "$task/comm"
      read_proc_file "$task/wchan"
      echo
      read_proc_file "$task/stack"
    } > "$stacks_dir/$tid.txt"
  done
  shopt -u nullglob

  if command -v gdb >/dev/null 2>&1; then
    capture "$out_dir/gdb-backtrace.txt" timeout 12s gdb -batch \
      -ex "set pagination off" \
      -ex "thread apply all bt" \
      -ex "detach" \
      -ex "quit" \
      -p "$pid"
  else
    echo "gdb not found" > "$out_dir/gdb-backtrace.txt"
  fi

  if command -v strace >/dev/null 2>&1; then
    capture "$out_dir/strace-attach.txt" timeout 8s strace -f -tt -T \
      -p "$pid" -o "$out_dir/strace.txt"
  else
    echo "strace not found" > "$out_dir/strace-attach.txt"
  fi
else
  echo "No live Viby process found. Pass the PID explicitly: scripts/collect-hang-debug.sh <PID>" \
    > "$out_dir/no-process.txt"
fi

tarball="${out_dir}.tar.gz"
tar -C "$(dirname "$out_dir")" -czf "$tarball" "$(basename "$out_dir")"

echo "$out_dir"
echo "$tarball"
