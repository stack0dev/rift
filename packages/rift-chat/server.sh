# Starts and stops the server for tests, for the scripts in this folder.

# Starts the server and sets RIFT_CHAT_URL. `$1` is a folder, and `$2` the time between two events in
# milliseconds.
start_server() {
  "$rift" run --entry fake_claude.main $packages -- "$1/url" "$2" &
  server=$!
  for _ in $(seq 100); do
    test ! -s "$1/url" || break
    sleep 0.1
  done
  test -s "$1/url" || { echo "failed: the server for tests did not start"; exit 1; }
  RIFT_CHAT_URL=$(cat "$1/url")
  export RIFT_CHAT_URL
}

stop_server() {
  kill "$server" 2> /dev/null || true
  wait "$server" 2> /dev/null || true
  test ! -e "$1/url" || unlink "$1/url"
}
