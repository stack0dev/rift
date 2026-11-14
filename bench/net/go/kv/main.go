// The key-value service of examples/kv in Go, of the same design: a fixed number of
// worker goroutines take connections from a channel, and one store goroutine owns the
// data, which the workers reach by a request on one channel and an answer on a reply
// channel of their own. The HTTP head is read by hand, as in bench/net/go/server: not
// net/http.
//
//	kv ADDRESS [WORKERS [bug|fixed]]
//
// WORKERS is 8 by default. With `bug` (the default is `fixed`), /transfer is written as
// examples/kv writes it: the worker asks for the balance, checks it, and then sends two
// adds, so another worker's transfer can run between them. Every access to the data
// goes through the store goroutine, so `go run -race` has no shared memory to report.
package main

import (
	"bufio"
	"bytes"
	"fmt"
	"io"
	"net"
	"net/url"
	"os"
	"strconv"
	"strings"
)

type op int

const (
	get op = iota
	put
	del
	count
	add
	transfer
	sum
)

type ask struct {
	op      op
	key, to string
	n       int64
	value   []byte
	replyTo chan answer
}

type answer struct {
	found bool
	value []byte
	n     int64
	short bool
}

// store performs each request in the order it receives them.
func store(asks chan ask) {
	data := map[string][]byte{}
	counters := map[string]int64{}
	for a := range asks {
		var r answer
		switch a.op {
		case get:
			r.value, r.found = data[a.key]
		case put:
			data[a.key] = a.value
		case del:
			_, r.found = data[a.key]
			delete(data, a.key)
		case count:
			r.n = counters[a.key]
		case add:
			counters[a.key] += a.n
			r.n = counters[a.key]
			if r.n < 0 {
				fmt.Printf("store: counter %s is %d\n", a.key, r.n)
			}
		case transfer:
			if counters[a.key] < a.n {
				r.short = true
			} else {
				counters[a.key] -= a.n
				counters[a.to] += a.n
			}
		case sum:
			for _, v := range counters {
				r.n += v
			}
		}
		a.replyTo <- r
	}
}

type worker struct {
	asks  chan ask
	reply chan answer
	bug   bool
}

func (w *worker) ask(a ask) answer {
	a.replyTo = w.reply
	w.asks <- a
	return <-w.reply
}

func response(status int, body []byte, close bool) []byte {
	reasons := map[int]string{200: "OK", 204: "No Content", 400: "Bad Request",
		404: "Not Found", 409: "Conflict", 413: "Content Too Large", 501: "Not Implemented"}
	var b bytes.Buffer
	fmt.Fprintf(&b, "HTTP/1.1 %d %s\r\n", status, reasons[status])
	if status != 204 {
		fmt.Fprintf(&b, "Content-Length: %d\r\n", len(body))
	}
	if close {
		b.WriteString("Connection: close\r\n")
	}
	b.WriteString("\r\n")
	if status != 204 {
		b.Write(body)
	}
	return b.Bytes()
}

func number(n int64) (int, []byte) { return 200, []byte(strconv.FormatInt(n, 10)) }

// route answers one request; stop is true for /shutdown.
func (w *worker) route(method, target string, body []byte) (status int, out []byte, stop bool) {
	path, query, _ := strings.Cut(target, "?")
	q, err := url.ParseQuery(query)
	if err != nil {
		return 400, nil, false
	}
	parts := strings.Split(path, "/")
	name := func(p string) (string, bool) {
		s, err := url.PathUnescape(p)
		return s, err == nil && s != ""
	}
	intq := func(k string) (int64, bool) {
		n, err := strconv.ParseInt(q.Get(k), 10, 64)
		return n, err == nil
	}
	switch {
	case len(parts) == 3 && parts[1] == "kv":
		key, ok := name(parts[2])
		if !ok {
			return 400, nil, false
		}
		switch method {
		case "GET":
			if r := w.ask(ask{op: get, key: key}); r.found {
				return 200, r.value, false
			}
			return 404, nil, false
		case "PUT":
			w.ask(ask{op: put, key: key, value: body})
			return 204, nil, false
		case "DELETE":
			if w.ask(ask{op: del, key: key}).found {
				return 204, nil, false
			}
			return 404, nil, false
		}
	case len(parts) == 3 && parts[1] == "counter" && method == "GET":
		key, ok := name(parts[2])
		if !ok {
			return 400, nil, false
		}
		s, b := number(w.ask(ask{op: count, key: key}).n)
		return s, b, false
	case len(parts) == 4 && parts[1] == "counter" && parts[3] == "add" && method == "POST":
		key, ok := name(parts[2])
		n, okn := intq("n")
		if !ok || !okn {
			return 400, nil, false
		}
		s, b := number(w.ask(ask{op: add, key: key, n: n}).n)
		return s, b, false
	case path == "/transfer" && method == "POST":
		from, to := q.Get("from"), q.Get("to")
		n, ok := intq("n")
		if !ok || n < 1 || from == "" || to == "" {
			return 400, nil, false
		}
		if w.bug {
			// The bug: the check and the two adds are three requests to the store.
			if w.ask(ask{op: count, key: from}).n < n {
				return 409, nil, false
			}
			w.ask(ask{op: add, key: from, n: -n})
			w.ask(ask{op: add, key: to, n: n})
			return 204, nil, false
		}
		if w.ask(ask{op: transfer, key: from, to: to, n: n}).short {
			return 409, nil, false
		}
		return 204, nil, false
	case path == "/sum" && method == "GET":
		s, b := number(w.ask(ask{op: sum}).n)
		return s, b, false
	case path == "/shutdown" && method == "POST":
		return 204, nil, true
	}
	return 404, nil, false
}

// serve answers every request of one connection; true when one asked to stop.
func (w *worker) serve(c net.Conn) bool {
	defer c.Close()
	r := bufio.NewReaderSize(c, 65536)
	for {
		line, err := r.ReadString('\n')
		if err != nil {
			return false
		}
		fields := strings.Split(strings.TrimRight(line, "\r\n"), " ")
		if len(fields) != 3 {
			c.Write(response(400, nil, true))
			return false
		}
		length := 0
		closing := fields[2] == "HTTP/1.0"
		head := len(line)
		for {
			h, err := r.ReadString('\n')
			if err != nil {
				return false
			}
			head += len(h)
			if head > 16384 {
				c.Write(response(413, nil, true))
				return false
			}
			h = strings.TrimRight(h, "\r\n")
			if h == "" {
				break
			}
			k, v, _ := strings.Cut(h, ":")
			v = strings.TrimSpace(v)
			switch strings.ToLower(k) {
			case "content-length":
				n, err := strconv.Atoi(v)
				if err != nil || n < 0 || n > 1<<20 {
					c.Write(response(400, nil, true))
					return false
				}
				length = n
			case "connection":
				closing = strings.Contains(strings.ToLower(v), "close")
			}
		}
		body := make([]byte, length)
		if _, err := io.ReadFull(r, body); err != nil {
			return false
		}
		status, out, stop := w.route(fields[0], fields[1], body)
		if _, err := c.Write(response(status, out, closing || stop)); err != nil || closing || stop {
			return stop
		}
	}
}

func main() {
	workers, bug := 8, false
	if len(os.Args) > 2 {
		workers, _ = strconv.Atoi(os.Args[2])
	}
	if len(os.Args) > 3 {
		bug = os.Args[3] == "bug"
	}
	l, err := net.Listen("tcp", os.Args[1])
	if err != nil {
		fmt.Println(err)
		os.Exit(1)
	}
	fmt.Println(l.Addr().String())
	conns := make(chan net.Conn, 1024)
	asks := make(chan ask, 64)
	go store(asks)
	done := make(chan bool)
	for i := 0; i < workers; i++ {
		w := &worker{asks: asks, reply: make(chan answer, 1), bug: bug}
		go func() {
			for c := range conns {
				if w.serve(c) {
					l.Close()
				}
			}
			done <- true
		}()
	}
	accepted := 0
	for {
		c, err := l.Accept()
		if err != nil {
			break
		}
		accepted++
		conns <- c
	}
	close(conns)
	for i := 0; i < workers; i++ {
		<-done
	}
	fmt.Printf("stopped after %d connections\n", accepted)
}
