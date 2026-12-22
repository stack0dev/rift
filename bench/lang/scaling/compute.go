package main

import (
	"fmt"
	"os"
	"runtime"
	"strconv"
	"sync"
)

func work(first, count int64) int64 {
	var total int64
	for seed := first; seed < first+count; seed++ {
		x := seed
		for range 250000 {
			x = (x * 48271) % 2147483647
		}
		total += x
	}
	return total
}

func main() {
	workers, err := strconv.Atoi(os.Args[1])
	if err != nil || workers < 1 {
		panic("invalid worker count")
	}
	runtime.GOMAXPROCS(workers)
	count := int64(112 / workers)
	sums := make([]int64, workers)
	var tasks sync.WaitGroup
	for k := range sums {
		tasks.Go(func() { sums[k] = work(1+int64(k)*count, count) })
	}
	tasks.Wait()
	var total int64
	for _, sum := range sums {
		total += sum
	}
	fmt.Println(total)
}
