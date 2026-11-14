// The HTTP/1.1 server of the network benchmark: one goroutine per connection, each
// request read only as far as the blank line that ends its head, and the same 128-byte
// answer to each, as bench/net/rift/server.rift does. Not net/http.
package main

import (
	"bytes"
	"fmt"
	"net"
	"os"
	"strings"
)

func response() []byte {
	head := "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 63\r\n\r\n"
	return []byte(head + strings.Repeat("x", 63))
}

func serve(c net.Conn, answer []byte) {
	end := []byte("\r\n\r\n")
	var buf []byte
	chunk := make([]byte, 4096)
	for {
		n, err := c.Read(chunk)
		if n == 0 || err != nil {
			break
		}
		buf = append(buf, chunk[:n]...)
		at := 0
		failed := false
		for {
			i := bytes.Index(buf[at:], end)
			if i < 0 {
				break
			}
			at += i + 4
			if _, err := c.Write(answer); err != nil {
				failed = true
				break
			}
		}
		buf = append(buf[:0], buf[at:]...)
		if failed {
			break
		}
	}
	c.Close()
}

func main() {
	l, err := net.Listen("tcp", os.Args[1])
	if err != nil {
		fmt.Println(err)
		return
	}
	fmt.Println(l.Addr().String())
	answer := response()
	for {
		c, err := l.Accept()
		if err != nil {
			fmt.Println(err)
			return
		}
		go serve(c, answer)
	}
}
