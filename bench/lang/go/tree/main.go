// The Go version of rift/tree.rift: a tree 12 levels deep where each node starts
// a goroutine for each half and waits for both. Each of the 4,096 leaves is a loop
// of 250,000 steps. GOMAXPROCS sets the number of threads.
package main

import "fmt"

func work(seed, n int64) int64 {
	total := seed
	for i := int64(0); i < n; i++ {
		total = (total + i*7) % 1000000007
	}
	return total
}

func sum(seed, depth, n int64) int64 {
	if depth == 0 {
		return work(seed, n)
	}
	left := make(chan int64, 1)
	right := make(chan int64, 1)
	go func() { left <- sum(seed*2, depth-1, n) }()
	go func() { right <- sum(seed*2+1, depth-1, n) }()
	return (<-left + <-right) % 1000000007
}

func main() {
	fmt.Println(sum(1, 12, 250000))
}
