// The Go version of rift/tasks.rift: 64 goroutines, each a loop of 16 million
// integer steps, whose results come back through channels. GOMAXPROCS sets the
// number of threads.
package main

import "fmt"

func work(seed, n int64) int64 {
	total := seed
	for i := int64(0); i < n; i++ {
		total = (total + i*7) % 1000000007
	}
	return total
}

func main() {
	results := make([]chan int64, 64)
	for k := range results {
		results[k] = make(chan int64, 1)
		go func(seed int64, out chan<- int64) {
			out <- work(seed, 16000000)
		}(int64(k), results[k])
	}
	var total int64
	for _, r := range results {
		total = (total + <-r) % 1000000007
	}
	fmt.Println(total)
}
