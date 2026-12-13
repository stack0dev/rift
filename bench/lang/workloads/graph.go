package main

import "fmt"

func main() {
	const n = 500000
	seen := make([]bool, n)
	edges := make([][3]int, n)
	seed := 7123
	next := func() int { seed = seed * 48271 % 2147483647; return seed % n }
	for i := range edges {
		edges[i] = [3]int{(i + 1) % n, next(), next()}
	}
	q := make([]int, 1, n)
	seen[0] = true
	head, total := 0, 0
	for head < len(q) {
		node := q[head]
		total = (total*31 + node) % 1000000007
		for _, to := range edges[node] {
			if !seen[to] {
				seen[to] = true
				q = append(q, to)
			}
		}
		head++
	}
	fmt.Println(head, total)
}
