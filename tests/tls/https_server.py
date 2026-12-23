"""Serves one page over HTTPS on a free port of this computer until it is stopped.

usage: https_server.py FOLDER

Makes in FOLDER a certificate authority (ca.crt) and a certificate for `localhost` only, then writes
the port to FOLDER/port.
"""
import http.server
import os
import ssl
import subprocess
import sys

folder = sys.argv[1]


def openssl(*arguments):
    subprocess.run(["openssl", *arguments], cwd=folder, check=True, capture_output=True)


key = ["-newkey", "rsa:2048", "-nodes"]
openssl("req", "-x509", *key, "-days", "1", "-subj", "/CN=Rift test", "-keyout", "ca.key", "-out", "ca.crt")
openssl("req", "-new", *key, "-subj", "/CN=localhost", "-keyout", "server.key", "-out", "server.csr")
with open(os.path.join(folder, "server.ext"), "w") as extensions:
    extensions.write("subjectAltName=DNS:localhost\nextendedKeyUsage=serverAuth\n")
openssl("x509", "-req", "-in", "server.csr", "-CA", "ca.crt", "-CAkey", "ca.key", "-CAcreateserial",
        "-days", "1", "-extfile", "server.ext", "-out", "server.crt")


class Page(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        body = b"a page over HTTPS\n"
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        pass


class Server(http.server.ThreadingHTTPServer):
    def handle_error(self, request, client_address):
        # A client that refuses the certificate ends the connection, as the checks want.
        if not isinstance(sys.exc_info()[1], ssl.SSLError):
            super().handle_error(request, client_address)


context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
context.load_cert_chain(os.path.join(folder, "server.crt"), os.path.join(folder, "server.key"))
server = Server(("127.0.0.1", 0), Page)
# The handshake is made by the thread of a request, so a refused one does not stop the server.
server.socket = context.wrap_socket(server.socket, server_side=True, do_handshake_on_connect=False)
port = os.path.join(folder, "port")
with open(port + ".new", "w") as file:
    file.write(str(server.server_address[1]))
os.rename(port + ".new", port)
server.serve_forever()
