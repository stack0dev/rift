// The Go version of rift/sleep.rift: N goroutines (the first argument, 100,000 without
// one) that each sleep until one moment, MS milliseconds (the second argument, 5,000)
// after the start, and say how late they woke. Prints the number of goroutines and the
// time from that moment until the last one woke. GOMAXPROCS sets the number of threads.
package main

import (
	"fmt"
	"os"
	"strconv"
	"time"
)

func arg(i int, def int64) int64 {
	if len(os.Args) > i {
		if n, err := strconv.ParseInt(os.Args[i], 10, 64); err == nil {
			return n
		}
	}
	return def
}

func main() {
	n := arg(1, 100000)
	ms := arg(2, 5000)
	until := time.Now().Add(time.Duration(ms) * time.Millisecond)
	late := make(chan int64, n)
	for k := int64(0); k < n; k++ {
		go func() {
			time.Sleep(time.Until(until))
			late <- time.Since(until).Milliseconds()
		}()
	}
	var last int64
	for k := int64(0); k < n; k++ {
		if l := <-late; l > last {
			last = l
		}
	}
	fmt.Printf("%d woke within %d ms\n", n, last)
}
