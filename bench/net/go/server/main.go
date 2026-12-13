// The HTTP/1.1 server of the network benchmark: one goroutine per connection, each
// request read only as far as the blank line that ends its head, and the same 128-byte
// answer to each, as bench/net/rift/server.rift does. Not net/http.
package main

import (
	"bytes"
	"encoding/json"
	"fmt"
	"net"
	"os"
	"strings"
)

func response() []byte {
	head := "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 63\r\n\r\n"
	return []byte(head + strings.Repeat("x", 63))
}

func jsonResponse(sequence int) []byte {
	body, err := json.Marshal(struct {
		ID int  `json:"id"`
		OK bool `json:"ok"`
	}{sequence, true})
	if err != nil {
		panic(err)
	}
	head := fmt.Sprintf("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: %d\r\n\r\n", len(body))
	return append([]byte(head), body...)
}

func serve(c net.Conn, answer []byte, dynamic bool) {
	sequence := 0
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
			sequence++
			if dynamic {
				answer = jsonResponse(sequence)
			}
			if n, err := c.Write(answer); err != nil || n != len(answer) {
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
		go serve(c, answer, len(os.Args) > 2 && os.Args[2] == "json")
	}
}
