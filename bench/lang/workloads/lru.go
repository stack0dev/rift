package main

import "fmt"

func main() {
	var prev, next [1025]int
	for i := range next {
		prev[i] = i
		next[i] = i
	}
	count, hits, seed := 0, 0, 42
	for i := 0; i < 1000000; i++ {
		seed = seed * 48271 % 2147483647
		key := 1 + seed%1024
		if next[key] != key {
			hits++
			next[prev[key]] = next[key]
			prev[next[key]] = prev[key]
		} else if count == 256 {
			tail := prev[0]
			next[prev[tail]] = 0
			prev[0] = prev[tail]
			next[tail] = tail
		} else {
			count++
		}
		next[key] = next[0]
		prev[next[0]] = key
		next[0] = key
		prev[key] = 0
	}
	fmt.Println(hits, prev[0], next[0])
}
