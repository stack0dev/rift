// Equivalent to controls/contention.rift. Use four fixed sender and receiver pairs.
package main

import (
	"fmt"
	"os"
	"runtime"
	"strconv"
	"sync"
)

func main() {
	workers, err := strconv.Atoi(os.Args[1])
	if err != nil || workers < 1 {
		panic("invalid worker count")
	}
	runtime.GOMAXPROCS(workers)
	shared := os.Args[2] == "shared"
	capacity, count := 0, 10000
	if os.Args[3] == "buffered" {
		capacity, count = 64, 100000
	}
	common := make(chan int64, capacity)
	var sums [4]int64
	var tasks sync.WaitGroup
	for pair := range sums {
		c := common
		if !shared {
			c = make(chan int64, capacity)
		}
		tasks.Go(func() {
			for i := range count {
				c <- int64(pair*count + i)
			}
		})
		tasks.Go(func() {
			var sum int64
			for range count {
				sum += <-c
			}
			sums[pair] = sum
		})
	}
	tasks.Wait()
	fmt.Println(sums[0] + sums[1] + sums[2] + sums[3])
}
