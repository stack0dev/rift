// The load generator of the network benchmark, used for both servers.
//
//	load run ADDR CONNS SECONDS   each of CONNS connections sends a request and reads the
//	                              128-byte answer, again and again, for SECONDS after one
//	                              second of warm-up; prints requests per second and the
//	                              50th, 99th, and 99.9th percentile of latency.
//	load idle ADDR CONNS          opens CONNS connections that send nothing, prints
//	                              "ready", and holds them until standard input ends.
package main

import (
	"bufio"
	"fmt"
	"io"
	"net"
	"os"
	"sort"
	"strconv"
	"sync"
	"time"
)

const request = "GET / HTTP/1.1\r\nHost: localhost\r\n\r\n"

const answerBytes = 128

func run(addr string, conns int, seconds int) {
	start := time.Now()
	warm := start.Add(time.Second)
	end := warm.Add(time.Duration(seconds) * time.Second)
	lats := make([][]time.Duration, conns)
	var wg sync.WaitGroup
	for k := 0; k < conns; k++ {
		c, err := net.Dial("tcp", addr)
		if err != nil {
			fmt.Println(err)
			os.Exit(1)
		}
		wg.Add(1)
		go func(k int, c net.Conn) {
			defer wg.Done()
			defer c.Close()
			req := []byte(request)
			answer := make([]byte, answerBytes)
			for {
				t0 := time.Now()
				if t0.After(end) {
					return
				}
				if _, err := c.Write(req); err != nil {
					fmt.Println(err)
					os.Exit(1)
				}
				if _, err := io.ReadFull(c, answer); err != nil {
					fmt.Println(err)
					os.Exit(1)
				}
				if t0.After(warm) {
					lats[k] = append(lats[k], time.Since(t0))
				}
			}
		}(k, c)
	}
	wg.Wait()
	var all []time.Duration
	for _, l := range lats {
		all = append(all, l...)
	}
	sort.Slice(all, func(i, j int) bool { return all[i] < all[j] })
	at := func(p float64) time.Duration { return all[int(p*float64(len(all)-1))] }
	fmt.Printf("requests %d rps %.0f p50 %.1fus p99 %.1fus p99.9 %.1fus\n",
		len(all), float64(len(all))/float64(seconds),
		float64(at(0.50).Nanoseconds())/1e3,
		float64(at(0.99).Nanoseconds())/1e3,
		float64(at(0.999).Nanoseconds())/1e3)
}

func idle(addr string, conns int) {
	held := make([]net.Conn, 0, conns)
	for k := 0; k < conns; k++ {
		// A burst of connections can fill the server's queue of connections not yet
		// accepted, and the system then refuses one: try it again after a pause.
		var c net.Conn
		var err error
		for try := 0; try < 50; try++ {
			if c, err = net.Dial("tcp", addr); err == nil {
				break
			}
			time.Sleep(10 * time.Millisecond)
		}
		if err != nil {
			fmt.Println(err)
			os.Exit(1)
		}
		held = append(held, c)
	}
	fmt.Println("ready")
	io.Copy(io.Discard, bufio.NewReader(os.Stdin))
	for _, c := range held {
		c.Close()
	}
}

func main() {
	conns, _ := strconv.Atoi(os.Args[3])
	switch os.Args[1] {
	case "run":
		seconds, _ := strconv.Atoi(os.Args[4])
		run(os.Args[2], conns, seconds)
	case "idle":
		idle(os.Args[2], conns)
	}
}
