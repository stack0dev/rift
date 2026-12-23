# Read by test_window.sh and test_ios.sh. `start_https FOLDER` serves a page for app_https.rift over
# HTTPS from this computer and sets `https` to the address after `https://` and the name, `authority`
# to the file of the certificate authority, and `https_server` to the process. `stop_https FOLDER`
# stops the server and deletes the files that it made.
start_https() {
  python3 tests/tls/https_server.py "$1" &
  https_server=$!
  tries=0
  while [ ! -e "$1/port" ]; do
    tries=$((tries + 1))
    if [ $tries -gt 100 ] || ! kill -0 "$https_server" 2> /dev/null; then
      echo "failed: the HTTPS server for the check starts"
      exit 1
    fi
    sleep 0.1
  done
  https=:$(cat "$1/port")/
  authority=$1/ca.crt
}

stop_https() {
  if [ -n "${https_server:-}" ]; then
    kill "$https_server" 2> /dev/null || true
    wait "$https_server" 2> /dev/null || true
  fi
  for name in ca.key ca.crt ca.srl server.key server.csr server.ext server.crt port port.new; do
    test ! -e "$1/$name" || unlink "$1/$name"
  done
}

# Fails unless the file has a page that loaded and a certificate for another name that was refused.
passed_https() {
  grep -q '^ok: 200 a page over HTTPS$' "$1" && grep -q '^ok: refused: TLS certificate' "$1" ||
    { echo "failed: $2"; cat "$1"; exit 1; }
  echo "ok: $2"
}
