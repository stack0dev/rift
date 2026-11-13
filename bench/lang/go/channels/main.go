// The Go version of rift/channels.rift. The first argument names the part: (a) one
// producer and one consumer pass 10 million values through a channel of 64; (b) 8
// producers and 8 consumers pass 10 million values in all through one channel of 64;
// (c) a ring of 100 goroutines, each with a channel of 1 to the next, passes one token
// around 100,000 times. GOMAXPROCS sets the number of threads.
package main

import (
	"fmt"
	"os"
)

func produce(out chan<- int64, from, count int64) int64 {
	for i := int64(0); i < count; i++ {
		out <- from + i
	}
	return count
}

func consume(from <-chan int64) int64 {
	var sum int64
	for v := range from {
		sum = (sum + v) % 1000000007
	}
	return sum
}

func oneToOne() int64 {
	c := make(chan int64, 64)
	done := make(chan int64, 1)
	go func() {
		n := produce(c, 0, 10000000)
		close(c)
		done <- n
	}()
	sum := consume(c)
	<-done
	return sum
}

func manyToMany() int64 {
	c := make(chan int64, 64)
	produced := make([]chan int64, 8)
	consumed := make([]chan int64, 8)
	for k := 0; k < 8; k++ {
		produced[k] = make(chan int64, 1)
		consumed[k] = make(chan int64, 1)
		go func(k int64, out chan<- int64) {
			out <- produce(c, k*1250000, 1250000)
		}(int64(k), produced[k])
		go func(out chan<- int64) {
			out <- consume(c)
		}(consumed[k])
	}
	for _, p := range produced {
		<-p
	}
	close(c)
	var sum int64
	for _, r := range consumed {
		sum = (sum + <-r) % 1000000007
	}
	return sum
}

func forward(from <-chan int64, to chan<- int64) int64 {
	var passed int64
	for v := range from {
		to <- v + 1
		passed++
	}
	close(to)
	return passed
}

func ring() int64 {
	chans := make([]chan int64, 100)
	for k := range chans {
		chans[k] = make(chan int64, 1)
	}
	nodes := make([]chan int64, 0, 99)
	for k := 1; k < 100; k++ {
		out := make(chan int64, 1)
		nodes = append(nodes, out)
		go func(from <-chan int64, to chan<- int64) {
			out <- forward(from, to)
		}(chans[k], chans[(k+1)%100])
	}
	var token int64
	for i := 0; i < 100000; i++ {
		chans[1] <- token + 1
		v, ok := <-chans[0]
		if ok {
			token = v
		} else {
			token = -1
		}
	}
	close(chans[1])
	<-chans[0]
	var passed int64
	for _, n := range nodes {
		passed += <-n
	}
	return token + passed
}

func main() {
	part := "a"
	if len(os.Args) > 1 {
		part = os.Args[1]
	}
	var result int64
	switch part {
	case "a":
		result = oneToOne()
	case "b":
		result = manyToMany()
	default:
		result = ring()
	}
	fmt.Printf("%s %d\n", part, result)
}
